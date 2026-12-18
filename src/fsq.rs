//! FSQ ("Fast Simple QSO"): the 33-tone incremental frequency keying mode from Fldigi (GPL), at
//! 1.5, 2, 3, 4.5 and 6 baud. Plain text chat only: no directed commands, relaying, or pictures.
//!
//! The character code is the same as IFKP's with a few changes (space is a single nibble, and a pair of
//! nibbles 28, 30 is an idle character). Messages are framed like Fldigi's: `" \n"`, the sender's callsign and
//! a colon, the text, then `"\n "`. The tones are always 8.79 Hz apart; only the symbol length changes.

use crate::dsp::{RATE, TAU};
use crate::ifk::Front;
use serde::{Deserialize, Serialize};

const NTONES: usize = 33;
/// tone spacing in Hz (3 bins of the 12 kHz / 4096 original)
const SPACING: f32 = 3.0 * 12000.0 / 4096.0;

/// (name, baud, symbol length in samples at 8 kHz)
pub const SPEEDS: [(&str, f32, f32); 5] = [
    ("FSQ-1.5", 1.5, 8192.0 * 2.0 / 3.0),
    ("FSQ-2", 2.0, 6144.0 * 2.0 / 3.0),
    ("FSQ-3", 3.0, 4096.0 * 2.0 / 3.0),
    ("FSQ-4.5", 4.5, 3072.0 * 2.0 / 3.0),
    ("FSQ-6", 6.0, 2048.0 * 2.0 / 3.0),
];

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub index: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { index: 2 }
    }
}

impl Config {
    fn speed(&self) -> (&'static str, f32, f32) {
        SPEEDS[self.index.min(SPEEDS.len() - 1)]
    }
    pub fn name(&self) -> &'static str {
        self.speed().0
    }
    pub fn baud(&self) -> f32 {
        RATE / self.speed().2
    }
    pub fn bandwidth(&self) -> f32 {
        NTONES as f32 * SPACING
    }
}

const VARICODE: &[(u8, u8, u8)] = &[
    (8, 27, 31),
    (10, 28, 0),
    (32, 0, 0),
    (33, 11, 30),
    (34, 12, 30),
    (35, 13, 30),
    (36, 14, 30),
    (37, 15, 30),
    (38, 16, 30),
    (39, 17, 30),
    (40, 18, 30),
    (41, 19, 30),
    (42, 20, 30),
    (43, 21, 30),
    (44, 27, 29),
    (45, 22, 30),
    (46, 27, 0),
    (47, 23, 30),
    (48, 10, 30),
    (49, 1, 30),
    (50, 2, 30),
    (51, 3, 30),
    (52, 4, 30),
    (53, 5, 30),
    (54, 6, 30),
    (55, 7, 30),
    (56, 8, 30),
    (57, 9, 30),
    (58, 24, 30),
    (59, 25, 30),
    (60, 26, 30),
    (61, 0, 31),
    (62, 27, 30),
    (63, 28, 29),
    (64, 0, 29),
    (65, 1, 29),
    (66, 2, 29),
    (67, 3, 29),
    (68, 4, 29),
    (69, 5, 29),
    (70, 6, 29),
    (71, 7, 29),
    (72, 8, 29),
    (73, 9, 29),
    (74, 10, 29),
    (75, 11, 29),
    (76, 12, 29),
    (77, 13, 29),
    (78, 14, 29),
    (79, 15, 29),
    (80, 16, 29),
    (81, 17, 29),
    (82, 18, 29),
    (83, 19, 29),
    (84, 20, 29),
    (85, 21, 29),
    (86, 22, 29),
    (87, 23, 29),
    (88, 24, 29),
    (89, 25, 29),
    (90, 26, 29),
    (91, 1, 31),
    (92, 2, 31),
    (93, 3, 31),
    (94, 4, 31),
    (95, 5, 31),
    (96, 9, 31),
    (97, 1, 0),
    (98, 2, 0),
    (99, 3, 0),
    (100, 4, 0),
    (101, 5, 0),
    (102, 6, 0),
    (103, 7, 0),
    (104, 8, 0),
    (105, 9, 0),
    (106, 10, 0),
    (107, 11, 0),
    (108, 12, 0),
    (109, 13, 0),
    (110, 14, 0),
    (111, 15, 0),
    (112, 16, 0),
    (113, 17, 0),
    (114, 18, 0),
    (115, 19, 0),
    (116, 20, 0),
    (117, 21, 0),
    (118, 22, 0),
    (119, 23, 0),
    (120, 24, 0),
    (121, 25, 0),
    (122, 26, 0),
    (123, 6, 31),
    (124, 7, 31),
    (125, 8, 31),
    (126, 0, 30),
    (127, 28, 31),
    (163, 14, 31),
    (176, 12, 31),
    (177, 10, 31),
    (215, 13, 31),
    (247, 11, 31),
];

fn encode(ch: u8) -> Option<(u8, u8)> {
    VARICODE.iter().find(|e| e.0 == ch).map(|e| (e.1, e.2))
}

fn first_tone(center: f32) -> f32 {
    center - 16.0 * SPACING
}

pub struct Modulator {
    cfg: Config,
    center: f32,
    call: String,
}

impl Modulator {
    pub fn new(cfg: Config, center: f32, call: &str) -> Self {
        Self { cfg, center, call: call.trim().to_uppercase() }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut syms: Vec<u8> = Vec::new();
        for _ in 0..6 {
            syms.extend([28, 30]); // idle characters while the other end finds the signal
        }
        let mut send = |s: &str, syms: &mut Vec<u8>| {
            for b in s.bytes() {
                if b == b'\r' {
                    continue;
                }
                if let Some((a, b2)) = encode(b) {
                    syms.push(a);
                    if b2 > 28 {
                        syms.push(b2);
                    }
                }
            }
        };
        let call = if self.call.is_empty() { "NOCALL".to_string() } else { self.call.clone() };
        send(&format!("  \n{call}:"), &mut syms);
        send(text, &mut syms);
        send("\n ", &mut syms);
        syms.extend([28, 30, 28, 30]);

        let symlen = self.cfg.speed().2;
        let f0 = first_tone(self.center);
        let mut out = Vec::new();
        let mut tone = 0usize;
        let mut phase = 0.0f32;
        let mut t = 0.0f32;
        for (k, s) in syms.iter().enumerate() {
            tone = (tone + *s as usize + 1) % NTONES;
            let w = TAU * (f0 + tone as f32 * SPACING) / RATE;
            let end = (k + 1) as f32 * symlen;
            while t < end {
                out.push(amp * phase.sin());
                phase += w;
                if phase > TAU {
                    phase -= TAU;
                }
                t += 1.0;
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

pub struct Demodulator {
    cfg: Config,
    center: f32,
    front: Front,
    decode: Vec<i16>,
    prev_tone: Option<usize>,
    prev_nibble: usize,
}

impl Demodulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        let mut decode = vec![-1i16; 1024];
        for &(ch, a, b) in VARICODE {
            let idx = if b > 28 { a as usize * 32 + b as usize } else { a as usize };
            if decode[idx] < 0 {
                decode[idx] = ch as i16; // one code is listed twice: the first wins
            }
        }
        decode[28 * 32 + 30] = 0; // idle
        let symlen = cfg.speed().2.round() as usize;
        let bin = RATE / symlen as f32;
        Self { cfg, center, front: Front::with_tones(symlen, (SPACING / bin) as f64, NTONES), decode, prev_tone: None, prev_nibble: 0 }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.front.locked()
    }

    pub fn config(&self) -> Config {
        self.cfg
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let f0 = first_tone(self.center) as f64;
        let mut ticks = Vec::new();
        self.front.process(samples, f0, |t| ticks.push((t.tone, t.locked, t.new_lock)));
        for (tone, locked, new_lock) in ticks {
            if new_lock {
                self.prev_tone = None;
                self.prev_nibble = 0;
            }
            if !locked {
                self.prev_tone = None;
                continue;
            }
            let Some(prev) = self.prev_tone.replace(tone) else { continue };
            let nibble = (tone + NTONES - prev - 1) % NTONES;
            if nibble > 31 {
                continue;
            }
            let (p, c) = (self.prev_nibble, nibble);
            let mut ch = -1i16;
            if p < 29 && c < 29 {
                ch = self.decode[p];
            } else if p < 29 && c > 28 {
                ch = self.decode[p * 32 + c];
            }
            if ch > 0 {
                text.push(ch as u8 as char);
            }
            self.prev_nibble = c;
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

    fn run(index: usize, msg: &str, lead: usize, noise: f32) -> String {
        let cfg = Config { index };
        let mut audio = vec![0.0f32; lead];
        audio.extend(Modulator::new(cfg, 1500.0, "k1abc").transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 8000]);
        let mut seed = 77 + index as u32;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, 1500.0);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn varicode_has_space_and_lf() {
        assert_eq!(encode(b' '), Some((0, 0)));
        assert_eq!(encode(b'\n'), Some((28, 0)));
        let d = Demodulator::new(Config::default(), 1500.0);
        assert_eq!(d.decode[0], 32);
        assert_eq!(d.decode[28], 10);
        assert_eq!(d.decode[28 * 32 + 30], 0);
    }

    #[test]
    fn clean_loopback_all_speeds() {
        for i in 0..SPEEDS.len() {
            let out = run(i, "hello world, de k1abc 73!", 321, 0.0);
            assert!(out.contains("\nK1ABC:hello world, de k1abc 73!\n "), "{}: got {out:?}", SPEEDS[i].0);
        }
    }

    #[test]
    fn noise_and_start_time() {
        for i in [0usize, 2, 4] {
            for lead in [0usize, 1001] {
                let out = run(i, "cq cq cq", lead, 0.4);
                assert!(out.contains("K1ABC:cq cq cq\n "), "{} lead {lead}: got {out:?}", SPEEDS[i].0);
            }
        }
    }

    #[test]
    fn noise_alone_prints_nothing() {
        let mut seed = 5;
        let noise: Vec<f32> = (0..8000 * 40).map(|_| 0.5 * lcg(&mut seed)).collect();
        let mut d = Demodulator::new(Config::default(), 1500.0);
        let mut out = String::new();
        d.process(&noise, &mut out);
        assert!(out.len() <= 3, "printed {out:?}");
    }
}
