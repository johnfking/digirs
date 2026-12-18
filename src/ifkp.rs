//! IFKP: incremental frequency keying with 33 tones, 3.9 baud, from the Fldigi mode of the same name
//! (Fldigi, GPL). Text only: the picture part of IFKP is not implemented.
//!
//! Each character is one or two "nibbles" (0..31). A nibble is sent as the jump from the previous tone
//! (modulo 33), plus one, so the receiver only needs tone differences. The code is the same for every
//! station: lowercase letters are single nibbles, everything else takes two.

use crate::dsp::{RATE, TAU};
use crate::ifk::Front;

const NTONES: usize = 33;
const SPACED: usize = 3; // FFT bins between tones
const SYMLEN: usize = 2048; // 0.256 s at 8 kHz, the same 3.906 Hz bins as the 16 kHz original

const VARICODE: &[(u8, u8, u8)] = &[
    (8, 27, 31),
    (10, 28, 30),
    (32, 28, 0),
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
    (248, 12, 31),
];

fn encode(ch: u8) -> Option<(u8, u8)> {
    VARICODE.iter().find(|e| e.0 == ch).map(|e| (e.1, e.2))
}

fn bin_hz() -> f32 {
    RATE / SYMLEN as f32
}

pub fn bandwidth() -> f32 {
    (NTONES * SPACED) as f32 * bin_hz()
}

pub fn baud() -> f32 {
    RATE / SYMLEN as f32
}

/// Audio frequency of tone 0 for a modem centered on `center`.
fn first_tone(center: f32) -> f32 {
    center - 16.0 * SPACED as f32 * bin_hz()
}

pub struct Modulator {
    center: f32,
}

impl Modulator {
    pub fn new(center: f32) -> Self {
        Self { center }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut syms: Vec<u8> = vec![0; 10]; // idle lead-in so receivers can find the signal and symbol timing
        for b in text.bytes() {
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
        syms.extend([0, 0, 0]); // idle symbols let the receiver finish the last character
        let f0 = first_tone(self.center);
        let mut out = Vec::with_capacity(syms.len() * SYMLEN);
        let mut tone = 0usize;
        let mut phase = 0.0f32;
        for s in syms {
            tone = (tone + s as usize + 1) % NTONES;
            let w = TAU * (f0 + (tone * SPACED) as f32 * bin_hz()) / RATE;
            for _ in 0..SYMLEN {
                out.push(amp * phase.sin());
                phase += w;
                if phase > TAU {
                    phase -= TAU;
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

pub struct Demodulator {
    center: f32,
    front: Front,
    decode: Vec<u8>,
    prev_tone: Option<usize>,
    prev_nibble: usize,
}

impl Demodulator {
    pub fn new(center: f32) -> Self {
        let mut decode = vec![0u8; 1024];
        for &(ch, a, b) in VARICODE {
            let idx = if b > 28 { a as usize * 32 + b as usize } else { a as usize };
            if decode[idx] == 0 {
                decode[idx] = ch; // the table lists one code twice: the first wins
            }
        }
        Self { center, front: Front::with_tones(SYMLEN, SPACED as f64, NTONES), decode, prev_tone: None, prev_nibble: 0 }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    pub fn locked(&self) -> bool {
        self.front.locked()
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
            let mut ch = 0u8;
            if p < 29 && c < 29 {
                ch = self.decode[p];
            } else if p < 29 && c > 28 {
                ch = self.decode[p * 32 + c];
            }
            if ch != 0 {
                text.push(ch as char);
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

    fn run(msg: &str, rx_center: f32, lead: usize, noise: f32) -> String {
        let mut audio = vec![0.0f32; lead];
        audio.extend(Modulator::new(1500.0).transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 4000]);
        let mut seed = 31;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(rx_center);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn varicode_roundtrips() {
        let d = Demodulator::new(1500.0);
        for &(ch, a, b) in VARICODE {
            let idx = if b > 28 { a as usize * 32 + b as usize } else { a as usize };
            assert!(d.decode[idx] == ch || (ch == 248 && d.decode[idx] == 176));
        }
    }

    #[test]
    fn clean_loopback() {
        let msg = "cq cq de K1ABC Hello World! 73 {ok} <test>\nnext line: 100% (yes)";
        let out = run(msg, 1500.0, 0, 0.0);
        assert!(out.contains(msg), "got {out:?}");
    }

    #[test]
    fn any_start_time_and_noise() {
        for lead in [0usize, 700, 3001] {
            let out = run("the quick brown fox de K1ABC", 1500.0, lead, 0.5);
            assert!(out.contains("the quick brown fox de K1ABC"), "lead {lead}: got {out:?}");
        }
    }

    #[test]
    fn noise_alone_prints_nothing() {
        let mut seed = 5;
        let noise: Vec<f32> = (0..8000 * 40).map(|_| 0.5 * lcg(&mut seed)).collect();
        let mut d = Demodulator::new(1500.0);
        let mut out = String::new();
        d.process(&noise, &mut out);
        assert!(out.len() <= 3, "printed {out:?}");
    }
}
