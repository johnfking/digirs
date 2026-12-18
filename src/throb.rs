//! Throb and ThrobX modems at 8 kHz (after the Fldigi implementation, GPL).
//!
//! Throb sends one or two tones at once, shaped into a slow pulse: each symbol is a pair of tones out of
//! nine (Throb) or eleven (ThrobX). Throb1/2/4 are about 1, 2 and 4 symbols per second. The receiver
//! mixes to baseband, drops the rate by 32, correlates against every tone's pulse, and takes the two
//! strongest tones as the symbol. There is no AFC: tune to within about a hertz of the other station.

use crate::dsp::{RATE, TAU};
use serde::{Deserialize, Serialize};

const DOWN: usize = 32;

pub struct Spec {
    pub name: &'static str,
    pub symlen: usize,
    pub full_pulse: bool,
    pub x: bool,
    pub wide: bool,
}

pub const SPECS: [Spec; 6] = [
    Spec { name: "Throb 1", symlen: 8192, full_pulse: false, x: false, wide: false },
    Spec { name: "Throb 2", symlen: 4096, full_pulse: false, x: false, wide: false },
    Spec { name: "Throb 4", symlen: 2048, full_pulse: true, x: false, wide: true },
    Spec { name: "ThrobX 1", symlen: 8192, full_pulse: false, x: true, wide: false },
    Spec { name: "ThrobX 2", symlen: 4096, full_pulse: false, x: true, wide: false },
    Spec { name: "ThrobX 4", symlen: 2048, full_pulse: true, x: true, wide: true },
];

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub struct Config {
    pub index: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { index: 1 }
    }
}

impl Config {
    pub fn spec(&self) -> &'static Spec {
        &SPECS[self.index.min(SPECS.len() - 1)]
    }
    fn freqs(&self) -> Vec<f32> {
        let s = self.spec();
        if s.x {
            let step = if s.wide { 15.625 } else { 7.8125 };
            (0..11).map(|i| (i as f32 - 5.0) * step).collect()
        } else {
            let step = if s.wide { 16.0 } else { 8.0 };
            (0..9).map(|i| (i as f32 - 4.0) * step).collect()
        }
    }
    pub fn bandwidth(&self) -> f32 {
        let f = self.freqs();
        f[f.len() - 1] - f[0]
    }
    pub fn symbols_per_second(&self) -> f32 {
        RATE / self.spec().symlen as f32
    }
}

// 1-based tone pairs, as in Fldigi
const PAIRS: [(u8, u8); 45] = [
    (5, 5), (4, 5), (1, 2), (1, 3), (1, 4), (4, 6), (1, 5), (1, 6), (1, 7), (3, 7), (1, 8), (2, 3), (2, 4), (2, 8),
    (2, 5), (5, 6), (2, 6), (2, 9), (3, 4), (3, 5), (1, 9), (3, 6), (8, 9), (3, 8), (3, 3), (2, 2), (1, 1), (3, 9),
    (4, 7), (4, 8), (4, 9), (5, 7), (5, 8), (5, 9), (6, 7), (6, 8), (6, 9), (7, 8), (7, 9), (8, 8), (7, 7), (6, 6),
    (4, 4), (9, 9), (2, 7),
];
const CHARS: &[u8; 45] = b"\0ABCD\0FGHIJKLMNOPQRSTUVWXYZ1234567890,.'/)(E ";

const XPAIRS: [(u8, u8); 55] = [
    (6, 11), (1, 6), (2, 6), (2, 5), (2, 7), (2, 8), (5, 6), (2, 9), (2, 10), (4, 8), (4, 6), (2, 11), (3, 4), (3, 5),
    (3, 6), (6, 9), (6, 10), (3, 7), (3, 8), (3, 9), (6, 8), (6, 7), (3, 10), (3, 11), (4, 5), (4, 7), (4, 9), (4, 10),
    (1, 2), (1, 3), (1, 4), (1, 5), (1, 7), (1, 8), (1, 9), (1, 10), (2, 3), (2, 4), (4, 11), (5, 7), (5, 8), (5, 9),
    (5, 10), (5, 11), (7, 8), (7, 9), (7, 10), (7, 11), (8, 9), (8, 10), (8, 11), (9, 10), (9, 11), (10, 11), (1, 11),
];
const XCHARS: &[u8; 55] = b"\0 ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890,.'/)(#\"+-;:?!@=\n";

fn pulse(len: usize, full: bool) -> Vec<f32> {
    (0..len)
        .map(|i| {
            if full {
                0.5 * (1.0 - (TAU * i as f32 / len as f32).cos())
            } else {
                let edge = len as f32 / 5.0;
                let x = i as f32;
                if x < edge {
                    0.5 * (1.0 - (std::f32::consts::PI * x / edge).cos())
                } else if x < 4.0 * edge {
                    1.0
                } else {
                    0.5 * (1.0 + (std::f32::consts::PI * (x - 4.0 * edge) / edge).cos())
                }
            }
        })
        .collect()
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
        let s = self.cfg.spec();
        let freqs = self.cfg.freqs();
        let pl = pulse(s.symlen, s.full_pulse);
        // symbol indices to send
        let (mut idle, mut space) = if s.x { (0usize, 1usize) } else { (0, 44) };
        let mut syms: Vec<usize> = Vec::new();
        let mut flip = |idle: &mut usize, space: &mut usize| {
            if s.x {
                std::mem::swap(idle, space);
            }
        };
        for _ in 0..8 {
            syms.push(idle);
            flip(&mut idle, &mut space);
        }
        for b in text.bytes() {
            let c = b.to_ascii_uppercase();
            if !s.x {
                match c {
                    b'?' => { syms.extend([5, 20]); continue; }
                    b'@' => { syms.extend([5, 13]); continue; }
                    b'-' => { syms.extend([5, 9]); continue; }
                    b'\n' => { syms.extend([5, 0]); continue; }
                    b'\r' => continue,
                    _ => {}
                }
            }
            let table: &[u8] = if s.x { XCHARS } else { CHARS };
            let found = (1..table.len()).find(|&i| table[i] == c && !(s.x && i == 1) && !(!s.x && i == 5));
            match found {
                Some(i) if c != b' ' => syms.push(i),
                _ => {
                    syms.push(space);
                    flip(&mut idle, &mut space);
                }
            }
        }
        syms.push(idle);

        let mut out = Vec::with_capacity(syms.len() * s.symlen);
        for &sym in &syms {
            let (a, b) = if s.x { XPAIRS[sym] } else { PAIRS[sym] };
            let (f1, f2) = (self.center + freqs[a as usize - 1], self.center + freqs[b as usize - 1]);
            let (w1, w2) = (TAU * f1 / RATE, TAU * f2 / RATE);
            for (i, &p) in pl.iter().enumerate() {
                let t = i as f32;
                out.push(amp * p * ((w1 * t).sin() + (w2 * t).sin()) / 2.0);
            }
        }
        out
    }
}

// -------------------------------------------------------------------- receive

pub struct Demodulator {
    cfg: Config,
    center: f32,
    mix_phase: f64,
    box_acc: (f64, f64),
    box_n: usize,
    hist: Vec<(f32, f32)>, // last `len` decimated samples, ring
    hpos: usize,
    len: usize,
    templates: Vec<Vec<(f32, f32)>>,
    sync_avg: Vec<f32>,
    n: usize,
    best: usize,
    count: usize,
    metric: f32,
    peak: f32,
    good: usize,
    locked: bool,
    shift: bool,
    idle: usize,
    space: usize,
    lastchar: u8,
}

impl Demodulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        let s = cfg.spec();
        let len = s.symlen / DOWN;
        let pl = pulse(s.symlen, s.full_pulse);
        let templates = cfg
            .freqs()
            .iter()
            .map(|&f| {
                (0..len)
                    .map(|k| {
                        let t = (k * DOWN) as f32;
                        let a = -TAU * f * t / RATE;
                        (pl[k * DOWN] * a.cos(), pl[k * DOWN] * a.sin())
                    })
                    .collect()
            })
            .collect();
        Self {
            cfg,
            center,
            mix_phase: 0.0,
            box_acc: (0.0, 0.0),
            box_n: 0,
            hist: vec![(0.0, 0.0); len],
            hpos: 0,
            len,
            templates,
            sync_avg: vec![0.0; len],
            n: 0,
            best: 0,
            count: 0,
            metric: 0.0,
            peak: 0.0,
            good: 0,
            locked: false,
            shift: false,
            idle: 0,
            space: if s.x { 1 } else { 44 },
            lastchar: 0,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub fn quality(&self) -> f32 {
        (self.metric / 10.0).clamp(0.0, 1.0)
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let w = std::f64::consts::TAU * self.center as f64 / RATE as f64;
        for &x in samples {
            let z = (x as f64 * self.mix_phase.cos(), -(x as f64) * self.mix_phase.sin());
            self.mix_phase += w;
            if self.mix_phase > std::f64::consts::TAU {
                self.mix_phase -= std::f64::consts::TAU;
            }
            self.box_acc.0 += z.0;
            self.box_acc.1 += z.1;
            self.box_n += 1;
            if self.box_n == DOWN {
                let d = ((self.box_acc.0 / DOWN as f64) as f32, (self.box_acc.1 / DOWN as f64) as f32);
                self.box_acc = (0.0, 0.0);
                self.box_n = 0;
                self.decimated(d, text);
            }
        }
    }

    fn decimated(&mut self, d: (f32, f32), text: &mut String) {
        self.hist[self.hpos] = d;
        self.hpos = (self.hpos + 1) % self.len;
        let p = self.n % self.len;
        self.n += 1;
        // correlate the last `len` samples against each tone's pulse
        let mut words = Vec::with_capacity(self.templates.len());
        let mut energy = 0.0f32;
        for t in &self.templates {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for k in 0..self.len {
                let h = self.hist[(self.hpos + k) % self.len]; // oldest first
                let c = t[k];
                re += h.0 * c.0 - h.1 * c.1;
                im += h.0 * c.1 + h.1 * c.0;
            }
            let m = (re * re + im * im).sqrt();
            energy += m * m;
            words.push(m);
        }
        let alpha = if self.count < 12 { 0.4 } else { 0.05 };
        self.sync_avg[p] += alpha * (energy - self.sync_avg[p]);
        if p != self.best {
            return;
        }
        // re-pick the phase once per symbol: the middle of the strong part of the pulse-matched energy
        let n = self.len;
        let mut top = 0;
        for q in 0..n {
            if self.sync_avg[q] > self.sync_avg[top] {
                top = q;
            }
        }
        let floor = 0.9 * self.sync_avg[top];
        let (mut lo, mut hi) = (0usize, 0usize);
        while lo < n / 2 && self.sync_avg[(top + n - lo - 1) % n] >= floor {
            lo += 1;
        }
        while hi < n / 2 && self.sync_avg[(top + hi + 1) % n] >= floor {
            hi += 1;
        }
        let target = (top as isize + (hi as isize - lo as isize) / 2).rem_euclid(n as isize) as usize;
        let dist = {
            let d = (target as isize - self.best as isize).rem_euclid(n as isize) as usize;
            d.min(n - d)
        };
        if self.count < 12 || dist > n / 16 {
            self.best = target;
        }
        self.count += 1;
        self.symbol(&words, text);
    }

    fn symbol(&mut self, words: &[f32], text: &mut String) {
        let nt = words.len();
        let (mut t1, mut m1) = (0usize, 0.0f32);
        for (i, &m) in words.iter().enumerate() {
            if m > m1 {
                m1 = m;
                t1 = i;
            }
        }
        let (mut t2, mut m2) = (0usize, 0.0f32);
        for (i, &m) in words.iter().enumerate() {
            if i != t1 && m > m2 {
                m2 = m;
                t2 = i;
            }
        }
        let x = self.cfg.spec().x;
        if !x && m1 > 2.0 * m2 {
            t2 = t1; // a single-tone symbol
        }
        let (mut a, mut b) = (t1, t2);
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        let mut sig = 0.0;
        let mut noise = 0.0;
        for (i, &m) in words.iter().enumerate() {
            if i == a || i == b {
                sig += m / 2.0;
            } else {
                noise += m / (nt as f32 - 2.0);
            }
        }
        // for a single-tone symbol the "other" tone is the same one: count it once more
        let ratio = sig / (noise + 1e-9);
        self.peak = (self.peak * 0.999).max(m1);
        let ratio = if m1 < 0.1 * self.peak { 0.0 } else { ratio };
        self.metric += 0.25 * (ratio - self.metric);
        if self.metric > 6.0 {
            self.good += 1;
        } else {
            self.good = 0;
        }
        let was = self.locked;
        self.locked = if self.locked { self.metric > 3.5 } else { self.good >= 3 };
        if !self.locked {
            if was {
                self.shift = false;
            }
            return;
        }
        if m1 < 0.1 * self.peak {
            return;
        }
        self.decode(a, b, text);
    }

    fn decode(&mut self, a: usize, b: usize, text: &mut String) {
        let (a, b) = (a as u8 + 1, b as u8 + 1);
        if !self.cfg.spec().x {
            if self.shift {
                self.shift = false;
                match (a, b) {
                    (1, 9) => text.push('?'),
                    (2, 8) => text.push('@'),
                    (3, 7) => text.push('='),
                    (5, 5) => text.push('\n'),
                    _ => {}
                }
                return;
            }
            if (a, b) == (4, 6) {
                self.shift = true;
                return;
            }
            if let Some(i) = PAIRS.iter().position(|&p| p == (a, b)) {
                if CHARS[i] != 0 && i != 5 {
                    text.push(CHARS[i] as char);
                }
            }
            return;
        }
        if let Some(i) = XPAIRS.iter().position(|&p| p == (a, b)) {
            if i == self.space || i == self.idle {
                if self.lastchar != 0 && self.lastchar != b' ' {
                    text.push(' ');
                    self.lastchar = b' ';
                } else {
                    self.lastchar = 0;
                }
                std::mem::swap(&mut self.idle, &mut self.space);
            } else {
                text.push(XCHARS[i] as char);
                self.lastchar = XCHARS[i];
            }
        }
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
        audio.extend(vec![0.0; 16000]);
        let mut seed = 4711;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, rx);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn pair_tables_are_unique() {
        for i in 0..PAIRS.len() {
            for j in 0..i {
                assert_ne!(PAIRS[i], PAIRS[j]);
            }
        }
        for i in 0..XPAIRS.len() {
            for j in 0..i {
                assert_ne!(XPAIRS[i], XPAIRS[j]);
            }
        }
    }

    #[test]
    fn throb_modes_clean_loopback() {
        for idx in [0usize, 1, 2] {
            let out = run(idx, 1500.0, 1500.0, 0.0, 3000, "CQ DE W1AW 73 K");
            assert!(out.contains("CQ DE W1AW 73 K"), "{}: got {out:?}", SPECS[idx].name);
        }
    }

    #[test]
    fn throbx_modes_clean_loopback() {
        for idx in [3usize, 4, 5] {
            let out = run(idx, 1500.0, 1500.0, 0.0, 3000, "CQ DE W1AW 73 K");
            assert!(out.replace("  ", " ").contains("CQ DE W1AW 73 K"), "{}: got {out:?}", SPECS[idx].name);
        }
    }

    #[test]
    fn shifted_characters() {
        let out = run(1, 1500.0, 1500.0, 0.0, 100, "TEST? OK@HOME\nEND");
        assert!(out.contains("TEST? OK@HOME\nEND"), "got {out:?}");
    }

    #[test]
    fn noise_offset_and_start_time() {
        let out = run(1, 1500.0, 1500.0, 0.3, 5001, "CQ DE K1ABC");
        assert!(out.contains("CQ DE K1ABC"), "noisy: got {out:?}");
        let out = run(1, 1500.0, 1501.0, 0.0, 777, "CQ DE K1ABC");
        assert!(out.contains("CQ DE K1ABC"), "offset: got {out:?}");
    }

    #[test]
    fn noise_alone_prints_nothing() {
        let mut seed = 3;
        let noise: Vec<f32> = (0..8000 * 60).map(|_| 0.5 * lcg(&mut seed)).collect();
        for idx in 0..SPECS.len() {
            let mut d = Demodulator::new(Config { index: idx }, 1500.0);
            let mut out = String::new();
            d.process(&noise, &mut out);
            assert!(out.len() <= 2, "{} printed {out:?}", SPECS[idx].name);
        }
    }
}
