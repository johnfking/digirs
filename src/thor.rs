//! THOR modem (Micro, 4, 8, 16, 25x4, 50x1, 50x2, 100) at 8 kHz.
//!
//! THOR is DominoEX-style incremental-frequency keying with forward error correction: each character's
//! MFSK varicode bits go through a rate-1/2 convolutional code and an interleaver, and every four coded
//! bits pick the step to the next tone. The 11025 Hz variants (5, 11, 22) are not offered.

use crate::dsp::{RATE, TAU};
use crate::fec::{Encoder as ConvEncoder, Interleaver, Viterbi, K15, K7};
use crate::ifk::{Front, NUMTONES};
use crate::mfsk_varicode::VARICODE;
use serde::{Deserialize, Serialize};

pub struct Spec {
    pub name: &'static str,
    pub symlen: usize,
    pub spaced: usize,
    pub depth: usize,
    pub flush: usize,
    pub long_code: bool,
}

pub const SPECS: [Spec; 8] = [
    Spec { name: "THOR Micro", symlen: 4000, spaced: 1, depth: 4, flush: 12, long_code: false },
    Spec { name: "THOR 4", symlen: 2048, spaced: 2, depth: 10, flush: 12, long_code: false },
    Spec { name: "THOR 8", symlen: 1024, spaced: 2, depth: 10, flush: 12, long_code: false },
    Spec { name: "THOR 16", symlen: 512, spaced: 1, depth: 10, flush: 12, long_code: false },
    Spec { name: "THOR 25x4", symlen: 320, spaced: 4, depth: 50, flush: 40, long_code: true },
    Spec { name: "THOR 50x1", symlen: 160, spaced: 1, depth: 50, flush: 40, long_code: true },
    Spec { name: "THOR 50x2", symlen: 160, spaced: 2, depth: 50, flush: 40, long_code: true },
    Spec { name: "THOR 100", symlen: 80, spaced: 1, depth: 50, flush: 40, long_code: true },
];

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub struct Config {
    pub index: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { index: 3 } // THOR 16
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
    /// Four coded bits per symbol, half of them data, about 10 bits per character.
    pub fn chars_per_second(&self) -> f32 {
        self.baud() * 2.0 / 10.0
    }
}

fn code(spec: &Spec) -> (usize, u32, u32) {
    if spec.long_code {
        K15
    } else {
        K7
    }
}

fn trace(spec: &Spec) -> usize {
    if spec.long_code {
        15 * 12
    } else {
        45
    }
}

// ------------------------------------------------------------------- transmit

pub struct Modulator {
    cfg: Config,
    center: f32,
}

struct Encoder {
    conv: ConvEncoder,
    inlv: Interleaver,
    bitshreg: u32,
    bitstate: usize,
    steps: Vec<u8>,
}

impl Encoder {
    fn bit(&mut self, bit: bool) {
        let data = self.conv.encode(bit);
        for i in 0..2 {
            self.bitshreg = (self.bitshreg << 1) | ((data >> i) & 1);
            self.bitstate += 1;
            if self.bitstate == 4 {
                let s = self.inlv.bits(self.bitshreg);
                self.steps.push(s as u8);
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
        let mut enc = Encoder {
            conv: ConvEncoder::new(code(spec)),
            inlv: Interleaver::new(4, spec.depth, true),
            bitshreg: 0,
            bitstate: 0,
            steps: Vec::new(),
        };
        // a short run of steady steps, then idle NULs for the receiver to settle on
        enc.steps.extend(std::iter::repeat(0).take(16));
        for _ in 0..12 {
            enc.character(0);
        }
        enc.character(b'\r');
        enc.character(2); // STX
        enc.character(b'\r');
        for b in text.bytes() {
            enc.character(b);
        }
        enc.character(b'\r');
        enc.character(4); // EOT
        enc.character(b'\r');
        // flush the convolutional encoder and the interleaver
        for _ in 0..spec.flush {
            enc.character(0);
        }
        while enc.bitstate != 0 {
            enc.bit(false);
        }

        let spacing = self.cfg.tone_spacing();
        let low = self.center - self.cfg.bandwidth() / 2.0;
        let mut out = Vec::with_capacity(enc.steps.len() * spec.symlen);
        let mut phase = 0.0f64;
        let mut tone = 0usize;
        for &step in &enc.steps {
            tone = (tone + 2 + step as usize) % NUMTONES;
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
    front: Front,
    prev_tone: Option<usize>,
    inlv: Interleaver,
    dec: Viterbi,
    pair: [u8; 2],
    symcounter: usize,
    datashreg: u32,
    armed: bool,
    nuls: usize,
    pending: String,
    bits_since_lock: usize,
    varidec: std::collections::HashMap<u32, u8>,
}

impl Demodulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        let s = cfg.spec();
        let varidec = VARICODE
            .iter()
            .enumerate()
            .map(|(i, v)| (u32::from_str_radix(v, 2).unwrap() | 1 << 30 | (v.len() as u32) << 20, i as u8))
            .collect();
        Self {
            cfg,
            center,
            front: Front::new(s.symlen, s.spaced),
            prev_tone: None,
            inlv: Interleaver::new(4, s.depth, false),
            dec: Viterbi::new(code(s), trace(s)),
            pair: [128; 2],
            symcounter: 0,
            datashreg: 0,
            armed: false,
            nuls: 0,
            pending: String::new(),
            bits_since_lock: 0,
            varidec,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.front.locked()
    }

    pub fn quality(&self) -> f32 {
        self.front.quality()
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let f0 = self.center as f64 - self.cfg.bandwidth() as f64 / 2.0 + 0.5 * self.cfg.tone_spacing() as f64;
        let mut ticks: Vec<(usize, bool, bool)> = Vec::new();
        self.front.process(samples, f0, |t| ticks.push((t.tone, t.locked, t.new_lock)));
        for (tone, locked, new_lock) in ticks {
            self.symbol(tone, locked, new_lock, text);
        }
    }

    fn symbol(&mut self, tone: usize, locked: bool, new_lock: bool, text: &mut String) {
        if new_lock {
            self.prev_tone = None;
            self.inlv.reset();
            self.dec.reset();
            self.pair = [128; 2];
            self.symcounter = 0;
            self.datashreg = 0;
            self.armed = false;
            self.nuls = 0;
            self.pending.clear();
            self.bits_since_lock = 0;
        }
        if !locked {
            self.prev_tone = None;
            return;
        }
        let Some(prev) = self.prev_tone.replace(tone) else { return };
        let c = (tone as i32 - prev as i32 - 2).rem_euclid(NUMTONES as i32) as u8;
        let mut syms = if c >= 16 {
            [128u8; 4] // not a valid step: leave the decoder to guess
        } else {
            [0, 1, 2, 3].map(|i| if (c >> (3 - i)) & 1 == 1 { 255 } else { 0 })
        };
        self.inlv.symbols(&mut syms);
        for s in syms {
            self.decode_symbol(s, text);
        }
    }

    fn decode_symbol(&mut self, sym: u8, text: &mut String) {
        self.pair = [self.pair[1], sym];
        self.symcounter ^= 1;
        if self.symcounter == 1 {
            return;
        }
        let (bit, _) = self.dec.decode(self.pair);
        self.bits_since_lock += 1;
        self.datashreg = (self.datashreg << 1) | bit as u32;
        if self.datashreg & 7 == 1 {
            let code = self.datashreg >> 1;
            self.datashreg = 1;
            if code != 0 {
                let len = 32 - code.leading_zeros();
                if let Some(&ch) = self.varidec.get(&(code | 1 << 30 | len << 20)) {
                    self.character(ch, text);
                }
            }
        }
        if !self.armed && self.bits_since_lock > 600 {
            self.armed = true;
            text.push_str(&self.pending);
            self.pending.clear();
        }
    }

    fn character(&mut self, ch: u8, text: &mut String) {
        if self.armed {
            push_char(text, ch);
            return;
        }
        // Until three idle NULs in a row confirm good decoding, hold text back: the very first
        // characters after the signal appears can be junk.
        if ch == 0 {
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

fn push_char(out: &mut String, ch: u8) {
    match ch {
        b'\n' => out.push('\n'),
        b'\t' | 8 | 32..=126 => out.push(ch as char),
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
        let mut seed = 31337;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, rx);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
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
    fn any_start_time() {
        for lead in [0usize, 100, 777, 2001] {
            let out = run(3, 1500.0, 1500.0, 0.0, lead, "CQ DE K1ABC");
            assert!(out.contains("CQ DE K1ABC"), "lead {lead}: got {out:?}");
        }
    }

    #[test]
    fn short_symbol_modes_any_start_time() {
        for idx in [4usize, 6] {
            for lead in [0usize, 777, 2001] {
                let out = run(idx, 1500.0, 1500.0, 0.0, lead, "CQ DE K1ABC");
                assert!(out.contains("CQ DE K1ABC"), "{} lead {lead}: got {out:?}", SPECS[idx].name);
            }
        }
    }

    #[test]
    fn fec_survives_noise() {
        let out = run(3, 1500.0, 1500.0, 1.2, 1000, "CQ DE K1ABC K");
        assert!(out.contains("CQ DE K1ABC"), "THOR 16: got {out:?}");
        let out = run(2, 1500.0, 1500.0, 2.0, 1000, "CQ DE K1ABC K");
        assert!(out.contains("CQ DE K1ABC"), "THOR 8: got {out:?}");
    }

    #[test]
    fn tuning_error_is_tolerated() {
        let out = run(3, 1500.0, 1504.0, 0.0, 500, "CQ DE K1ABC");
        assert!(out.contains("CQ DE K1ABC"), "got {out:?}");
    }

    #[test]
    fn squelch_stays_closed_on_noise() {
        let mut seed = 9;
        let noise: Vec<f32> = (0..8000 * 30).map(|_| 0.5 * lcg(&mut seed)).collect();
        for idx in [0usize, 1, 3, 7] {
            let mut d = Demodulator::new(Config { index: idx }, 1500.0);
            let mut out = String::new();
            d.process(&noise, &mut out);
            assert!(out.len() <= 4, "{} printed {out:?}", SPECS[idx].name);
        }
    }
}

#[cfg(test)]
mod wavcheck {
    use super::*;

    /// `DIGIRS_WAV=path DIGIRS_CENTER=1150 cargo test wavcheck -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wav_file() {
        let Ok(path) = std::env::var("DIGIRS_WAV") else { return };
        let b = std::fs::read(path).unwrap();
        let x: Vec<f32> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        let c0: f32 = std::env::var("DIGIRS_CENTER").ok().and_then(|v| v.parse().ok()).unwrap_or(1500.0);
        for index in 0..SPECS.len() {
            for dc in (-10..=10).map(|i| i as f32 * 2.0) {
                let mut d = Demodulator::new(Config { index }, c0 + dc);
                let mut out = String::new();
                d.process(&x, &mut out);
                if out.chars().filter(|c| c.is_ascii_alphabetic() || *c == ' ').count() > 10 {
                    eprintln!("{} @{}: {}", SPECS[index].name, c0 + dc, out.replace('\n', "|"));
                }
            }
        }
    }
}
