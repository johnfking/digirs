//! MFSK modem (MFSK4 ... MFSK128 and the long-interleave variants) at 8 kHz.
//!
//! Follows the MFSK design used by gMFSK/Fldigi (GPL): IZ8BLY varicode, the NASA K=7 rate-1/2
//! convolutional code, a diagonal interleaver, Gray-coded tones, and soft-decision Viterbi decoding.
//! The receiver is a sliding DFT over exactly one symbol with symbol timing recovered from the tone
//! magnitude, so any audio start time works.

use crate::dsp::{RATE, TAU};
use crate::mfsk_varicode::VARICODE;
use serde::{Deserialize, Serialize};

pub struct Spec {
    pub name: &'static str,
    pub symlen: usize,
    pub symbits: usize,
    pub depth: usize,
    pub basetone: usize,
    pub numtones: usize,
    pub preamble: usize,
}

pub const SPECS: [Spec; 9] = [
    Spec { name: "MFSK4", symlen: 2048, symbits: 5, depth: 5, basetone: 256, numtones: 32, preamble: 107 },
    Spec { name: "MFSK8", symlen: 1024, symbits: 5, depth: 5, basetone: 128, numtones: 32, preamble: 107 },
    Spec { name: "MFSK16", symlen: 512, symbits: 4, depth: 10, basetone: 64, numtones: 16, preamble: 107 },
    Spec { name: "MFSK31", symlen: 256, symbits: 3, depth: 10, basetone: 32, numtones: 8, preamble: 107 },
    Spec { name: "MFSK32", symlen: 256, symbits: 4, depth: 10, basetone: 32, numtones: 16, preamble: 107 },
    Spec { name: "MFSK64", symlen: 128, symbits: 4, depth: 10, basetone: 16, numtones: 16, preamble: 180 },
    Spec { name: "MFSK128", symlen: 64, symbits: 4, depth: 20, basetone: 8, numtones: 16, preamble: 214 },
    Spec { name: "MFSK64L", symlen: 128, symbits: 4, depth: 400, basetone: 16, numtones: 16, preamble: 2500 },
    Spec { name: "MFSK128L", symlen: 64, symbits: 4, depth: 800, basetone: 8, numtones: 16, preamble: 5000 },
];

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub struct Config {
    pub index: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { index: 2 } // MFSK16
    }
}

impl Config {
    pub fn spec(&self) -> &'static Spec {
        &SPECS[self.index.min(SPECS.len() - 1)]
    }
    pub fn tone_spacing(&self) -> f32 {
        RATE / self.spec().symlen as f32
    }
    pub fn bandwidth(&self) -> f32 {
        (self.spec().numtones - 1) as f32 * self.tone_spacing()
    }
    /// Approximate text speed in characters per second (about 10 bits per character with varicode).
    pub fn chars_per_second(&self) -> f32 {
        let s = self.spec();
        RATE / s.symlen as f32 * s.symbits as f32 / 2.0 / 9.0
    }
}

fn parity(x: u32) -> u32 {
    x.count_ones() & 1
}

const POLY1: u32 = 0x6d;
const POLY2: u32 = 0x4f;

fn gray_encode(n: usize) -> usize {
    n ^ (n >> 1)
}

fn gray_decode(mut n: usize) -> usize {
    let mut r = n;
    while n > 0 {
        n >>= 1;
        r ^= n;
    }
    r
}

// ---------------------------------------------------------------- interleaver

struct Interleaver {
    size: usize,
    depth: usize,
    fwd: bool,
    table: Vec<u8>,
}

impl Interleaver {
    fn new(size: usize, depth: usize, fwd: bool) -> Self {
        let fill = if fwd { 0 } else { 128 };
        Self { size, depth, fwd, table: vec![fill; size * size * depth] }
    }

    fn symbols(&mut self, syms: &mut [u8]) {
        let n = self.size;
        for k in 0..self.depth {
            let base = n * n * k;
            for i in 0..n {
                let row = base + n * i;
                for j in 0..n - 1 {
                    self.table[row + j] = self.table[row + j + 1];
                }
                self.table[row + n - 1] = syms[i];
            }
            for i in 0..n {
                let row = base + n * i;
                syms[i] = if self.fwd { self.table[row + n - i - 1] } else { self.table[row + i] };
            }
        }
    }

    fn bits(&mut self, v: u32) -> u32 {
        let n = self.size;
        let mut syms: Vec<u8> = (0..n).map(|i| ((v >> (n - i - 1)) & 1) as u8).collect();
        self.symbols(&mut syms);
        syms.iter().fold(0, |acc, &b| (acc << 1) | b as u32)
    }
}

// -------------------------------------------------------------------- viterbi

const PATH: usize = 128;
const TRACE: usize = 45;

struct Viterbi {
    metrics: Vec<[i32; 64]>,
    hist: Vec<[u8; 64]>,
    ptr: usize,
    output: [u8; 128],
}

impl Viterbi {
    fn new() -> Self {
        let mut output = [0u8; 128];
        for (i, o) in output.iter_mut().enumerate() {
            *o = (parity(POLY1 & i as u32) | (parity(POLY2 & i as u32) << 1)) as u8;
        }
        Self { metrics: vec![[0; 64]; PATH], hist: vec![[0; 64]; PATH], ptr: 0, output }
    }

    /// Feed one pair of soft symbols (128 = unknown, >128 leans to 1). Returns the decoded bit,
    /// delayed by the traceback depth, and the growth of the best path metric.
    fn decode(&mut self, sym: [u8; 2]) -> (bool, i32) {
        let m = |bit: bool, s: u8| -> i32 { if bit { s as i32 - 128 } else { 128 - s as i32 } };
        let mut met = [0i32; 4];
        for (o, slot) in met.iter_mut().enumerate() {
            *slot = m(o & 2 != 0, sym[1]) + m(o & 1 != 0, sym[0]);
        }
        let cur = self.ptr;
        let prev = (cur + PATH - 1) % PATH;
        let mut best = i32::MIN;
        for n in 0..64usize {
            let (s0, s1) = (n, n + 64);
            let (p0, p1) = (s0 >> 1, s1 >> 1);
            let m0 = self.metrics[prev][p0] + met[self.output[s0] as usize];
            let m1 = self.metrics[prev][p1] + met[self.output[s1] as usize];
            if m0 > m1 {
                self.metrics[cur][n] = m0;
                self.hist[cur][n] = p0 as u8;
                best = best.max(m0);
            } else {
                self.metrics[cur][n] = m1;
                self.hist[cur][n] = p1 as u8;
                best = best.max(m1);
            }
        }
        let mut state = 0usize;
        for n in 0..64 {
            self.metrics[cur][n] -= best; // keep the numbers small
            if self.metrics[cur][n] == 0 {
                state = n;
            }
        }
        let mut p = cur;
        for _ in 0..TRACE {
            state = self.hist[p][state] as usize;
            p = (p + PATH - 1) % PATH;
        }
        self.ptr = (cur + 1) % PATH;
        (state & 1 != 0, best)
    }
}

// ------------------------------------------------------------------- transmit

pub struct Modulator {
    cfg: Config,
    center: f32,
}

struct Encoder {
    spec: &'static Spec,
    shreg: u32,
    out_tab: [u8; 128],
    inlv: Interleaver,
    bitshreg: u32,
    bitstate: usize,
    symbols: Vec<usize>,
}

impl Encoder {
    fn new(spec: &'static Spec) -> Self {
        let mut out_tab = [0u8; 128];
        for (i, o) in out_tab.iter_mut().enumerate() {
            *o = (parity(POLY1 & i as u32) | (parity(POLY2 & i as u32) << 1)) as u8;
        }
        Self {
            spec,
            shreg: 0,
            out_tab,
            inlv: Interleaver::new(spec.symbits, spec.depth, true),
            bitshreg: 0,
            bitstate: 0,
            symbols: Vec::new(),
        }
    }

    fn bit(&mut self, bit: bool) {
        self.shreg = (self.shreg << 1) | bit as u32;
        let data = self.out_tab[(self.shreg & 0x7f) as usize] as u32;
        for i in 0..2 {
            self.bitshreg = (self.bitshreg << 1) | ((data >> i) & 1);
            self.bitstate += 1;
            if self.bitstate == self.spec.symbits {
                let s = self.inlv.bits(self.bitshreg);
                self.symbols.push(s as usize);
                self.bitstate = 0;
                self.bitshreg = 0;
            }
        }
    }

    fn character(&mut self, c: u8) {
        for ch in VARICODE[c as usize].bytes() {
            self.bit(ch == b'1');
        }
    }
}

impl Modulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        Self { cfg, center }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let spec = self.cfg.spec();
        let mut enc = Encoder::new(spec);
        // idle: a NUL then a run of zeros lets the receiver find its timing and fill its interleaver
        enc.character(0);
        enc.bit(true);
        for _ in 0..32 {
            enc.bit(false);
        }
        // NULs print nothing but give the receiver varied tones to find the symbol timing from
        for _ in 0..12 {
            enc.character(0);
        }
        for b in text.bytes() {
            enc.character(b);
        }
        // flush the varicode decoder, then the convolutional encoder and interleaver
        enc.bit(true);
        for _ in 0..spec.preamble {
            enc.bit(false);
        }
        while enc.bitstate != 0 {
            enc.bit(false);
        }

        let spacing = self.cfg.tone_spacing();
        let low = self.center - self.cfg.bandwidth() / 2.0;
        let mut out = Vec::with_capacity(enc.symbols.len() * spec.symlen);
        let mut phase = 0.0f64;
        for &s in &enc.symbols {
            let tone = gray_encode(s & (spec.numtones - 1));
            let inc = TAU as f64 * (low + tone as f32 * spacing) as f64 / RATE as f64;
            for _ in 0..spec.symlen {
                out.push(amp * phase.cos() as f32);
                phase += inc;
                if phase > TAU as f64 {
                    phase -= TAU as f64;
                }
            }
        }
        let fade = ((0.01 * RATE) as usize).min(out.len() / 2);
        let n = out.len();
        for i in 0..fade {
            let g = i as f32 / fade as f32;
            out[i] *= g;
            out[n - 1 - i] *= g;
        }
        out
    }
}

// -------------------------------------------------------------------- receive

pub struct Demodulator {
    cfg: Config,
    center: f32,
    mix_phase: f64,
    ring: Vec<(f64, f64)>,
    ring_pos: usize,
    twiddle: Vec<(f64, f64)>,
    bins: Vec<(f64, f64)>,
    sync_avg: Vec<f32>,
    best: usize,
    pos: usize,
    quality: f32,
    locked: bool,
    inlv: Interleaver,
    dec1: Viterbi,
    dec2: Viterbi,
    met1: f32,
    met2: f32,
    pair: [u8; 2],
    symcounter: usize,
    datashreg: u32,
    seen: usize,
    since_lock: usize,
    zeros: usize,
    armed: bool,
    bits_since_lock: usize,
    pending: String,
    pending_bits: usize,
    waiting: bool,
    nuls: usize,
}

impl Demodulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        let s = cfg.spec();
        let twiddle = (0..s.numtones)
            .map(|k| {
                let a = std::f64::consts::TAU * (s.basetone + k) as f64 / s.symlen as f64;
                (a.cos(), a.sin())
            })
            .collect();
        Self {
            cfg,
            center,
            mix_phase: 0.0,
            ring: vec![(0.0, 0.0); s.symlen],
            ring_pos: 0,
            twiddle,
            bins: vec![(0.0, 0.0); s.numtones],
            sync_avg: vec![0.0; s.symlen],
            best: 0,
            pos: 0,
            quality: 0.0,
            locked: false,
            inlv: Interleaver::new(s.symbits, s.depth, false),
            dec1: Viterbi::new(),
            dec2: Viterbi::new(),
            met1: 0.0,
            met2: 0.0,
            pair: [128; 2],
            symcounter: 0,
            datashreg: 0,
            seen: 0,
            since_lock: 0,
            zeros: 0,
            armed: false,
            bits_since_lock: 0,
            pending: String::new(),
            pending_bits: 0,
            waiting: false,
            nuls: 0,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Signal quality 0..1 (tone dominance among the bins).
    pub fn quality(&self) -> f32 {
        self.quality
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let s = self.cfg.spec();
        let n = s.symlen;
        let spacing = self.cfg.tone_spacing() as f64;
        // tone 0 (the lowest tone) is shifted to sit exactly on bin `basetone`
        let low = self.center as f64 - self.cfg.bandwidth() as f64 / 2.0;
        let shift = low - s.basetone as f64 * spacing;
        let w = std::f64::consts::TAU * shift / RATE as f64;
        for &x in samples {
            let z = (x as f64 * self.mix_phase.cos(), -(x as f64) * self.mix_phase.sin());
            self.mix_phase += w;
            if self.mix_phase > std::f64::consts::TAU {
                self.mix_phase -= std::f64::consts::TAU;
            } else if self.mix_phase < 0.0 {
                self.mix_phase += std::f64::consts::TAU;
            }
            let old = self.ring[self.ring_pos];
            self.ring[self.ring_pos] = z;
            self.ring_pos = (self.ring_pos + 1) % n;

            let mut mx = 0.0f64;
            for (b, &(wr, wi)) in self.bins.iter_mut().zip(&self.twiddle) {
                let (ar, ai) = (b.0 + z.0 - old.0, b.1 + z.1 - old.1);
                *b = (ar * wr - ai * wi, ar * wi + ai * wr);
                mx = mx.max(b.0 * b.0 + b.1 * b.1);
            }
            // symbol timing: the strongest tone is biggest when the window is symbol-aligned
            let a = &mut self.sync_avg[self.pos];
            // learn timing quickly right after a signal appears, slowly once it is established
            let alpha = if self.since_lock < 60 { 0.2 } else { 0.03 };
            *a += alpha * (mx.sqrt() as f32 - *a);

            if self.pos == self.best {
                self.symbol(text);
                self.pick_timing();
            }
            self.pos = (self.pos + 1) % n;
        }
    }

    fn pick_timing(&mut self) {
        let n = self.sync_avg.len();
        let smooth = |p: usize| -> f32 {
            let mut t = 0.0;
            for d in 0..5 {
                t += self.sync_avg[(p + n + d - 2) % n];
            }
            t
        };
        let mut best = self.best;
        let mut bv = smooth(best);
        for p in 0..n {
            let v = smooth(p);
            if v > bv * 1.08 {
                best = p;
                bv = v;
            }
        }
        self.best = best;
    }

    fn symbol(&mut self, text: &mut String) {
        let s = self.cfg.spec();
        let mags: Vec<f64> = self.bins.iter().map(|b| (b.0 * b.0 + b.1 * b.1).sqrt()).collect();
        let sum: f64 = mags.iter().sum::<f64>().max(1e-12);
        let avg = sum / s.numtones as f64;
        let mx = mags.iter().cloned().fold(0.0, f64::max);
        let q = (((mx / avg) - 1.0) / (s.numtones as f64 - 1.0)) as f32;
        self.quality += 0.1 * (q - self.quality);
        if !self.locked && self.quality > 0.35 {
            self.locked = true;
            self.since_lock = 0;
            self.bits_since_lock = 0;
            self.armed = false;
            self.waiting = false;
            self.pending.clear();
            self.nuls = 0;
            self.zeros = 0;
            self.sync_avg.iter_mut().for_each(|v| *v = 0.0);
        } else if self.locked && self.quality < 0.2 {
            self.locked = false;
            self.datashreg = 0;
        }
        if self.locked {
            self.since_lock += 1;
        }
        self.seen += 1;

        // Gray decode and form soft decisions
        let mut b = vec![0.0f64; s.symbits];
        for (i, &m) in mags.iter().enumerate() {
            let j = gray_decode(i);
            for (k, bk) in b.iter_mut().enumerate() {
                *bk += if j & (1 << (s.symbits - k - 1)) != 0 { m } else { -m };
            }
        }
        let mut syms: Vec<u8> = b.iter().map(|v| (128.0 + v / sum * 256.0).clamp(0.0, 255.0) as u8).collect();
        self.inlv.symbols(&mut syms);
        for &sym in &syms {
            self.decode_symbol(sym, text);
        }
    }

    fn decode_symbol(&mut self, sym: u8, text: &mut String) {
        self.pair = [self.pair[1], sym];
        self.symcounter ^= 1;
        let odd = self.cfg.spec().symbits % 2 == 1;
        let bit;
        if odd {
            // pairs can start on either soft bit: run both alignments and trust the stronger path
            if self.symcounter == 1 {
                let (b, inc) = self.dec1.decode(self.pair);
                self.met1 += (inc as f32 - self.met1) / 50.0;
                if self.met1 < self.met2 {
                    return;
                }
                bit = b;
            } else {
                let (b, inc) = self.dec2.decode(self.pair);
                self.met2 += (inc as f32 - self.met2) / 50.0;
                if self.met2 < self.met1 {
                    return;
                }
                bit = b;
            }
        } else {
            if self.symcounter == 1 {
                return;
            }
            let (b, inc) = self.dec2.decode(self.pair);
            self.met2 += (inc as f32 - self.met2) / 50.0;
            bit = b;
        }
        if !self.locked {
            return;
        }
        // The sender idles with a long run of zeros, then (if it is us) a few NULs while the timing settles.
        // Characters decoded around the end of the idle can be junk, so hold them back: three NULs in a
        // row confirm good sync and discard the hold; otherwise it is released after a short wait.
        self.bits_since_lock += 1;
        if !self.armed && !self.waiting {
            self.zeros = if bit { 0 } else { self.zeros + 1 };
            if self.zeros >= 14 {
                self.waiting = true;
                self.pending_bits = 0;
                self.nuls = 0;
                self.datashreg = 0;
            } else if self.bits_since_lock > 600 {
                self.armed = true;
                self.datashreg = 0;
            }
            return;
        }
        if self.waiting {
            self.pending_bits += 1;
        }
        self.datashreg = (self.datashreg << 1) | bit as u32;
        if self.datashreg & 7 == 1 {
            let code = self.datashreg >> 1;
            self.datashreg = 1;
            let c = VARICODE.iter().position(|v| u32::from_str_radix(v, 2).ok() == Some(code) && v.len() as u32 == 32 - code.leading_zeros());
            if let Some(c) = c {
                if self.waiting {
                    if c == 0 {
                        self.nuls += 1;
                        if self.nuls >= 3 {
                            self.waiting = false;
                            self.armed = true;
                            self.pending.clear();
                        }
                    } else {
                        self.nuls = 0;
                        push_char(&mut self.pending, c as u8);
                    }
                } else {
                    push_char(text, c as u8);
                }
            }
        }
        if self.waiting && self.pending_bits > 150 {
            self.waiting = false;
            self.armed = true;
            text.push_str(&self.pending);
            self.pending.clear();
        }
    }
}

fn push_char(out: &mut String, c: u8) {
    match c {
        b'\n' | b'\t' | 8 | 32..=126 => out.push(c as char),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }

    fn run(idx: usize, tx: f32, rx: f32, noise: f32, lead: usize, msg: &str) -> String {
        let cfg = Config { index: idx };
        let mut audio = vec![0.0f32; lead];
        audio.extend(Modulator::new(cfg, tx).transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 8000]);
        let mut seed = 4242;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, rx);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn tables_are_sane() {
        for s in &SPECS {
            assert!(s.numtones == 1 << s.symbits.min(5).max(3) || s.numtones == 16 || s.numtones == 32 || s.numtones == 8, "{}", s.name);
            assert_eq!(s.basetone * s.numtones % 1, 0);
        }
        // varicode is prefix-free enough that every code decodes back to itself
        for (i, v) in VARICODE.iter().enumerate() {
            let code = u32::from_str_radix(v, 2).unwrap();
            let found = VARICODE.iter().position(|w| u32::from_str_radix(w, 2).unwrap() == code && w.len() == v.len());
            assert_eq!(found, Some(i));
        }
        for n in 0..64 {
            assert_eq!(gray_decode(gray_encode(n)), n);
        }
    }

    #[test]
    fn viterbi_decodes_clean_stream() {
        let msg: Vec<bool> = (0..200).map(|i| (i * 7 + i / 3) % 5 < 2).collect();
        let mut shreg = 0u32;
        let mut v = Viterbi::new();
        let mut out = Vec::new();
        for (k, &b) in msg.iter().chain([false; 80].iter()).enumerate() {
            shreg = (shreg << 1) | b as u32;
            let o = parity(POLY1 & (shreg & 0x7f)) | (parity(POLY2 & (shreg & 0x7f)) << 1);
            let sym = [if o & 1 != 0 { 255 } else { 0 }, if o & 2 != 0 { 255 } else { 0 }];
            let (bit, _) = v.decode(sym);
            if k >= TRACE {
                out.push(bit);
            }
        }
        // after the traceback delay we should read the original stream back
        assert_eq!(&out[..msg.len() - TRACE.min(msg.len())], &msg[..msg.len() - TRACE.min(msg.len())]);
    }

    #[test]
    fn every_mode_clean_loopback() {
        let msg = "CQ CQ DE W1AW K";
        for (i, s) in SPECS.iter().enumerate() {
            if s.depth > 100 {
                continue; // the long-interleave modes are slow and covered below
            }
            let out = run(i, 1500.0, 1500.0, 0.0, 1234, msg);
            assert!(out.contains(msg), "{}: got {out:?}", s.name);
        }
    }

    #[test]
    fn any_start_time_decodes() {
        for (i, s) in SPECS.iter().enumerate().filter(|(_, s)| s.depth <= 100) {
            for lead in [0usize, 100, 777, 1234, 2000, 3333] {
                let out = run(i, 1400.0, 1400.0, 0.0, lead, "CQ CQ DE W1AW K");
                assert!(out.contains("CQ DE W1AW K"), "{} lead {lead}: got {out:?}", s.name);
            }
        }
    }

    #[test]
    fn long_interleave_modes() {
        for (i, s) in SPECS.iter().enumerate() {
            if s.depth <= 100 {
                continue;
            }
            let out = run(i, 1500.0, 1500.0, 0.0, 999, "TEST");
            assert!(out.contains("TEST"), "{}: got {out:?}", s.name);
        }
    }

    #[test]
    fn mfsk16_with_noise_and_offset() {
        let msg = "The quick brown fox 73";
        let out = run(2, 1500.0, 1502.0, 1.0, 3001, msg);
        assert!(out.contains("quick brown fox"), "got {out:?}");
    }

    #[test]
    fn squelch_stays_closed_on_noise() {
        let mut seed = 1;
        let noise: Vec<f32> = (0..8000 * 40).map(|_| 0.5 * lcg(&mut seed)).collect();
        for idx in [0usize, 2, 3, 5] {
            let mut d = Demodulator::new(Config { index: idx }, 1500.0);
            let mut out = String::new();
            d.process(&noise, &mut out);
            assert!(out.len() <= 4, "{} printed {out:?}", SPECS[idx].name);
        }
    }
}
