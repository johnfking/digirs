//! NAVTEX / SITOR-B (AMTOR-FEC) at 100 baud, 170 Hz shift FSK, using the CCIR-476 7-bit code.
//!
//! Every character is sent twice: once ("DX") and again four character times later ("RX"), so the
//! receiver can repair a corrupted character from its copy. Codes always have exactly four mark bits, which
//! is how bad characters are noticed and how the receiver finds character boundaries.

use crate::dsp::{RATE, TAU};

const BAUD: f32 = 100.0;
const SHIFT: f32 = 170.0;

const CODE_LTRS: u8 = 0x5a;
const CODE_FIGS: u8 = 0x36;
const CODE_ALPHA: u8 = 0x0f;
const CODE_REP: u8 = 0x66;
const CODE_CHAR32: u8 = 0x6a;

const LTRS: [u8; 128] = [
    95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95,
    95, 95, 95, 95, 95, 95, 95, 74, 95, 95, 95, 70, 95, 67, 75, 95,
    95, 95, 95, 95, 95, 95, 95, 87, 95, 95, 95, 89, 95, 80, 81, 95,
    95, 95, 95, 95, 95, 71, 95, 95, 95, 77, 88, 95, 86, 95, 95, 95,
    95, 95, 95, 95, 95, 95, 95, 65, 95, 95, 95, 83, 95, 73, 85, 95,
    95, 95, 95, 68, 95, 82, 69, 95, 95, 78, 95, 95, 32, 95, 95, 95,
    95, 95, 95, 90, 95, 76, 95, 95, 95, 72, 95, 95, 10, 95, 95, 95,
    95, 79, 66, 95, 84, 95, 95, 95, 13, 95, 95, 95, 95, 95, 95, 95,
];
const FIGS: [u8; 128] = [
    95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95,
    95, 95, 95, 95, 95, 95, 95, 39, 95, 95, 95, 33, 95, 58, 40, 95,
    95, 95, 95, 95, 95, 95, 95, 50, 95, 95, 95, 54, 95, 48, 49, 95,
    95, 95, 95, 95, 95, 38, 95, 95, 95, 46, 47, 95, 59, 95, 95, 95,
    95, 95, 95, 95, 95, 95, 95, 45, 95, 95, 95, 7, 95, 56, 55, 95,
    95, 95, 95, 36, 95, 52, 51, 95, 95, 44, 95, 95, 32, 95, 95, 95,
    95, 95, 95, 34, 95, 41, 95, 95, 95, 35, 95, 95, 10, 95, 95, 95,
    95, 57, 63, 95, 53, 95, 95, 95, 13, 95, 95, 95, 95, 95, 95, 95,
];

fn valid(code: u8) -> bool {
    code.count_ones() == 4
}

fn char_to_codes(c: u8, shift: &mut bool, out: &mut Vec<u8>) {
    let c = c.to_ascii_uppercase();
    let find = |table: &[u8; 128]| (0..128u8).find(|&i| valid(i) && table[i as usize] == c);
    let (l, f) = (find(&LTRS), find(&FIGS));
    match (*shift, l, f) {
        (true, _, Some(code)) => out.push(code),
        (false, Some(code), _) => out.push(code),
        (_, _, Some(code)) => {
            *shift = true;
            out.extend([CODE_FIGS, code]);
        }
        (_, Some(code), _) => {
            *shift = false;
            out.extend([CODE_LTRS, code]);
        }
        _ => {}
    }
}

pub fn tones(center: f32) -> (f32, f32) {
    (center + SHIFT / 2.0, center - SHIFT / 2.0)
}

// ------------------------------------------------------------------- transmit

pub struct Modulator {
    center: f32,
}

impl Modulator {
    pub fn new(center: f32) -> Self {
        Self { center }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut shift = false;
        let mut codes = Vec::new();
        for b in text.bytes() {
            if b == b'\r' {
                continue;
            }
            char_to_codes(b, &mut shift, &mut codes);
        }
        // time diversity: each DX code is followed by an RX code that repeats the DX code two pairs earlier
        let offset = 2;
        let mut seq: Vec<u8> = Vec::new();
        for _ in 0..40 {
            seq.extend([CODE_REP, CODE_ALPHA]); // phasing
        }
        for (i, &c) in codes.iter().enumerate() {
            seq.push(c);
            seq.push(if i >= offset { codes[i - offset] } else { CODE_ALPHA });
        }
        for i in 0..offset {
            seq.push(CODE_CHAR32);
            seq.push(codes[codes.len().saturating_sub(offset) + i.min(codes.len().saturating_sub(1))]);
        }
        for _ in 0..4 {
            seq.extend([CODE_REP, CODE_ALPHA]);
        }

        let (mark, space) = tones(self.center);
        let sps = RATE / BAUD;
        let mut out = Vec::new();
        let mut phase = 0.0f32;
        let mut t = 0.0f32;
        let mut k = 0usize;
        for &code in &seq {
            for bit in 0..7 {
                k += 1;
                let w = TAU * if (code >> bit) & 1 == 1 { mark } else { space } / RATE;
                let end = k as f32 * sps;
                while t < end {
                    out.push(amp * phase.sin());
                    phase += w;
                    if phase > TAU {
                        phase -= TAU;
                    }
                    t += 1.0;
                }
            }
        }
        let fade = ((0.005 * RATE) as usize).min(out.len() / 2);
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
    center: f32,
    phase_m: f32,
    phase_s: f32,
    win: usize,
    ring_m: Vec<(f32, f32)>,
    ring_s: Vec<(f32, f32)>,
    acc_m: (f32, f32),
    acc_s: (f32, f32),
    pos: usize,
    prev_d: f32,
    clock: f32,
    sampled: bool,
    level: f32,
    bits: Vec<bool>,
    /// per bit alignment (0..7): how many of the recent codes are valid
    align_score: [f32; 7],
    nbits: usize,
    locked: bool,
    codes: Vec<u8>, // aligned codes, newest last
    rx_parity: [f32; 2],
    /// phasing hint: how often REP and ALPHA were seen at each code parity
    rep_at: [u32; 2],
    alpha_at: [u32; 2],
    shift: bool,
    emitted: usize, // index into `codes` of the next DX code to decide
}

impl Demodulator {
    pub fn new(center: f32) -> Self {
        let win = (RATE / BAUD).round() as usize;
        Self {
            center,
            phase_m: 0.0,
            phase_s: 0.0,
            win,
            ring_m: vec![(0.0, 0.0); win],
            ring_s: vec![(0.0, 0.0); win],
            acc_m: (0.0, 0.0),
            acc_s: (0.0, 0.0),
            pos: 0,
            prev_d: 0.0,
            clock: 0.0,
            sampled: false,
            level: 0.0,
            bits: Vec::new(),
            align_score: [0.0; 7],
            nbits: 0,
            locked: false,
            codes: Vec::new(),
            rx_parity: [0.0; 2],
            rep_at: [0; 2],
            alpha_at: [0; 2],
            shift: false,
            emitted: 0,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let (mark, space) = tones(self.center);
        let (wm, ws) = (TAU * mark / RATE, TAU * space / RATE);
        let sps = RATE / BAUD;
        for &x in samples {
            let zm = (x * self.phase_m.cos(), -x * self.phase_m.sin());
            let zs = (x * self.phase_s.cos(), -x * self.phase_s.sin());
            self.phase_m += wm;
            self.phase_s += ws;
            if self.phase_m > TAU {
                self.phase_m -= TAU;
            }
            if self.phase_s > TAU {
                self.phase_s -= TAU;
            }
            let (om, os) = (self.ring_m[self.pos], self.ring_s[self.pos]);
            self.ring_m[self.pos] = zm;
            self.ring_s[self.pos] = zs;
            self.pos = (self.pos + 1) % self.win;
            self.acc_m = (self.acc_m.0 + zm.0 - om.0, self.acc_m.1 + zm.1 - om.1);
            self.acc_s = (self.acc_s.0 + zs.0 - os.0, self.acc_s.1 + zs.1 - os.1);
            let m = (self.acc_m.0 * self.acc_m.0 + self.acc_m.1 * self.acc_m.1).sqrt();
            let s = (self.acc_s.0 * self.acc_s.0 + self.acc_s.1 * self.acc_s.1).sqrt();
            let total = m + s;
            self.level += 0.001 * (total - self.level);
            let d = if total > 1e-6 { (m - s) / total.max(self.level * 0.5 + 1e-6) } else { 0.0 };

            self.clock += 1.0;
            if (d > 0.0) != (self.prev_d > 0.0) {
                let e = if self.clock < sps / 2.0 { self.clock } else { self.clock - sps };
                self.clock -= 0.3 * e;
                if self.clock < 0.0 {
                    self.clock += sps;
                }
            }
            self.prev_d = d;
            if !self.sampled && self.clock >= sps / 2.0 {
                self.sampled = true;
                self.bit(d > 0.0, text);
            }
            if self.clock >= sps {
                self.clock -= sps;
                self.sampled = false;
            }
        }
    }

    fn bit(&mut self, bit: bool, text: &mut String) {
        self.bits.push(bit);
        self.nbits += 1;
        if self.bits.len() > 7 {
            self.bits.remove(0);
        }
        // judge each of the 7 possible character alignments by whether the code that just ended is valid
        if self.bits.len() == 7 {
            let code = self.bits.iter().enumerate().fold(0u8, |a, (i, &b)| a | ((b as u8) << i));
            let a = self.nbits % 7;
            let v = if valid(code) { 1.0 } else { 0.0 };
            self.align_score[a] += 0.1 * (v - self.align_score[a]);
            let best = (0..7).max_by(|&x, &y| self.align_score[x].partial_cmp(&self.align_score[y]).unwrap()).unwrap();
            let was = self.locked;
            self.locked = if was { self.align_score[best] > 0.6 } else { self.align_score[best] > 0.9 };
            if self.locked && !was {
                self.codes.clear();
                self.emitted = 0;
                self.rx_parity = [0.0; 2];
                self.rep_at = [0; 2];
                self.alpha_at = [0; 2];
                self.shift = false;
            }
            if self.locked && a == best {
                self.code(code, text);
            }
            if !self.locked {
                self.codes.clear();
            }
        }
    }

    fn code(&mut self, code: u8, text: &mut String) {
        self.codes.push(code);
        let k = self.codes.len() - 1;
        if k >= 4 {
            let same = (self.codes[k] == self.codes[k - 4]) as u8 as f32;
            self.rx_parity[k % 2] += 0.05 * (same - self.rx_parity[k % 2]);
        }
        if self.codes[k] == CODE_REP {
            self.rep_at[k % 2] += 1;
        } else if self.codes[k] == CODE_ALPHA {
            self.alpha_at[k % 2] += 1;
        }
        // Which parity carries the DX codes? The repeat of a DX code arrives four codes later, so once there
        // is text the RX parity is the one that matches its predecessor most; before that, the phasing
        // signal (REP in the DX slot, ALPHA in the RX slot) tells.
        let dx = if (self.rx_parity[0] - self.rx_parity[1]).abs() >= 0.3 {
            if self.rx_parity[1] >= self.rx_parity[0] { 0 } else { 1 }
        } else {
            let score = |p: usize| self.rep_at[p] as i32 + self.alpha_at[1 - p] as i32 - self.alpha_at[p] as i32 - self.rep_at[1 - p] as i32;
            if score(0) == score(1) {
                return;
            }
            if score(0) > score(1) { 0 } else { 1 }
        };
        while self.emitted + 4 < self.codes.len() + 0 {
            let i = self.emitted;
            self.emitted += 1;
            if i % 2 != dx {
                continue;
            }
            let c = if valid(self.codes[i]) {
                Some(self.codes[i])
            } else if i + 5 < self.codes.len() + 1 && i + 4 < self.codes.len() && valid(self.codes[i + 4]) {
                Some(self.codes[i + 4])
            } else {
                None
            };
            self.emit(c, text);
        }
        if self.codes.len() > 4096 {
            let cut = self.codes.len() - 64;
            self.codes.drain(..cut);
            self.emitted = self.emitted.saturating_sub(cut);
        }
    }

    fn emit(&mut self, c: Option<u8>, text: &mut String) {
        match c {
            Some(CODE_LTRS) => self.shift = false,
            Some(CODE_FIGS) => self.shift = true,
            Some(CODE_ALPHA) | Some(CODE_REP) | Some(CODE_CHAR32) => {}
            Some(c) => {
                let ch = if self.shift { FIGS[c as usize] } else { LTRS[c as usize] };
                if ch != b'_' && ch != b'\r' && ch != 7 {
                    text.push(ch as char);
                }
            }
            None => text.push('_'),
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

    fn run(msg: &str, lead: usize, noise: f32, mutilate: Option<(usize, usize)>) -> String {
        let mut audio = vec![0.0f32; lead];
        audio.extend(Modulator::new(1500.0).transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 4000]);
        if let Some((at, len)) = mutilate {
            for a in &mut audio[at..at + len] {
                *a = 0.0;
            }
        }
        let mut seed = 99;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(1500.0);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn code_tables_have_four_marks() {
        let mut n = 0;
        for c in 0..128u8 {
            if LTRS[c as usize] != b'_' {
                assert!(valid(c), "{c:#x}");
                n += 1;
            }
        }
        assert!(n >= 28);
        assert!(valid(CODE_LTRS) && valid(CODE_FIGS) && valid(CODE_ALPHA) && valid(CODE_REP) && valid(CODE_CHAR32));
    }

    #[test]
    fn clean_loopback() {
        let out = run("ZCZC ZI01\nGALE WARNING 12 KNOTS, POSITION 51.2N 3.5E\nNNNN", 1234, 0.0, None);
        assert!(out.contains("ZCZC ZI01\nGALE WARNING 12 KNOTS, POSITION 51.2N 3.5E\nNNNN"), "got {out:?}");
    }

    #[test]
    fn noise_and_any_start() {
        for lead in [0usize, 333, 2001] {
            let out = run("CQ CQ DE K1ABC", lead, 0.5, None);
            assert!(out.contains("CQ CQ DE K1ABC"), "lead {lead}: got {out:?}");
        }
    }

    #[test]
    fn repeat_repairs_a_damaged_character() {
        // blank out roughly one character's worth of audio in the middle of the text
        let clean = run("THE QUICK BROWN FOX", 500, 0.0, None);
        assert!(clean.contains("THE QUICK BROWN FOX"));
        let out = run("THE QUICK BROWN FOX", 500, 0.0, Some((51_000, 90)));
        assert!(out.contains("THE QUICK BROWN FOX"), "damage not repaired: {out:?}");
    }

    #[test]
    fn noise_alone_prints_nothing() {
        let mut seed = 5;
        let noise: Vec<f32> = (0..8000 * 30).map(|_| 0.5 * lcg(&mut seed)).collect();
        let mut d = Demodulator::new(1500.0);
        let mut out = String::new();
        d.process(&noise, &mut out);
        assert!(out.len() <= 3, "printed {out:?}");
    }
}
