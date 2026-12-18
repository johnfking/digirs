//! DominoEX modem (Micro, 4, 8, 16) at 8 kHz.
//!
//! DominoEX is incremental-frequency-keyed MFSK: 18 tones, and each character is sent as one to three
//! nibbles, where a nibble is the *step* from the previous tone (plus a fixed offset of 2). Because only
//! the step matters, it tolerates tuning error and drift well. The varicode is the one from Fldigi (GPL).
//! The 11025 Hz variants (5, 11, 22, 44, 88) are not offered: they need a different audio rate.

use crate::domino_varicode::VARICODE;
use crate::dsp::{RATE, TAU};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const NUMTONES: usize = 18;

pub struct Spec {
    pub name: &'static str,
    pub symlen: usize,
    /// 2 for modes whose tones sit two FFT bins apart
    pub spaced: usize,
}

pub const SPECS: [Spec; 4] = [
    Spec { name: "DominoEX Micro", symlen: 4000, spaced: 1 },
    Spec { name: "DominoEX 4", symlen: 2048, spaced: 2 },
    Spec { name: "DominoEX 8", symlen: 1024, spaced: 2 },
    Spec { name: "DominoEX 16", symlen: 512, spaced: 1 },
];

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub struct Config {
    pub index: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { index: 3 } // DominoEX 16
    }
}

impl Config {
    pub fn spec(&self) -> &'static Spec {
        &SPECS[self.index.min(SPECS.len() - 1)]
    }
    pub fn tone_spacing(&self) -> f32 {
        let s = self.spec();
        RATE * s.spaced as f32 / s.symlen as f32
    }
    pub fn bandwidth(&self) -> f32 {
        NUMTONES as f32 * self.tone_spacing()
    }
    pub fn baud(&self) -> f32 {
        RATE / self.spec().symlen as f32
    }
    /// About 2.2 nibbles per character on average.
    pub fn chars_per_second(&self) -> f32 {
        self.baud() / 2.2
    }
}

fn nibbles(c: usize) -> ([u8; 3], usize) {
    let code = VARICODE[c];
    let len = if code[1] == 0 { 1 } else if code[2] == 0 { 2 } else { 3 };
    (code, len)
}

// ------------------------------------------------------------------- transmit

pub struct Modulator {
    cfg: Config,
    center: f32,
}

impl Modulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        Self { cfg, center }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut syms: Vec<u8> = Vec::new();
        let mut send = |c: usize, syms: &mut Vec<u8>| {
            let (code, len) = nibbles(c);
            syms.extend_from_slice(&code[..len]);
        };
        // secondary NULs: idle that prints nothing but gives the receiver steps to find its timing from
        for _ in 0..10 {
            send(256, &mut syms);
        }
        send(b'\r' as usize, &mut syms);
        send(2, &mut syms); // STX
        send(b'\r' as usize, &mut syms);
        for b in text.bytes() {
            send(b as usize, &mut syms);
        }
        send(b'\r' as usize, &mut syms);
        send(4, &mut syms); // EOT
        send(b'\r' as usize, &mut syms);
        for _ in 0..4 {
            send(256, &mut syms);
        }

        let spec = self.cfg.spec();
        let spacing = self.cfg.tone_spacing();
        let low = self.center - self.cfg.bandwidth() / 2.0;
        let mut out = Vec::with_capacity(syms.len() * spec.symlen);
        let mut phase = 0.0f64;
        let mut tone = 0usize;
        for &sym in &syms {
            tone = (tone + 2 + sym as usize) % NUMTONES;
            let f = low + (tone as f32 + 0.5) * spacing;
            let inc = TAU as f64 * f as f64 / RATE as f64;
            for _ in 0..spec.symlen {
                out.push(amp * phase.cos() as f32);
                phase += inc;
                if phase > TAU as f64 {
                    phase -= TAU as f64;
                }
            }
        }
        let fade = ((0.02 * RATE) as usize).min(out.len() / 2);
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
    since_lock: usize,
    prev_tone: Option<usize>,
    buf: Vec<u8>, // nibbles of the character being received
    decode: HashMap<u16, usize>,
    armed: bool,
    nuls: usize,
    pending: String,
    pending_syms: usize,
}

impl Demodulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        let s = cfg.spec();
        let basetone = ((1000.0 * s.symlen as f32 / RATE).round() as usize).max(2);
        let twiddle = (0..NUMTONES)
            .map(|k| {
                let a = std::f64::consts::TAU * (basetone + k * s.spaced) as f64 / s.symlen as f64;
                (a.cos(), a.sin())
            })
            .collect();
        let mut decode = HashMap::new();
        for c in 0..512usize {
            let (code, len) = nibbles(c);
            let key = match len {
                1 => code[0] as u16,
                2 => (code[0] as u16) << 4 | code[1] as u16,
                _ => (code[0] as u16) << 8 | (code[1] as u16) << 4 | code[2] as u16,
            };
            // the primary alphabet wins where the two share a code
            decode.entry(key).or_insert(c);
        }
        Self {
            cfg,
            center,
            mix_phase: 0.0,
            ring: vec![(0.0, 0.0); s.symlen],
            ring_pos: 0,
            twiddle,
            bins: vec![(0.0, 0.0); NUMTONES],
            sync_avg: vec![0.0; s.symlen],
            best: 0,
            pos: 0,
            quality: 0.0,
            locked: false,
            since_lock: 0,
            prev_tone: None,
            buf: Vec::new(),
            decode,
            armed: false,
            nuls: 0,
            pending: String::new(),
            pending_syms: 0,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub fn quality(&self) -> f32 {
        self.quality
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let s = self.cfg.spec();
        let n = s.symlen;
        let bin_hz = RATE as f64 / n as f64;
        let basetone = ((1000.0 * n as f32 / RATE).round() as usize).max(2);
        // tone 0 sits half a tone spacing above the bottom of the band; shift it onto bin `basetone`
        let f0 = self.center as f64 - self.cfg.bandwidth() as f64 / 2.0 + 0.5 * self.cfg.tone_spacing() as f64;
        let w = std::f64::consts::TAU * (f0 - basetone as f64 * bin_hz) / RATE as f64;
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
            let alpha = if self.since_lock < 40 { 0.25 } else { 0.03 };
            let a = &mut self.sync_avg[self.pos];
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
        let width = (n / 100).clamp(2, 12);
        let smooth = |p: usize| -> f32 {
            let mut t = 0.0;
            for d in 0..=2 * width {
                t += self.sync_avg[(p + n + d - width) % n];
            }
            t
        };
        let mut best = self.best;
        let mut bv = smooth(best);
        // step by a few samples: the peak is broad, and this keeps the search cheap for long symbols
        let step = (n / 512).max(1);
        let mut p = 0;
        while p < n {
            let v = smooth(p);
            if v > bv * 1.08 {
                best = p;
                bv = v;
            }
            p += step;
        }
        self.best = best;
    }

    fn symbol(&mut self, text: &mut String) {
        let mags: Vec<f64> = self.bins.iter().map(|b| (b.0 * b.0 + b.1 * b.1).sqrt()).collect();
        let sum: f64 = mags.iter().sum::<f64>().max(1e-12);
        let avg = sum / NUMTONES as f64;
        let (mut tone, mut mx) = (0usize, 0.0f64);
        for (i, &m) in mags.iter().enumerate() {
            if m > mx {
                mx = m;
                tone = i;
            }
        }
        let q = (((mx / avg) - 1.0) / (NUMTONES as f64 - 1.0)) as f32;
        self.quality += 0.15 * (q - self.quality);
        if !self.locked && self.quality > 0.3 {
            self.locked = true;
            self.since_lock = 0;
            self.prev_tone = None;
            self.buf.clear();
            self.armed = false;
            self.nuls = 0;
            self.pending.clear();
            self.pending_syms = 0;
            self.sync_avg.iter_mut().for_each(|v| *v = 0.0);
        } else if self.locked && self.quality < 0.18 {
            self.locked = false;
        }
        if !self.locked {
            self.prev_tone = None;
            return;
        }
        self.since_lock += 1;

        let Some(prev) = self.prev_tone.replace(tone) else { return };
        let c = (tone as i32 - prev as i32 - 2).rem_euclid(NUMTONES as i32) as u8;
        if c >= 16 {
            return; // not a valid step: noise
        }
        self.pending_syms += 1;

        // a nibble without its top bit set starts a new character: finish the one before it
        if c & 8 == 0 && !self.buf.is_empty() {
            if self.buf.len() <= 3 {
                let key = self.buf.iter().fold(0u16, |k, &n| (k << 4) | n as u16);
                if let Some(&ch) = self.decode.get(&key) {
                    self.character(ch, text);
                }
            }
            self.buf.clear();
        }
        if self.buf.len() < 4 {
            self.buf.push(c);
        }
        if !self.armed && self.pending_syms > 150 {
            self.release(text);
        }
    }

    fn release(&mut self, text: &mut String) {
        self.armed = true;
        text.push_str(&self.pending);
        self.pending.clear();
    }

    fn character(&mut self, ch: usize, text: &mut String) {
        if self.armed {
            push_char(text, ch);
            return;
        }
        // Until three idle characters in a row confirm good timing, hold decoded text back.
        if ch == 256 {
            self.nuls += 1;
            if self.nuls >= 3 {
                self.armed = true;
                self.pending.clear();
            }
        } else {
            self.nuls = 0;
            push_char(&mut self.pending, ch);
        }
    }
}

fn push_char(out: &mut String, ch: usize) {
    match ch {
        10 | 13 => {
            if ch == 10 {
                out.push('\n');
            }
        }
        9 | 8 | 32..=126 => out.push(ch as u8 as char),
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
        let mut seed = 777;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, rx);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn varicode_is_decodable() {
        let mut d = Demodulator::new(Config::default(), 1500.0);
        for c in 0..256usize {
            let (code, len) = nibbles(c);
            let key = match len {
                1 => code[0] as u16,
                2 => (code[0] as u16) << 4 | code[1] as u16,
                _ => (code[0] as u16) << 8 | (code[1] as u16) << 4 | code[2] as u16,
            };
            assert_eq!(d.decode.get(&key), Some(&c), "char {c} code {code:?}");
            assert!(code[0] < 8, "first nibble of {c} must have its top bit clear");
            if len > 1 {
                assert!(code[1] >= 8);
            }
        }
        d.set_freq(1000.0);
    }

    #[test]
    fn all_modes_clean_loopback() {
        let msg = "CQ CQ DE W1AW K";
        for (i, s) in SPECS.iter().enumerate() {
            let out = run(i, 1500.0, 1500.0, 0.0, 1234, msg);
            assert!(out.contains(msg), "{}: got {out:?}", s.name);
        }
    }

    #[test]
    fn full_ascii_roundtrip() {
        let msg = "The quick brown fox, jumps over 13 lazy dogs! (#$%&*+-/:;<=>?@[]^_) 73\n";
        let out = run(3, 1400.0, 1400.0, 0.0, 500, msg);
        assert!(out.contains(msg), "got {out:?}");
    }

    #[test]
    fn any_start_time_and_tuning_error() {
        for lead in [0usize, 100, 777, 2001] {
            let out = run(3, 1500.0, 1503.0, 0.0, lead, "CQ DE K1ABC");
            assert!(out.contains("CQ DE K1ABC"), "lead {lead}: got {out:?}");
        }
    }

    #[test]
    fn through_noise() {
        let out = run(3, 1500.0, 1500.0, 1.0, 1000, "CQ DE K1ABC K");
        assert!(out.contains("CQ DE K1ABC"), "got {out:?}");
        let out = run(2, 1500.0, 1500.0, 1.5, 1000, "CQ DE K1ABC K");
        assert!(out.contains("CQ DE K1ABC"), "DominoEX 8: got {out:?}");
    }

    #[test]
    fn squelch_stays_closed_on_noise() {
        let mut seed = 3;
        let noise: Vec<f32> = (0..8000 * 40).map(|_| 0.5 * lcg(&mut seed)).collect();
        for idx in 0..SPECS.len() {
            let mut d = Demodulator::new(Config { index: idx }, 1500.0);
            let mut out = String::new();
            d.process(&noise, &mut out);
            assert!(out.len() <= 4, "{} printed {out:?}", SPECS[idx].name);
        }
    }
}
