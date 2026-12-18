//! Olivia MFSK modem (8 kHz internal rate).
//!
//! This is a Rust port of the Olivia algorithm by Pawel Jalocha (SP9VRC), following the reference
//! implementation distributed with Fldigi (`pj_mfsk.h`, GPL). Parameters, FEC (Walsh-Hadamard with a
//! fixed scrambling code and rotating bit interleave), tone layout, symbol shaping and the receiver's
//! brute-force time/frequency synchroniser all follow the original so that signals interoperate.
//!
//! Not supported yet: reversed (LSB-style) tone order, Contestia and 8-bit extended characters.

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::sync::Arc;

use crate::dsp::{RATE, TAU};

const SCRAMBLE_OLIVIA: u64 = 0xE257_E6D0_2915_74EC;
const SCRAMBLE_CONTESTIA: u64 = 0xEDB8_8320;
const MAX_SPB: usize = 64; // Olivia: 7 bits per character => 64 symbols per FEC block; Contestia: 6 bits => 32
const CARRIER_SEPAR: usize = 2;
const SLICES: usize = 2; // FFT slices per symbol

// ------------------------------------------------------------------ parameters

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Config {
    pub tones: usize,
    pub bandwidth: usize,
    /// Contestia: the same modem with a 6-bit (upper-case) character set and shorter FEC blocks
    #[serde(default)]
    pub contestia: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config { tones: 32, bandwidth: 1000, contestia: false }
    }
}

fn log2(x: usize) -> usize {
    (usize::BITS - 1 - x.max(1).leading_zeros()) as usize
}

impl Config {
    pub fn contestia_default() -> Config {
        Config { tones: 16, bandwidth: 500, contestia: true }
    }
    /// symbols per FEC block
    pub fn spb(&self) -> usize {
        if self.contestia { 32 } else { 64 }
    }
    fn scramble(&self) -> u64 {
        if self.contestia { SCRAMBLE_CONTESTIA } else { SCRAMBLE_OLIVIA }
    }
    fn nshift(&self) -> usize {
        if self.contestia { 5 } else { 13 }
    }
    /// Snap to the allowed values: tones 2..=256 (power of 2), bandwidth 125..=2000 (125 * 2^n).
    pub fn normalized(self) -> Config {
        let tones = 1usize << log2(self.tones.clamp(2, 256));
        let bw = 125usize << log2(self.bandwidth.clamp(125, 2000) / 125);
        Config { tones, bandwidth: bw, contestia: self.contestia }
    }
    pub fn bits(&self) -> usize {
        log2(self.tones)
    }
    pub fn symbol_len(&self) -> usize {
        1 << (self.bits() + 7 - log2(self.bandwidth / 125))
    }
    pub fn symbol_separ(&self) -> usize {
        self.symbol_len() / 2
    }
    pub fn baud(&self) -> f32 {
        RATE / self.symbol_separ() as f32
    }
    pub fn block_seconds(&self) -> f32 {
        (self.spb() * self.symbol_separ()) as f32 / RATE
    }
    pub fn chars_per_second(&self) -> f32 {
        self.bits() as f32 / self.block_seconds()
    }
    /// FFT bin of the first (lowest) tone for a band centred on `center_hz`.
    fn first_carrier(&self, center_hz: f32) -> usize {
        let fc_offset = self.bandwidth as f32 * (1.0 - 0.5 / self.tones as f32) / 2.0;
        let mult = (center_hz - fc_offset) / 500.0;
        ((self.symbol_len() / 16) as f32 * mult) as usize + 1 // float->usize saturates at 0
    }
}

// ------------------------------------------------------------ Walsh-Hadamard

fn gray(b: usize) -> usize {
    b ^ (b >> 1)
}

fn gray_to_binary(g: usize) -> usize {
    let mut b = 0;
    let mut x = g;
    while x != 0 {
        b ^= x;
        x >>= 1;
    }
    b
}

fn fht(d: &mut [f32]) {
    let len = d.len();
    let mut step = 1;
    while step < len {
        let mut ptr = 0;
        while ptr < len {
            for p in ptr..ptr + step {
                let (b1, b2) = (d[p], d[p + step]);
                d[p] = b2 + b1;
                d[p + step] = b2 - b1;
            }
            ptr += 2 * step;
        }
        step *= 2;
    }
}

fn ifht(d: &mut [f32]) {
    let len = d.len();
    let mut step = len / 2;
    while step > 0 {
        let mut ptr = 0;
        while ptr < len {
            for p in ptr..ptr + step {
                let (b1, b2) = (d[p], d[p + step]);
                d[p] = b1 - b2;
                d[p + step] = b1 + b2;
            }
            ptr += 2 * step;
        }
        step /= 2;
    }
}

// --------------------------------------------------------------------- encoder

/// Map a text byte to the character code carried by the FEC block.
fn char_code(b: u8, contestia: bool) -> u8 {
    if contestia {
        let c = b.to_ascii_uppercase();
        match c {
            b' ' => 59,
            b'\r' => 60,
            b'\n' | 0 => 0,
            8 => 61,
            33..=90 => c - 32,
            _ => b'?' - 32,
        }
    } else if b < 128 {
        b
    } else {
        b'.'
    }
}

/// Encode `bits` character codes into `cfg.spb()` symbols of `bits` bits.
fn encode_block(chars: &[u8], bits: usize, cfg: &Config) -> Vec<u8> {
    let spb = cfg.spb();
    let mut out = vec![0u8; spb];
    let mut buf = vec![0f32; spb];
    let mask = if cfg.contestia { 63 } else { 127 };
    for freq_bit in 0..bits {
        let c = (chars.get(freq_bit).copied().unwrap_or(0) & mask) as usize;
        buf.fill(0.0);
        if c < spb {
            buf[c] = 1.0;
        } else {
            buf[c - spb] = -1.0;
        }
        ifht(&mut buf);
        // scramble
        let mut code_bit = (freq_bit * cfg.nshift()) & (spb - 1);
        for v in buf.iter_mut() {
            if cfg.scramble() & (1u64 << code_bit) != 0 {
                *v = -*v;
            }
            code_bit = (code_bit + 1) & (spb - 1);
        }
        let mut rotate = 0;
        for t in 0..spb {
            if buf[t] < 0.0 {
                let mut bit = freq_bit + rotate;
                if bit >= bits {
                    bit -= bits;
                }
                out[t] |= 1 << bit;
            }
            rotate += 1;
            if rotate >= bits {
                rotate -= bits;
            }
        }
    }
    out
}

// ------------------------------------------------------------------- modulator

pub struct Modulator {
    cfg: Config,
    sym_len: usize,
    first_carrier: usize,
    cos: Vec<f32>,
    tap: Vec<f32>,
    tap_ptr: usize,
    phase: i64,
    rng: u32,
}

impl Modulator {
    pub fn new(cfg: Config, center_hz: f32) -> Self {
        let cfg = cfg.normalized();
        let n = cfg.symbol_len();
        Self {
            cfg,
            sym_len: n,
            first_carrier: cfg.first_carrier(center_hz),
            cos: (0..n).map(|i| (TAU * i as f32 / n as f32).cos()).collect(),
            tap: vec![0.0; n],
            tap_ptr: 0,
            phase: 0,
            rng: 0x1234_5678,
        }
    }

    fn rand_bit(&mut self) -> bool {
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        self.rng & 0x8000 != 0
    }

    fn send(&mut self, symbol: u8) {
        let n = self.sym_len as i64;
        let separ = n / 2;
        let freq = (self.first_carrier + CARRIER_SEPAR * gray(symbol as usize)) as i64;
        self.phase = (self.phase + freq * (separ / 2 - n / 2)).rem_euclid(n);
        // add one Hann-shaped tone burst of sym_len samples (overlaps its neighbours by half)
        let mut ph = self.phase as usize;
        let mask = self.sym_len - 1;
        let mut p = self.tap_ptr;
        for t in 0..self.sym_len {
            self.tap[p] += self.cos[ph] * (1.0 - self.cos[t]);
            ph = (ph + freq as usize) & mask;
            p = (p + 1) & mask;
        }
        self.phase = (self.phase + freq * (separ / 2 + n / 2)).rem_euclid(n);
        let differ = n / 4;
        self.phase = (self.phase + if self.rand_bit() { differ } else { -differ }).rem_euclid(n);
    }

    fn output(&mut self) -> Vec<f32> {
        let separ = self.sym_len / 2;
        let mask = self.sym_len - 1;
        let mut out = Vec::with_capacity(separ);
        for _ in 0..separ {
            out.push(self.tap[self.tap_ptr]);
            self.tap[self.tap_ptr] = 0.0;
            self.tap_ptr = (self.tap_ptr + 1) & mask;
        }
        out
    }

    /// Modulate text (7-bit ASCII; other characters become '.'). `idle_blocks` extra blocks of NUL
    /// characters are appended so a receiver's integration pipeline can flush the last characters.
    pub fn transmit_text(&mut self, text: &str, amp: f32, idle_blocks: usize) -> Vec<f32> {
        let bits = self.cfg.bits();
        let mut chars: Vec<u8> = vec![0];
        let contestia = self.cfg.contestia;
        chars.extend(text.bytes().map(|b| char_code(b, contestia)));
        while chars.len() % bits != 0 {
            chars.push(0);
        }
        chars.extend(std::iter::repeat(0).take(idle_blocks * bits));
        let mut out = Vec::new();
        for block in chars.chunks(bits) {
            for &sym in encode_block(block, bits, &self.cfg).iter() {
                self.send(sym);
                out.extend(self.output());
            }
        }
        out.extend(self.output()); // trailing half symbol
        for s in out.iter_mut() {
            *s *= 0.5 * amp; // two overlapping bursts peak at 2.0
        }
        out
    }
}

// --------------------------------------------------------------- soft decoder

struct SoftDecoder {
    bits: usize,
    spb: usize,
    contestia: bool,
    scramble: u64,
    nshift: usize,
    buf: Vec<f32>,
    ptr: usize,
    fht: Vec<f32>,
    chars: [u8; 8],
    signal: f32,
    noise: f32,
}

impl SoftDecoder {
    fn new(bits: usize, cfg: &Config) -> Self {
        let spb = cfg.spb();
        Self {
            bits,
            spb,
            contestia: cfg.contestia,
            scramble: cfg.scramble(),
            nshift: cfg.nshift(),
            buf: vec![0.0; spb * bits],
            ptr: 0,
            fht: vec![0.0; spb],
            chars: [0; 8],
            signal: 0.0,
            noise: 0.0,
        }
    }

    fn input(&mut self, sym: &[f32]) {
        for b in 0..self.bits {
            self.buf[self.ptr] = sym[b];
            self.ptr += 1;
        }
        if self.ptr >= self.buf.len() {
            self.ptr -= self.buf.len();
        }
    }

    fn decode_char(&mut self, freq_bit: usize) {
        let len = self.buf.len();
        let (mut ptr, mut rot) = (self.ptr, freq_bit);
        let spb = self.spb;
        let mut code_bit = (freq_bit * self.nshift) & (spb - 1);
        for t in 0..spb {
            let mut bit = self.buf[ptr + rot];
            if self.scramble & (1u64 << code_bit) != 0 {
                bit = -bit;
            }
            self.fht[t] = bit;
            code_bit = (code_bit + 1) & (spb - 1);
            rot += 1;
            if rot >= self.bits {
                rot -= self.bits;
            }
            ptr += self.bits;
            if ptr >= len {
                ptr -= len;
            }
        }
        let spb = self.spb;
        fht(&mut self.fht[..spb]);
        let (mut peak, mut pos, mut sqr) = (0f32, 0usize, 0f32);
        for (t, &s) in self.fht.iter().enumerate() {
            sqr += s * s;
            if s.abs() > peak.abs() {
                peak = s;
                pos = t;
            }
        }
        let mut c = pos as u8;
        if peak < 0.0 {
            c += spb as u8;
        }
        sqr -= peak * peak;
        if self.contestia && c > 0 {
            // back from the 6-bit Contestia code to ASCII
            c = match c {
                59 => b' ',
                60 => b'\r',
                61 => 8,
                _ => c + 32,
            };
        }
        self.chars[freq_bit] = c;
        self.noise += sqr / (spb - 1) as f32;
        self.signal += peak.abs();
    }

    fn process(&mut self) {
        self.signal = 0.0;
        self.noise = 0.0;
        for fb in 0..self.bits {
            self.decode_char(fb);
        }
        self.signal /= self.bits as f32;
        self.noise /= self.bits as f32;
    }

    fn packed(&self) -> u64 {
        let mut v = 0u64;
        for b in (0..self.bits).rev() {
            v = (v << 8) | self.chars[b] as u64;
        }
        v
    }
}

#[derive(Clone, Copy, Default)]
struct Lp3 {
    o1: f32,
    o2: f32,
    out: f32,
}

impl Lp3 {
    fn process(&mut self, inp: f32, weight: f32) {
        let w = weight * 2.0;
        let d_i1 = (inp - self.o1) * w;
        let d12 = (self.o1 - self.o2) * w;
        let d23 = (self.o2 - self.out) * w;
        self.o1 += d_i1;
        self.o2 += d12;
        self.out += d23;
        self.o2 += d23 * 0.1;
    }
}

// ----------------------------------------------------------- input conditioner

/// Spectral whitening / peak limiting front end ("MFSK_InputProcessor"): equalises the passband and
/// suppresses strong narrow carriers before demodulation.
struct InputProc {
    n: usize,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    in_ring: Vec<f32>,
    in_ptr: usize,
    out_ring: Vec<f32>,
    out_ptr: usize,
    buf: Vec<Complex<f32>>,
    energy: Vec<f32>,
}

fn box_sum_pass(energy: &mut [f32], len: usize, mut f: impl FnMut(usize, f32, &mut [f32])) {
    // sliding sum over the last `len` inputs, calling f(center_idx, sum, energy) once the window is full
    let max_freq = 3 * (energy.len() / 4);
    let mut tap = vec![0f32; len];
    let (mut ptr, mut sum) = (0usize, 0f32);
    let mut push = |x: f32, tap: &mut Vec<f32>| {
        sum -= tap[ptr];
        sum += x;
        tap[ptr] = x;
        ptr = (ptr + 1) % len;
        sum
    };
    let mut freq = 0;
    while freq < len.min(energy.len()) {
        push(energy[freq], &mut tap);
        freq += 1;
    }
    let mut idx = len / 2;
    while freq < max_freq {
        let s = push(energy[freq], &mut tap);
        f(idx, s, energy);
        freq += 1;
        idx += 1;
    }
}

impl InputProc {
    fn new(n: usize) -> Self {
        let mut p = FftPlanner::new();
        Self {
            n,
            fwd: p.plan_fft_forward(n),
            inv: p.plan_fft_inverse(n),
            window: (0..n).map(|t| (std::f32::consts::PI * t as f32 / n as f32).sin()).collect(),
            in_ring: vec![0.0; n],
            in_ptr: 0,
            out_ring: vec![0.0; n],
            out_ptr: 0,
            buf: vec![Complex::new(0.0, 0.0); n],
            energy: vec![0.0; n / 2],
        }
    }

    fn limit_peaks(&mut self, spec: &mut [Complex<f32>], len: usize, threshold: f32) {
        let mut scale: Vec<(usize, f32)> = Vec::new();
        box_sum_pass(&mut self.energy, len.max(1), |idx, sum, energy| {
            let signal = energy[idx];
            let limit = (sum / len as f32).max(0.0) * threshold;
            if signal > limit && signal > 0.0 {
                scale.push((idx, (limit / signal).sqrt()));
                energy[idx] = limit;
            }
        });
        for (idx, s) in scale {
            spec[idx] *= s;
        }
    }

    fn average_energy(&mut self, len: usize) {
        let len = len.max(1);
        let spec_len = self.energy.len();
        let max_freq = 3 * (spec_len / 4);
        let scale = 1.0 / len as f32;
        let src = self.energy.clone();
        let mut sum = 0f32;
        let mut freq = 0;
        while freq < len.min(spec_len) {
            sum += src[freq];
            freq += 1;
        }
        let first = (sum * scale).max(0.0);
        let mut idx = 0;
        while idx < len / 2 {
            self.energy[idx] = first;
            idx += 1;
        }
        let mut last = first;
        while freq < max_freq {
            sum += src[freq] - src[freq - len];
            last = (sum * scale).max(0.0);
            self.energy[idx] = last;
            freq += 1;
            idx += 1;
        }
        while idx < spec_len {
            self.energy[idx] = last;
            idx += 1;
        }
    }

    fn process_spectra(&mut self) {
        let half = self.n / 2;
        let mut spec: Vec<Complex<f32>> = self.buf[..half].to_vec();
        for f in 0..half {
            self.energy[f] = spec[f].norm_sqr();
        }
        for _ in 0..3 {
            self.limit_peaks(&mut spec, self.n / 64, 4.0);
        }
        self.average_energy(self.n / 96);
        self.average_energy(self.n / 64);
        for f in 0..half {
            let e = self.energy[f];
            if e > 1e-20 {
                spec[f] *= 1.0 / e.sqrt();
            }
        }
        self.buf[..half].copy_from_slice(&spec);
    }

    /// One hop of n/2 new samples; returns n/2 conditioned samples.
    fn hop(&mut self, input: &[f32]) -> Vec<f32> {
        let n = self.n;
        for &x in input {
            self.in_ring[self.in_ptr] = x;
            self.in_ptr = (self.in_ptr + 1) % n;
        }
        for t in 0..n {
            self.buf[t] = Complex::new(self.in_ring[(self.in_ptr + t) % n] * self.window[t], 0.0);
        }
        self.fwd.process(&mut self.buf);
        self.process_spectra();
        // Hermitian-extend so the inverse transform is real
        let half = n / 2;
        self.buf[0] = Complex::new(self.buf[0].re, 0.0);
        for k in 1..half {
            self.buf[n - k] = self.buf[k].conj();
        }
        self.buf[half] = Complex::new(0.0, 0.0);
        self.inv.process(&mut self.buf);
        let norm = 1.0 / n as f32;
        for t in 0..n {
            let i = (self.out_ptr + t) % n;
            self.out_ring[i] += self.buf[t].re * norm * self.window[t];
        }
        let mut out = Vec::with_capacity(n / 2);
        for _ in 0..n / 2 {
            out.push(self.out_ring[self.out_ptr]);
            self.out_ring[self.out_ptr] = 0.0;
            self.out_ptr = (self.out_ptr + 1) % n;
        }
        out
    }

    fn limit_output(buf: &mut [f32], threshold: f32) {
        let rms = (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt();
        let lim = rms * threshold;
        if !(lim > 0.0) || !lim.is_finite() {
            return;
        }
        for s in buf.iter_mut() {
            *s = s.clamp(-lim, lim);
        }
    }

    /// Process a full window of n new samples (two hops), as the reference does.
    fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let h = self.n / 2;
        let mut out = self.hop(&input[..h]);
        out.extend(self.hop(&input[h..]));
        Self::limit_output(&mut out, 2.5);
        Self::limit_output(&mut out, 2.5);
        out
    }
}

// ----------------------------------------------------------------- demodulator

pub struct Demodulator {
    cfg: Config,
    center: f32,
    bits: usize,
    sym_len: usize,
    separ: usize,
    first_carrier: usize,
    margin: usize,
    width: usize,
    freq_offsets: usize,
    block_phases: usize,
    sync_integ: usize,
    pub threshold: f32,
    // front end
    input_proc: InputProc,
    in_buf: Vec<f32>,
    // symbol demodulator
    fft: Arc<dyn Fft<f32>>,
    shape: Vec<f32>,
    tap: Vec<f32>,
    tap_ptr: usize,
    fbuf: Vec<Complex<f32>>,
    energy: [Vec<f32>; SLICES],
    // sync
    decoders: Vec<SoftDecoder>,
    pipe: Vec<Vec<u64>>,
    pipe_ptr: Vec<usize>,
    sync_signal: Vec<Lp3>,
    sync_noise: Vec<Lp3>,
    block_phase: usize,
    best_signal: f32,
    best_phase: usize,
    best_off: usize,
    snr: f32,
    filter_weight: f32,
}

impl Demodulator {
    pub fn new(cfg: Config, center_hz: f32) -> Self {
        let cfg = cfg.normalized();
        let bits = cfg.bits();
        let sym_len = cfg.symbol_len();
        let first_carrier = cfg.first_carrier(center_hz);
        let margin = 8usize.min(first_carrier).max(2);
        let width = (cfg.tones * CARRIER_SEPAR - 1) + 2 * margin;
        let freq_offsets = 2 * margin + 1;
        let block_phases = SLICES * cfg.spb();
        let sync_integ = 4;
        let mut planner = FftPlanner::new();
        Self {
            cfg,
            center: center_hz,
            bits,
            sym_len,
            separ: sym_len / 2,
            first_carrier,
            margin,
            width,
            freq_offsets,
            block_phases,
            sync_integ,
            threshold: 3.0,
            input_proc: InputProc::new(16 * sym_len),
            in_buf: Vec::new(),
            fft: planner.plan_fft_forward(sym_len),
            shape: (0..sym_len).map(|t| (1.0 - (TAU * t as f32 / sym_len as f32).cos()) / sym_len as f32).collect(),
            tap: vec![0.0; sym_len],
            tap_ptr: 0,
            fbuf: vec![Complex::new(0.0, 0.0); sym_len],
            energy: [vec![0.0; width], vec![0.0; width]],
            decoders: (0..SLICES * freq_offsets).map(|_| SoftDecoder::new(bits, &cfg)).collect(),
            pipe: vec![vec![0u64; sync_integ * freq_offsets]; block_phases],
            pipe_ptr: vec![0; block_phases],
            sync_signal: vec![Lp3::default(); block_phases * freq_offsets],
            sync_noise: vec![Lp3::default(); block_phases * freq_offsets],
            block_phase: 0,
            best_signal: 0.0,
            best_phase: 0,
            best_off: 0,
            snr: 0.0,
            filter_weight: 1.0 / sync_integ as f32,
        }
    }

    pub fn config(&self) -> Config {
        self.cfg
    }

    pub fn set_freq(&mut self, center_hz: f32) {
        if (center_hz - self.center).abs() > f32::EPSILON {
            let (cfg, th) = (self.cfg, self.threshold);
            *self = Demodulator::new(cfg, center_hz);
            self.threshold = th;
        }
    }

    /// Integrated signal-to-noise figure used by the squelch (printing needs >= threshold).
    pub fn snr(&self) -> f32 {
        self.snr
    }

    pub fn locked(&self) -> bool {
        self.snr >= self.threshold
    }

    /// Frequency offset of the strongest sync hypothesis, in Hz.
    pub fn freq_offset_hz(&self) -> f32 {
        (self.best_off as f32 - (self.freq_offsets / 2) as f32) * (RATE / self.sym_len as f32)
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        self.in_buf.extend_from_slice(samples);
        let n = self.input_proc.n;
        while self.in_buf.len() >= n {
            let window: Vec<f32> = self.in_buf.drain(..n).collect();
            let out = self.input_proc.process(&window);
            for sym in out.chunks(self.separ) {
                self.process_symbol(sym, text);
            }
        }
    }

    /// Push silence through the pipeline so the last decoded block is released.
    pub fn flush(&mut self, text: &mut String) {
        let n = self.input_proc.n;
        let flush_len = self.separ * self.cfg.spb() * self.sync_integ * 2;
        let zeros = vec![0.0f32; n];
        // finish the partially filled window first
        let pad = (n - self.in_buf.len() % n) % n;
        let mut fed = 0;
        self.process(&vec![0.0; pad], text);
        while fed < flush_len + n {
            self.process(&zeros, text);
            fed += n;
        }
    }

    fn spectra_energy(&mut self, slice: usize) {
        for (t, c) in self.fbuf.iter_mut().enumerate() {
            *c = Complex::new(self.tap[(self.tap_ptr + t) % self.sym_len] * self.shape[t], 0.0);
        }
        self.fft.process(&mut self.fbuf);
        let base = self.first_carrier - self.margin;
        let half = self.sym_len / 2;
        for i in 0..self.width {
            let f = base + i;
            self.energy[slice][i] = if f < half { self.fbuf[f].norm_sqr() } else { 0.0 };
        }
    }

    fn feed_tap(&mut self, input: &[f32]) {
        for &x in input {
            self.tap[self.tap_ptr] = x;
            self.tap_ptr = (self.tap_ptr + 1) % self.sym_len;
        }
    }

    fn soft_decode(&self, slice: usize, freq_offset: isize, out: &mut [f32; 8]) {
        out[..self.bits].fill(0.0);
        let start = (self.margin as isize + freq_offset) as usize;
        let e = &self.energy[slice];
        let mut total = 0f32;
        for idx in 0..self.cfg.tones {
            let sym = gray_to_binary(idx);
            let en = e[start + idx * CARRIER_SEPAR];
            let en = en * en;
            total += en;
            for bit in 0..self.bits {
                if sym & (1 << bit) != 0 {
                    out[bit] -= en;
                } else {
                    out[bit] += en;
                }
            }
        }
        if total > 0.0 {
            for b in 0..self.bits {
                out[b] /= total;
            }
        }
    }

    fn process_symbol(&mut self, input: &[f32], text: &mut String) {
        // two FFT slices per symbol, a quarter symbol-length apart
        let q = self.separ / 2;
        self.feed_tap(&input[..q]);
        self.spectra_energy(0);
        self.feed_tap(&input[q..self.separ]);
        self.spectra_energy(1);

        let fo = self.freq_offsets;
        let mut sym = [0f32; 8];
        for slice in 0..SLICES {
            let bp = self.block_phase;
            let (mut best_slice_sig, mut best_slice_off) = (0f32, 0usize);
            let pipe_slot = self.pipe_ptr[bp] * fo;
            for off in 0..fo {
                self.soft_decode(slice, off as isize - (fo / 2) as isize, &mut sym);
                let dec = &mut self.decoders[slice * fo + off];
                dec.input(&sym);
                dec.process();
                self.pipe[bp][pipe_slot + off] = dec.packed();
                let (sig, noise) = (dec.signal, dec.noise);
                let w = self.filter_weight;
                self.sync_noise[bp * fo + off].process(noise, w);
                let s = &mut self.sync_signal[bp * fo + off];
                s.process(sig, w);
                if s.out > best_slice_sig {
                    best_slice_sig = s.out;
                    best_slice_off = off;
                }
            }
            self.pipe_ptr[bp] = (self.pipe_ptr[bp] + 1) % self.sync_integ;

            if bp == self.best_phase {
                self.best_signal = best_slice_sig;
                self.best_off = best_slice_off;
            } else if best_slice_sig > self.best_signal {
                self.best_signal = best_slice_sig;
                self.best_phase = bp;
                self.best_off = best_slice_off;
            }

            let mut dist = bp as isize - self.best_phase as isize;
            if dist < 0 {
                dist += self.block_phases as isize;
            }
            if dist as usize == self.block_phases / 2 {
                // the reference reads the noise integrator one row past this phase (offset 0)
                let noise = self.sync_noise[((bp + 1) % self.block_phases) * fo].out.max(0.0).sqrt();
                self.snr = if noise == 0.0 { 0.0 } else { self.best_signal / noise };
                if self.snr >= self.threshold {
                    let slot = self.pipe_ptr[self.best_phase] * fo + self.best_off;
                    let mut block = self.pipe[self.best_phase][slot];
                    for _ in 0..self.bits {
                        emit(text, (block & 0xff) as u8);
                        block >>= 8;
                    }
                }
                if self.snr > 100.0 {
                    self.snr = 0.0;
                }
            }
            self.block_phase += 1;
        }
        if self.block_phase >= self.block_phases {
            self.block_phase -= self.block_phases;
        }
    }
}

fn emit(text: &mut String, c: u8) {
    match c {
        10 => text.push('\n'),
        32..=126 => text.push(c as char),
        _ => {} // NUL (idle), CR, control codes
    }
}

// ----------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_matches_reference_table() {
        let c = Config { tones: 32, bandwidth: 1000, contestia: false }.normalized();
        assert_eq!(c.symbol_len(), 512);
        assert!((c.baud() - 31.25).abs() < 1e-3);
        assert!((c.block_seconds() - 2.048).abs() < 1e-3);
        let c = Config { tones: 8, bandwidth: 250, contestia: false }.normalized();
        assert_eq!(c.symbol_len(), 1 << (3 + 7 - 1));
        let c = Config { tones: 100, bandwidth: 3000, contestia: false }.normalized();
        assert_eq!((c.tones, c.bandwidth), (64, 2000));
        assert_eq!(gray_to_binary(gray(173)), 173);
    }

    #[test]
    fn fht_inverse() {
        let mut d = [0f32; 64];
        d[17] = 1.0;
        let orig = d;
        ifht(&mut d);
        fht(&mut d);
        for i in 0..64 {
            assert!((d[i] - 64.0 * orig[i]).abs() < 1e-3);
        }
    }

    /// FEC only: encode a block, feed perfect +/-1 soft bits, decode the same characters back.
    #[test]
    fn fec_roundtrip_all_tone_counts() {
        for bits in 1..=8usize {
            let chars: Vec<u8> = (0..bits).map(|i| b"Olivia73"[i % 8] as u8).collect();
            let cfg = Config::default();
            let block = encode_block(&chars, bits, &cfg);
            let mut dec = SoftDecoder::new(bits, &cfg);
            for &sym in block.iter() {
                let soft: Vec<f32> = (0..bits).map(|b| if sym & (1 << b) != 0 { -1.0 } else { 1.0 }).collect();
                dec.input(&soft);
            }
            dec.process();
            assert_eq!(&dec.chars[..bits], &chars[..], "bits={bits}");
        }
    }

    /// Contestia FEC: 6-bit character set (upper case only), shorter blocks, different scrambler.
    #[test]
    fn contestia_fec_roundtrip() {
        let cfg = Config::contestia_default();
        assert_eq!(cfg.spb(), 32);
        for bits in 1..=8usize {
            let text: Vec<u8> = (0..bits).map(|i| b"CQ DE W1AW 73!"[i % 14]).collect();
            let codes: Vec<u8> = text.iter().map(|&b| char_code(b, true)).collect();
            let block = encode_block(&codes, bits, &cfg);
            assert_eq!(block.len(), 32);
            let mut dec = SoftDecoder::new(bits, &cfg);
            for &sym in block.iter() {
                let soft: Vec<f32> = (0..bits).map(|b| if sym & (1 << b) != 0 { -1.0 } else { 1.0 }).collect();
                dec.input(&soft);
            }
            dec.process();
            assert_eq!(&dec.chars[..bits], &text[..], "bits={bits}");
        }
    }

    #[test]
    fn contestia_charset() {
        assert_eq!(char_code(b'a', true), char_code(b'A', true));
        assert_eq!(char_code(b' ', true), 59);
        assert_eq!(char_code(b'\n', true), 0);
        assert_eq!(char_code(b'~', true), b'?' - 32);
        assert_eq!(char_code(b'0', true), b'0' - 32);
    }

    #[test]
    fn contestia_audio_loopback() {
        for (tones, bw) in [(16usize, 500usize), (8, 250), (32, 1000), (4, 125)] {
            let cfg = Config { tones, bandwidth: bw, contestia: true };
            let out = loopback(cfg, 1500.0, 1500.0, 0.0, 2222, "CQ CQ DE W1AW K");
            assert!(out.contains("CQ CQ DE W1AW K"), "{tones}/{bw}: got {out:?}");
        }
    }

    #[test]
    fn contestia_with_offset_and_noise() {
        let out = loopback(Config::contestia_default(), 1500.0, 1520.0, 0.4, 4000, "TEST DE K1ABC");
        assert!(out.contains("TEST DE K1ABC"), "got {out:?}");
    }

    fn lcg(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }

    fn loopback(cfg: Config, tx_hz: f32, rx_hz: f32, noise: f32, lead: usize, msg: &str) -> String {
        let mut m = Modulator::new(cfg, tx_hz);
        let mut audio = vec![0.0f32; lead];
        audio.extend(m.transmit_text(msg, 0.5, 0));
        let mut seed = 4242;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, rx_hz);
        let mut out = String::new();
        d.process(&audio, &mut out);
        d.flush(&mut out);
        out
    }

    #[test]
    fn audio_loopback_default_mode() {
        let msg = "CQ CQ de W1AW pse k";
        let out = loopback(Config::default(), 1500.0, 1500.0, 0.0, 3333, msg);
        assert!(out.contains(msg), "got {out:?}");
    }

    #[test]
    fn audio_loopback_other_modes() {
        for (tones, bw, hz) in [(16usize, 500usize, 1500.0f32), (8, 250, 1200.0), (4, 125, 1000.0), (64, 2000, 1500.0)] {
            let cfg = Config { tones, bandwidth: bw, contestia: false };
            let msg = "TEST DE K1ABC";
            let out = loopback(cfg, hz, hz, 0.0, 1111, msg);
            assert!(out.contains(msg), "{tones}/{bw}: got {out:?}");
        }
    }

    #[test]
    fn frequency_offset_and_noise() {
        let msg = "Hello from Rust";
        // receiver tuned 30 Hz away from the transmitter, with noise
        let out = loopback(Config::default(), 1500.0, 1530.0, 0.4, 5000, msg);
        assert!(out.contains(msg), "got {out:?}");
    }
}

#[cfg(test)]
mod wavcheck {
    use super::*;

    /// `DIGIRS_WAV=path DIGIRS_CENTER=1156 cargo test olivia::wavcheck -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wav_file() {
        let Ok(path) = std::env::var("DIGIRS_WAV") else { return };
        let b = std::fs::read(path).unwrap();
        let x: Vec<f32> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        let c0: f32 = std::env::var("DIGIRS_CENTER").ok().and_then(|v| v.parse().ok()).unwrap_or(1500.0);
        for contestia in [false, true] {
            for (tones, bandwidth) in [(16, 250), (8, 250), (32, 250), (8, 125), (16, 500), (32, 500), (4, 125), (8, 500), (32, 1000)] {
                let cfg = Config { tones, bandwidth, contestia };
                let mut d = Demodulator::new(cfg, c0);
                let mut out = String::new();
                d.process(&x, &mut out);
                d.flush(&mut out);
                let shown: String = out.chars().map(|c| if c.is_control() { '.' } else { c }).collect();
                eprintln!("{} {tones}/{bandwidth} snr {:.1} off {:.1}: {}", if contestia { "Contestia" } else { "Olivia" }, d.snr(), d.freq_offset_hz(), shown);
            }
        }
    }
}
