//! BPSK modulator and demodulator (8 kHz internal rate). BPSK31 uses 256 samples/symbol; the faster
//! BPSK63/125/250 are the same signal at 2x/4x/8x the symbol rate (`speed` = 1, 2, 4, 8).

use crate::dsp::{C32, RATE, TAU};
use crate::fec::{Encoder as ConvEncoder, Interleaver, Viterbi, K7};
use crate::mfsk_varicode::VARICODE as MFSK_VARICODE;

/// QPSK uses the K=5 convolutional code of G3PLX's QPSK31 (polynomials 0x17 and 0x19).
const QPSK_CODE: (usize, u32, u32) = (5, 0x17, 0x19);
const QPSK_TRACE: usize = 60;
use crate::varicode_table::VARICODE;

/// Speed multipliers offered: 1 = BPSK31, 2 = BPSK63, 4 = BPSK125, 8 = BPSK250.
pub const SPEEDS: [u32; 5] = [1, 2, 4, 8, 16];
/// Speeds that have a robust (PSKR) variant: PSK63F, PSK125R, PSK250R, PSK500R.
pub const PSKR_SPEEDS: [u32; 4] = [2, 4, 8, 16];
const SUB: usize = 16; // sub-blocks per symbol for timing recovery

pub fn baud(speed: u32) -> f32 {
    31.25 * speed as f32
}

/// Conventional name: BPSK31, BPSK63, BPSK125, BPSK250.
pub fn qpsk_name(speed: u32) -> String {
    name(speed).replace("BPSK", "QPSK")
}

pub fn name(speed: u32) -> String {
    match speed {
        2 => "BPSK63",
        4 => "BPSK125",
        8 => "BPSK250",
        16 => "BPSK500",
        _ => "BPSK31",
    }
    .to_string()
}

/// Robust variant name: PSK63F, PSK125R, PSK250R, PSK500R.
pub fn pskr_name(speed: u32) -> String {
    match speed {
        2 => "PSK63F",
        4 => "PSK125R",
        8 => "PSK250R",
        _ => "PSK500R",
    }
    .to_string()
}

/// (interleaver depth, DCD/preamble length in bits) for the robust modes. PSK63F has no interleaver.
fn pskr_params(speed: u32) -> (usize, usize) {
    match speed {
        0..=2 => (0, 64),
        3..=4 => (40, 128),
        5..=8 => (80, 256),
        _ => (160, 512),
    }
}

/// 0 = BPSK, 1 = QPSK (up to 250 baud), 2 = robust PSKR (63F / 125R / 250R / 500R).
pub fn speeds_for(kind: u8) -> &'static [u32] {
    match kind {
        1 => &SPEEDS[..4],
        2 => &PSKR_SPEEDS,
        _ => &SPEEDS,
    }
}

pub fn kind_name(kind: u8, speed: u32) -> String {
    match kind {
        1 => qpsk_name(speed),
        2 => pskr_name(speed),
        _ => name(speed),
    }
}

/// Nearest speed that exists for `kind`.
pub fn fit_speed(kind: u8, speed: u32) -> u32 {
    let l = speeds_for(kind);
    *l.iter().min_by_key(|&&v| (v as i32 - speed as i32).abs()).unwrap()
}

pub fn make_demod(kind: u8, speed: u32, freq: f32) -> Demodulator {
    match kind {
        1 => Demodulator::new_qpsk(speed, freq),
        2 => Demodulator::new_pskr(speed, freq),
        _ => Demodulator::new(speed, freq),
    }
}

pub fn make_mod(kind: u8, speed: u32, freq: f32) -> Modulator {
    match kind {
        1 => Modulator::new_qpsk(speed, freq),
        2 => Modulator::new_pskr(speed, freq),
        _ => Modulator::new(speed, freq),
    }
}

fn sps(speed: u32) -> usize {
    256 / speed.clamp(1, 16) as usize
}

// ---------------------------------------------------------------- varicode

pub fn encode_char(c: u8, out: &mut Vec<bool>) {
    if c >= 128 {
        return;
    }
    for b in VARICODE[c as usize].bytes() {
        out.push(b == b'1');
    }
    out.push(false);
    out.push(false);
}

pub struct VaricodeDecoder {
    acc: u16,
    zeros: u8,
    len: u8,
}

impl VaricodeDecoder {
    pub fn new() -> Self {
        Self { acc: 0, zeros: 0, len: 0 }
    }

    pub fn push(&mut self, bit: bool) -> Option<char> {
        if !bit {
            self.zeros += 1;
            if self.zeros >= 2 {
                // end of character
                let r = if self.len > 0 { self.lookup() } else { None };
                self.acc = 0;
                self.len = 0;
                self.zeros = 2;
                return r;
            }
            self.acc = (self.acc << 1) | 0;
            self.len = self.len.saturating_add(1);
            None
        } else {
            self.zeros = 0;
            self.acc = (self.acc << 1) | 1;
            self.len = self.len.saturating_add(1);
            if self.len > 12 {
                self.acc = 0;
                self.len = 0;
            }
            None
        }
    }

    fn lookup(&self) -> Option<char> {
        // Strip the trailing single zero that preceded the 00 terminator.
        let len = self.len.checked_sub(1)?;
        let code = self.acc >> 1;
        for (i, s) in VARICODE.iter().enumerate() {
            if s.len() as u8 == len && u16::from_str_radix(s, 2).ok()? == code {
                return Some(i as u8 as char);
            }
        }
        None
    }
}

// --------------------------------------------------------------- modulator

pub struct Modulator {
    sps: usize,
    freq: f32,
    phase: f32,
    cur: f32, // current symbol phasor sign (+1/-1)
    qpsk: Option<(ConvEncoder, (f32, f32))>,
    pskr: Option<(ConvEncoder, Option<Interleaver>, usize)>,
}

impl Modulator {
    pub fn new(speed: u32, freq: f32) -> Self {
        Self { sps: sps(speed), freq, phase: 0.0, cur: 1.0, qpsk: None, pskr: None }
    }

    /// Robust mode: MFSK varicode, K=7 rate-1/2 FEC and an interleaver, BPSK on the air.
    pub fn new_pskr(speed: u32, freq: f32) -> Self {
        let (depth, dcd) = pskr_params(speed);
        let inlv = (depth > 0).then(|| Interleaver::new(2, depth, true));
        Self { pskr: Some((ConvEncoder::new(K7), inlv, dcd)), ..Self::new(speed, freq) }
    }

    pub fn new_qpsk(speed: u32, freq: f32) -> Self {
        Self { qpsk: Some((ConvEncoder::new(QPSK_CODE), (1.0, 0.0))), ..Self::new(speed, freq) }
    }

    /// QPSK: every bit goes through the convolutional encoder; the two output bits pick the phase step.
    fn modulate_qpsk(&mut self, bits: &[bool], amp: f32, out: &mut Vec<f32>) {
        let w = TAU * self.freq / RATE;
        for &bit in bits {
            let (enc, cur) = self.qpsk.as_mut().unwrap();
            let sym = enc.encode(bit) & 3;
            // rotation = 180 degrees + 90 degrees * ((4 - sym) & 3), as in Fldigi
            let k = (4 - sym) & 3;
            let (rs, rc) = (std::f32::consts::PI + std::f32::consts::FRAC_PI_2 * k as f32).sin_cos();
            let next = (cur.0 * rc - cur.1 * rs, cur.0 * rs + cur.1 * rc);
            let prev = *cur;
            for i in 0..self.sps {
                let c = (std::f32::consts::PI * i as f32 / self.sps as f32).cos();
                let (a, b) = (0.5 * (1.0 + c), 0.5 * (1.0 - c));
                let (ii, qq) = (a * prev.0 + b * next.0, a * prev.1 + b * next.1);
                out.push(amp * (ii * self.phase.cos() + qq * self.phase.sin()));
                self.phase += w;
                if self.phase > TAU {
                    self.phase -= TAU;
                }
            }
            *cur = next;
        }
    }

    /// Modulate a bit stream (true = no phase change, false = reversal).
    pub fn modulate(&mut self, bits: &[bool], amp: f32, out: &mut Vec<f32>) {
        let w = TAU * self.freq / RATE;
        for &bit in bits {
            let next = if bit { self.cur } else { -self.cur };
            for i in 0..self.sps {
                let c = (std::f32::consts::PI * i as f32 / self.sps as f32).cos();
                let a = 0.5 * (1.0 + c) * self.cur + 0.5 * (1.0 - c) * next;
                out.push(amp * a * self.phase.cos());
                self.phase += w;
                if self.phase > TAU {
                    self.phase -= TAU;
                }
            }
            self.cur = next;
        }
    }

    fn transmit_pskr(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let (_, _, dcd) = {
            let p = self.pskr.as_ref().unwrap();
            (0, 0, p.2)
        };
        let mut data: Vec<bool> = Vec::new();
        for _ in 0..dcd / 2 {
            data.extend([true, false]); // primes the encoder and lets the receiver find the signal
        }
        let mut chars = vec![0u8]; // NUL marks the start of the first character
        chars.extend(text.bytes().filter(|&b| b != b'\r' && b < 128));
        for c in chars {
            data.extend(MFSK_VARICODE[c as usize].bytes().map(|b| b == b'1'));
        }
        for _ in 0..dcd / 2 {
            data.extend([true, true]); // flushes the encoder and interleaver
        }
        let mut sym_bits: Vec<bool> = Vec::with_capacity(data.len() * 2);
        {
            let (enc, inlv, _) = self.pskr.as_mut().unwrap();
            for b in data {
                let mut v = enc.encode(b);
                if let Some(il) = inlv.as_mut() {
                    v = il.bits(v);
                }
                sym_bits.push(v & 1 != 0);
                sym_bits.push(v & 2 != 0);
            }
        }
        let mut out = Vec::with_capacity(sym_bits.len() * self.sps);
        self.modulate(&sym_bits, amp, &mut out);
        self.modulate(&[false; 4], amp, &mut out);
        let n = out.len();
        let fade = (self.sps * 2).min(n);
        for i in 0..fade {
            out[n - 1 - i] *= i as f32 / fade as f32;
        }
        out
    }

    /// Full transmission: preamble of reversals, text, postamble, then a short tail.
    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        if self.pskr.is_some() {
            return self.transmit_pskr(text, amp);
        }
        let mut bits = Vec::new();
        bits.extend(std::iter::repeat(false).take(32));
        for c in text.bytes() {
            encode_char(c, &mut bits);
        }
        bits.extend(std::iter::repeat(false).take(16));
        let mut out = Vec::with_capacity(bits.len() * self.sps);
        if self.qpsk.is_some() {
            // flush the encoder and the receiver's traceback with a run of zeros
            bits.extend(std::iter::repeat(false).take(QPSK_TRACE + 8));
            self.modulate_qpsk(&bits, amp, &mut out);
        } else {
            self.modulate(&bits, amp, &mut out);
        }
        // short tail of reversals (decodes to nothing) then fade out to avoid a key click
        let tail = vec![false; 4];
        if self.qpsk.is_some() {
            self.modulate_qpsk(&tail, amp, &mut out);
        } else {
            self.modulate(&tail, amp, &mut out);
        }
        let n = out.len();
        let fade = (self.sps * 2).min(n);
        for i in 0..fade {
            let k = n - 1 - i;
            out[k] *= i as f32 / fade as f32;
        }
        out
    }
}

// ------------------------------------------------------------- demodulator

pub struct Demodulator {
    qdec: Option<Viterbi>,
    pskr: Option<PskrRx>,
    /// QPSK: bits decoded since the signal appeared (the first ones are junk while the decoder settles)
    qbits: usize,
    speed: u32,
    blk: usize,
    freq: f32,
    afc: bool,
    afc_off: f32,
    phase: f32,
    acc: C32,
    nacc: usize,
    blocks: [C32; SUB],
    blk_idx: usize,
    env: [f32; SUB],
    tb: usize,
    prev_sym: C32,
    vdec: VaricodeDecoder,
    pub snr_hint: f32,
    coh: f32,
    m: C32,
    locked: bool,
}

impl Demodulator {
    pub fn new(speed: u32, freq: f32) -> Self {
        let speed = speed.clamp(1, 16);
        Self {
            qdec: None,
            pskr: None,
            qbits: 0,
            speed,
            blk: sps(speed) / SUB,
            freq,
            afc: true,
            afc_off: 0.0,
            phase: 0.0,
            acc: C32::default(),
            nacc: 0,
            blocks: [C32::default(); SUB],
            blk_idx: 0,
            env: [0.0; SUB],
            tb: 0,
            prev_sym: C32::new(1.0, 0.0),
            vdec: VaricodeDecoder::new(),
            snr_hint: 0.0,
            coh: 0.0,
            m: C32::default(),
            locked: false,
        }
    }

    pub fn new_qpsk(speed: u32, freq: f32) -> Self {
        Self { qdec: Some(Viterbi::new(QPSK_CODE, QPSK_TRACE)), ..Self::new(speed, freq) }
    }

    pub fn new_pskr(speed: u32, freq: f32) -> Self {
        Self { pskr: Some(PskrRx::new(speed)), ..Self::new(speed, freq) }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.freq = f;
        self.afc_off = 0.0;
    }

    pub fn set_afc(&mut self, on: bool) {
        self.afc = on;
        if !on {
            self.afc_off = 0.0;
        }
    }

    pub fn afc_offset(&self) -> f32 {
        self.afc_off
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        for &x in samples {
            let w = TAU * (self.freq + self.afc_off) / RATE;
            self.acc.re += x * self.phase.cos();
            self.acc.im -= x * self.phase.sin();
            self.phase += w;
            if self.phase > TAU {
                self.phase -= TAU;
            }
            self.nacc += 1;
            if self.nacc == self.blk {
                let z = self.acc;
                self.acc = C32::default();
                self.nacc = 0;
                self.block(z, text);
            }
        }
    }

    fn block(&mut self, z: C32, text: &mut String) {
        let k = self.blk_idx;
        self.blocks[k] = z;
        self.env[k] = 0.98 * self.env[k] + 0.02 * z.mag();
        self.blk_idx = (k + 1) % SUB;

        // Envelope minimum marks the middle of a reversal interval. The boundary
        // (best sampling point) is half a symbol later; when we finish block `b`
        // the last SUB blocks span exactly boundary-to-boundary.
        // 3-tap smoothed score per sub-block position; hysteresis stops the timing
        // from hopping between neighbouring positions in noise.
        let mut score = [0.0f32; SUB];
        let mut max = 0.0f32;
        for i in 0..SUB {
            score[i] = self.env[(i + SUB - 1) % SUB] + 2.0 * self.env[i] + self.env[(i + 1) % SUB];
            max = max.max(score[i]);
        }
        let mut cand = self.tb;
        for i in 0..SUB {
            if score[i] < score[cand] {
                cand = i;
            }
        }
        if cand != self.tb && score[cand] < 0.85 * score[self.tb] {
            self.tb = cand;
        }
        let b = self.tb;
        self.snr_hint = if max > 0.0 { 1.0 - score[b] / max } else { 0.0 };
        if k != b {
            return;
        }
        // Window centred on a boundary: blocks b+1 .. b+SUB (all of them, ring order).
        let mut s = C32::default();
        for z in self.blocks.iter() {
            s.re += z.re;
            s.im += z.im;
        }
        let d = s.mul_conj(self.prev_sym);
        self.prev_sym = s;
        let qpsk = self.qdec.is_some();
        let bit = d.re > 0.0;

        // Signal lock. Raising the differential phasor to the power of the constellation size (2 for BPSK,
        // 4 for QPSK) maps every valid phase step onto one point, rotated only by the frequency error.
        // Averaging unit vectors gives a concentration |m| near 1 for a real signal (even when off
        // frequency) and ~0.2 for noise.
        let n2 = d.re * d.re + d.im * d.im + 1e-12;
        let mut u = C32::new((d.re * d.re - d.im * d.im) / n2, 2.0 * d.re * d.im / n2);
        if qpsk {
            u = C32::new(u.re * u.re - u.im * u.im, 2.0 * u.re * u.im);
        }
        self.m.re = 0.9 * self.m.re + 0.1 * u.re;
        self.m.im = 0.9 * self.m.im + 0.1 * u.im;
        self.coh = self.m.mag();
        if !self.locked && self.coh > 0.65 {
            self.locked = true;
            self.qbits = 0;
        } else if self.locked && self.coh < 0.5 {
            self.locked = false;
            self.vdec = VaricodeDecoder::new();
            if let Some(v) = self.qdec.as_mut() {
                v.reset();
            }
            if let Some(p) = self.pskr.as_mut() {
                p.reset();
            }
        }

        if self.locked && self.afc {
            // decision-directed frequency error (rad per symbol -> Hz)
            let err = if qpsk {
                let q = std::f32::consts::FRAC_PI_2;
                wrap_pi(d.arg() - (d.arg() / q).round() * q)
            } else if bit {
                d.arg()
            } else {
                wrap_pi(d.arg() - std::f32::consts::PI)
            };
            self.afc_off += 0.15 * err * baud(self.speed) / TAU;
            // the lock metric is unambiguous to about +/-0.25 baud (BPSK) or +/-0.125 baud (QPSK)
            let lim = if qpsk { 3.5 } else { 7.0 } * self.speed as f32;
            self.afc_off = self.afc_off.clamp(-lim, lim);
        } else if !self.locked {
            self.afc_off *= 0.98; // drift back to the tuned frequency while there is no signal
        }

        if let Some(p) = self.pskr.as_mut() {
            if self.locked {
                let soft = (128.0 + 127.0 * d.re / (d.mag() + 1e-12)).clamp(0.0, 255.0) as u8;
                p.symbol(soft, text);
            }
            return;
        }
        let decoded = if let Some(v) = self.qdec.as_mut() {
            // This code's baseband is the conjugate of the transmitted phasor, so the step is -arg(d).
            let ang = (-d.arg()).rem_euclid(TAU);
            let mut bits = ((ang / std::f32::consts::FRAC_PI_2 + 0.5) as u32) & 3;
            bits = (4 - bits) & 3;
            let sym = [if bits & 1 != 0 { 255 } else { 0 }, if bits & 2 != 0 { 0 } else { 255 }];
            let (b, _) = v.decode(sym);
            // the first bits out of the decoder are junk until its traceback has filled
            self.qbits += 1;
            if self.qbits <= QPSK_TRACE + 12 {
                self.vdec = VaricodeDecoder::new();
                None
            } else {
                self.vdec.push(b)
            }
        } else {
            self.vdec.push(bit)
        };
        if self.locked {
            if let Some(c) = decoded {
                if c != '\r' {
                    // LF produces the newline
                    text.push(c);
                }
            }
        }
    }

    /// True while a PSK31 signal is being tracked (squelch open).
    pub fn locked(&self) -> bool {
        self.locked
    }
}

/// Receive side of the robust modes: two decoders one symbol apart (the pairing of symbols into
/// encoder outputs is unknown), the better of the two supplies the text.
struct PskrRx {
    inlv: [Option<Interleaver>; 2],
    dec: [Viterbi; 2],
    met: [f32; 2],
    shreg: [u32; 2],
    pair: [u8; 2],
    state: usize,
    armed: bool,
    pending: String,
    codes: std::collections::HashMap<(u32, u32), u8>,
    speed: u32,
}

impl PskrRx {
    fn new(speed: u32) -> Self {
        let (depth, _) = pskr_params(speed);
        let mk = || (depth > 0).then(|| Interleaver::new(2, depth, false));
        let mut codes = std::collections::HashMap::new();
        for (i, v) in MFSK_VARICODE.iter().enumerate() {
            codes.insert((v.len() as u32, u32::from_str_radix(v, 2).unwrap()), i as u8);
        }
        Self { inlv: [mk(), mk()], dec: [Viterbi::new(K7, 45), Viterbi::new(K7, 45)], met: [0.0; 2], shreg: [1; 2], pair: [128; 2], state: 0, armed: false, pending: String::new(), codes, speed }
    }

    fn reset(&mut self) {
        *self = Self::new(self.speed);
    }

    fn symbol(&mut self, soft: u8, text: &mut String) {
        self.pair[1] = self.pair[0];
        self.pair[0] = soft;
        let k = self.state;
        self.state ^= 1;
        let mut two = [self.pair[0], self.pair[1]];
        if let Some(il) = self.inlv[k].as_mut() {
            il.symbols(&mut two);
        }
        two.swap(0, 1);
        let (bit, met) = self.dec[k].decode(two);
        self.met[k] += (met as f32 - self.met[k]) / 20.0;
        self.shreg[k] = (self.shreg[k] << 1) | bit as u32;
        if self.shreg[k] & 7 == 1 {
            let code = self.shreg[k] >> 1;
            self.shreg[k] = 1;
            let len = 32 - code.leading_zeros();
            if let Some(&c) = self.codes.get(&(len, code)) {
                // only the better decoder speaks
                if self.met[k] >= self.met[1 - k] {
                    self.character(c, text);
                }
            }
        }
    }

    fn character(&mut self, c: u8, text: &mut String) {
        if c == 0 {
            // NUL follows the preamble: anything decoded before it was the decoders settling
            self.armed = true;
            self.pending.clear();
            return;
        }
        if c == b'\r' {
            return;
        }
        if self.armed {
            text.push(c as char);
        } else {
            // joined in the middle of a message: no NUL to wait for, so trust it after a few characters
            self.pending.push(c as char);
            if self.pending.len() >= 12 {
                self.armed = true;
                text.push_str(&self.pending);
                self.pending.clear();
            }
        }
    }
}

fn wrap_pi(mut a: f32) -> f32 {
    while a > std::f32::consts::PI {
        a -= TAU;
    }
    while a < -std::f32::consts::PI {
        a += TAU;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }

    #[test]
    fn varicode_table_is_valid() {
        for (i, s) in VARICODE.iter().enumerate() {
            assert!(s.starts_with('1') && s.ends_with('1'), "code {i}");
            assert!(!s.contains("00"), "code {i}");
        }
        let mut v: Vec<_> = VARICODE.to_vec();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), 128);
    }

    #[test]
    fn varicode_roundtrip() {
        let msg = "CQ CQ de W1AW K\nHello, World! 73";
        let mut bits = vec![false; 8];
        for c in msg.bytes() {
            encode_char(c, &mut bits);
        }
        bits.extend([false; 4]);
        let mut d = VaricodeDecoder::new();
        let s: String = bits.iter().filter_map(|&b| d.push(b)).collect();
        assert_eq!(s.replace('\r', ""), msg);
    }

    fn loopback(tx_freq: f32, rx_freq: f32, noise: f32, lead: usize) -> String {
        loopback_at(1, tx_freq, rx_freq, noise, lead)
    }

    fn loopback_at(speed: u32, tx_freq: f32, rx_freq: f32, noise: f32, lead: usize) -> String {
        let msg = "CQ CQ DE K1ABC K1ABC PSE K";
        let mut m = Modulator::new(speed, tx_freq);
        let mut audio = vec![0.0f32; lead];
        audio.extend(m.transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 2000]);
        let mut seed = 12345;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(speed, rx_freq);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn names() {
        let n: Vec<String> = SPEEDS.iter().map(|&s| name(s)).collect();
        assert_eq!(n, ["BPSK31", "BPSK63", "BPSK125", "BPSK250", "BPSK500"]);
    }

    #[test]
    fn faster_speeds_clean_and_noisy() {
        for &sp in &SPEEDS {
            let out = loopback_at(sp, 1000.0, 1000.0, 0.0, 777);
            assert!(out.contains("CQ CQ DE K1ABC K1ABC PSE K"), "{} clean: got {out:?}", name(sp));
            let out = loopback_at(sp, 1000.0, 1000.0, 0.6, 1234);
            assert!(out.contains("K1ABC K1ABC"), "{} noisy: got {out:?}", name(sp));
        }
    }

    #[test]
    fn faster_speeds_with_offset() {
        for &sp in &SPEEDS {
            let off = 4.0 * sp as f32;
            let out = loopback_at(sp, 1000.0, 1000.0 + off, 0.3, 1234);
            assert!(out.contains("K1ABC K1ABC"), "{} +{off} Hz: got {out:?}", name(sp));
        }
    }

    fn pskr_run(speed: u32, tx: f32, rx: f32, noise: f32, lead: usize, seed: u32) -> String {
        let msg = "CQ CQ DE K1ABC K1ABC PSE K";
        let mut m = Modulator::new_pskr(speed, tx);
        let mut audio = vec![0.0f32; lead];
        audio.extend(m.transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 4000]);
        let mut s = seed;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut s);
        }
        let mut d = Demodulator::new_pskr(speed, rx);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn pskr_clean_all_speeds() {
        for &sp in &PSKR_SPEEDS {
            let out = pskr_run(sp, 1000.0, 1000.0, 0.0, 777, 1);
            assert!(out.contains("CQ CQ DE K1ABC K1ABC PSE K"), "{}: got {out:?}", pskr_name(sp));
        }
    }

    #[test]
    fn pskr_noise_offset_and_start() {
        for &sp in &PSKR_SPEEDS {
            for lead in [0usize, 1234] {
                let out = pskr_run(sp, 1000.0, 1000.0 + 2.0 * sp as f32, 0.5 / (sp as f32).sqrt().max(1.0), lead, 7 + sp);
                assert!(out.contains("K1ABC K1ABC"), "{} lead {lead}: got {out:?}", pskr_name(sp));
            }
        }
    }

    #[test]
    fn pskr_squelch_stays_closed_on_noise() {
        let mut seed = 99;
        let noise: Vec<f32> = (0..8000 * 40).map(|_| 0.3 * lcg(&mut seed)).collect();
        let mut d = Demodulator::new_pskr(4, 1000.0);
        let mut out = String::new();
        d.process(&noise, &mut out);
        assert!(out.len() <= 3, "decoded junk from pure noise: {out:?}");
    }

    #[test]
    fn clean_loopback() {
        let out = loopback(1000.0, 1000.0, 0.0, 777);
        assert!(out.contains("CQ CQ DE K1ABC K1ABC PSE K"), "got {out:?}");
    }

    #[test]
    fn squelch_stays_closed_on_noise() {
        let mut seed = 777;
        let noise: Vec<f32> = (0..8000 * 60).map(|_| 0.3 * lcg(&mut seed)).collect();
        let mut d = Demodulator::new(1, 1000.0);
        let mut out = String::new();
        d.process(&noise, &mut out);
        assert!(out.len() <= 3, "decoded junk from pure noise: {out:?}");
        assert!(d.afc_offset().abs() < 3.0, "AFC wandered to {}", d.afc_offset());
    }

    #[test]
    fn heavy_noise() {
        let out = loopback(1000.0, 1000.0, 1.0, 1234);
        assert!(out.contains("CQ CQ DE K1ABC K1ABC PSE K"), "got {out:?}");
    }

    #[test]
    fn offset_and_noise() {
        let out = loopback(1000.0, 1004.0, 0.4, 1234);
        assert!(out.contains("K1ABC K1ABC"), "got {out:?}");
    }

    fn qpsk_loop(speed: u32, tx_freq: f32, rx_freq: f32, noise: f32, lead: usize) -> String {
        let msg = "CQ CQ DE K1ABC K1ABC PSE K";
        let mut m = Modulator::new_qpsk(speed, tx_freq);
        let mut audio = vec![0.0f32; lead];
        audio.extend(m.transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 4000]);
        let mut seed = 2468 + speed;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new_qpsk(speed, rx_freq);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn qpsk_clean_all_speeds() {
        for &sp in speeds_for(1) {
            let out = qpsk_loop(sp, 1000.0, 1000.0, 0.0, 777);
            assert!(out.contains("CQ CQ DE K1ABC K1ABC PSE K"), "{} clean: got {out:?}", qpsk_name(sp));
        }
    }

    #[test]
    fn qpsk_noise_and_offset() {
        for &sp in speeds_for(1) {
            let out = qpsk_loop(sp, 1000.0, 1000.0, 0.15 / (sp as f32).sqrt(), 1234);
            assert!(out.contains("K1ABC K1ABC"), "{} noisy: got {out:?}", qpsk_name(sp));
            let off = 2.0 * sp as f32;
            let out = qpsk_loop(sp, 1000.0, 1000.0 + off, 0.1 / (sp as f32).sqrt(), 1234);
            assert!(out.contains("K1ABC K1ABC"), "{} +{off} Hz: got {out:?}", qpsk_name(sp));
        }
    }

    #[test]
    fn qpsk_squelch_stays_closed_on_noise() {
        let mut seed = 99;
        let noise: Vec<f32> = (0..8000 * 60).map(|_| 0.3 * lcg(&mut seed)).collect();
        let mut d = Demodulator::new_qpsk(1, 1000.0);
        let mut out = String::new();
        d.process(&noise, &mut out);
        assert!(out.len() <= 3, "decoded junk from pure noise: {out:?}");
    }
}
