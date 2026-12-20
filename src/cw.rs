//! CW (Morse) modem at 8 kHz: a keyed tone transmitter and an adaptive-speed receiver.
//!
//! Receive: the audio is mixed down from the tuned tone and low-passed to an envelope. An adaptive
//! threshold turns the envelope into key-down/key-up, the dit and dah lengths are tracked as the sender's
//! speed drifts, and the gaps separate elements, characters and words.

use crate::dsp::{C32, RATE, TAU};

pub const MIN_WPM: u32 = 5;
pub const MAX_WPM: u32 = 60;

/// Morse for a character as dots and dashes, or None if it has no code.
fn morse(c: char) -> Option<&'static str> {
    Some(match c.to_ascii_uppercase() {
        'A' => ".-",
        'B' => "-...",
        'C' => "-.-.",
        'D' => "-..",
        'E' => ".",
        'F' => "..-.",
        'G' => "--.",
        'H' => "....",
        'I' => "..",
        'J' => ".---",
        'K' => "-.-",
        'L' => ".-..",
        'M' => "--",
        'N' => "-.",
        'O' => "---",
        'P' => ".--.",
        'Q' => "--.-",
        'R' => ".-.",
        'S' => "...",
        'T' => "-",
        'U' => "..-",
        'V' => "...-",
        'W' => ".--",
        'X' => "-..-",
        'Y' => "-.--",
        'Z' => "--..",
        '0' => "-----",
        '1' => ".----",
        '2' => "..---",
        '3' => "...--",
        '4' => "....-",
        '5' => ".....",
        '6' => "-....",
        '7' => "--...",
        '8' => "---..",
        '9' => "----.",
        '.' => ".-.-.-",
        ',' => "--..--",
        '?' => "..--..",
        '\'' => ".----.",
        '!' => "-.-.--",
        '/' => "-..-.",
        '(' => "-.--.",
        ')' => "-.--.-",
        '&' => ".-...",
        ':' => "---...",
        ';' => "-.-.-.",
        '=' => "-...-",   // BT
        '+' => ".-.-.",   // AR
        '-' => "-....-",
        '_' => "..--.-",
        '"' => ".-..-.",
        '$' => "...-..-",
        '@' => ".--.-.",
        _ => return None,
    })
}

fn from_morse(code: &str) -> Option<char> {
    const CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.,?'!/()&:;=+-_\"$@";
    CHARS.chars().find(|&c| morse(c) == Some(code))
}

/// Samples in one dit (the PARIS standard: 50 dit-lengths per word).
fn dit_samples(wpm: u32) -> f32 {
    1.2 / wpm.clamp(MIN_WPM, MAX_WPM) as f32 * RATE
}

// ------------------------------------------------------------------- transmit

pub struct Modulator {
    freq: f32,
    wpm: u32,
    phase: f32,
}

impl Modulator {
    pub fn new(wpm: u32, freq: f32) -> Self {
        Self { freq, wpm, phase: 0.0 }
    }

    fn tone(&mut self, on: bool, n: usize, amp: f32, out: &mut Vec<f32>) {
        let w = TAU * self.freq / RATE;
        let ramp = (0.005 * RATE) as usize; // 5 ms raised-cosine edges: no key clicks
        for i in 0..n {
            let mut g = if on { 1.0 } else { 0.0 };
            if on {
                let edge = i.min(n - 1 - i);
                if edge < ramp {
                    g = 0.5 * (1.0 - (std::f32::consts::PI * edge as f32 / ramp as f32).cos());
                }
            }
            out.push(amp * g * self.phase.sin());
            self.phase += w;
            if self.phase > TAU {
                self.phase -= TAU;
            }
        }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let dit = dit_samples(self.wpm) as usize;
        let mut out = Vec::new();
        self.tone(false, dit * 2, amp, &mut out);
        let mut first_word = true;
        for word in text.split_whitespace() {
            if !first_word {
                self.tone(false, dit * 7, amp, &mut out);
            }
            first_word = false;
            let mut first_char = true;
            for c in word.chars() {
                let Some(code) = morse(c) else { continue };
                if !first_char {
                    self.tone(false, dit * 3, amp, &mut out);
                }
                first_char = false;
                for (i, e) in code.chars().enumerate() {
                    if i > 0 {
                        self.tone(false, dit, amp, &mut out);
                    }
                    self.tone(true, if e == '-' { dit * 3 } else { dit }, amp, &mut out);
                }
            }
        }
        self.tone(false, dit * 3, amp, &mut out);
        out
    }
}

// -------------------------------------------------------------------- receive

/// Samples the squelch stays open after the envelope last showed a keyed signal.
const HANG: u32 = 3 * RATE as u32;
/// How much recent text is held back while the squelch is closed (1.5 s).
const LOOKBACK: u64 = 12000;
pub const DEFAULT_SQUELCH_DB: f32 = 18.0;

pub struct Demodulator {
    freq: f32,
    phase: f32,
    /// recent envelope samples (one per 5 ms), for the squelch
    env_hist: std::collections::VecDeque<f32>,
    env_n: u32,
    /// spread of the envelope: its 90th over its 10th percentile. Noise alone stays near 4.7 (13 dB); a keyed tone is far above
    pub contrast: f32,
    /// squelch: the contrast, in dB, the envelope must show before anything is decoded
    pub squelch_db: f32,
    hold: u32,
    clock: u64,
    staged: std::collections::VecDeque<(u64, char)>,
    lp1: C32,
    lp2: C32,
    peak: f32,
    floor: f32,
    down: bool,
    run: u32, // samples in the current key-down or key-up state
    dit: f32,
    /// lengths of the key-down elements of the character being received
    pending: Vec<f32>,
    /// recent key-down lengths, used to find the dit/dah split (the sender's speed)
    history: std::collections::VecDeque<f32>,
    /// recent key-up lengths shorter than a word gap (element gaps and character gaps)
    gaps: std::collections::VecDeque<f32>,
    word_done: bool,
    any: bool,
    pub wpm_est: f32,
}

impl Demodulator {
    pub fn new(wpm: u32, freq: f32) -> Self {
        Self {
            freq,
            phase: 0.0,
            env_hist: std::collections::VecDeque::new(),
            env_n: 0,
            contrast: 0.0,
            squelch_db: DEFAULT_SQUELCH_DB,
            hold: 0,
            clock: 0,
            staged: std::collections::VecDeque::new(),
            lp1: C32::default(),
            lp2: C32::default(),
            peak: 0.0,
            floor: 0.0,
            down: false,
            run: 0,
            dit: dit_samples(wpm),
            pending: Vec::new(),
            history: std::collections::VecDeque::new(),
            gaps: std::collections::VecDeque::new(),
            word_done: true,
            any: false,
            wpm_est: wpm as f32,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.freq = f;
    }

    /// True while a keyed tone is present: the envelope has recently been far more spread than noise alone is.
    pub fn locked(&self) -> bool {
        self.hold > 0 && self.peak > 1e-4
    }

    /// Find the sender's dit length from the recent elements: split them into a short and a long group.
    fn retune(&mut self) {
        let mut v: Vec<f32> = self.history.iter().copied().collect();
        if v.is_empty() {
            return;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (mut lo, mut hi) = (v[0].ln(), v[v.len() - 1].ln());
        for _ in 0..8 {
            let (mut sl, mut nl, mut sh, mut nh) = (0.0, 0, 0.0, 0);
            for &x in &v {
                let l = x.ln();
                if (l - lo).abs() <= (l - hi).abs() {
                    sl += l;
                    nl += 1;
                } else {
                    sh += l;
                    nh += 1;
                }
            }
            if nl > 0 {
                lo = sl / nl as f32;
            }
            if nh > 0 {
                hi = sh / nh as f32;
            }
        }
        let (lo, hi) = (lo.exp(), hi.exp());
        if hi / lo >= 2.0 {
            // two groups: dits and dahs (a dah is three dits)
            self.dit = 0.5 * (lo + hi / 3.0);
        } else {
            // one group: it is all dits or all dahs; judge by the previous estimate
            let c = (lo * hi).sqrt();
            self.dit = if c < 1.73 * self.dit { c } else { c / 3.0 };
        }
        // no human sends faster than MAX_WPM or slower than MIN_WPM: noise glitches must not drag the speed there
        self.dit = self.dit.clamp(dit_samples(MAX_WPM), dit_samples(MIN_WPM));
        self.wpm_est = 1.2 * RATE / self.dit;
    }

    /// Key-up length that ends a character: twice the element gap. The element gap is the shortest recent
    /// gap, which is right even while the dit estimate is still wrong at the start of a transmission.
    fn char_gap(&self) -> f32 {
        if self.gaps.is_empty() {
            return 2.5 * self.dit; // nothing heard yet: be a little generous
        }
        // a low quartile rather than the minimum: one stray short gap (a glitch or fade) must not
        // make every element look like its own character
        let mut g: Vec<f32> = self.gaps.iter().copied().collect();
        g.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let eg = g[if g.len() >= 8 { g.len() / 4 } else { 0 }];
        let c = 2.0 * eg;
        // once the speed is known, the gap between characters can't plausibly be shorter than this
        if self.history.len() >= 8 {
            c.max(1.5 * self.dit)
        } else {
            c
        }
    }

    fn flush_char(&mut self, text: &mut String) {
        if self.pending.is_empty() {
            return;
        }
        for &l in &self.pending {
            self.history.push_back(l);
        }
        while self.history.len() > 24 {
            self.history.pop_front();
        }
        self.retune();
        let split = 1.73 * self.dit;
        let code: String = self.pending.iter().map(|&l| if l < split { '.' } else { '-' }).collect();
        self.pending.clear();
        if code.len() <= 8 {
            text.push(from_morse(&code).unwrap_or('*'));
            self.any = true;
        }
    }

    /// Decode `samples`, adding text to `text` only while the squelch is open. The decoder runs all the time and
    /// holds back what it reads for a moment, so when a signal opens the squelch (which takes a fraction of a
    /// second) the first characters are still there.
    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let mut tmp = String::new();
        self.decode(samples, &mut tmp);
        self.clock += samples.len() as u64;
        for c in tmp.chars() {
            self.staged.push_back((self.clock, c));
        }
        if self.hold > 0 {
            // the squelch is open: let out what is held back and everything that comes now
            let keep_from = self.clock.saturating_sub(LOOKBACK);
            for (t, c) in self.staged.drain(..) {
                if t >= keep_from {
                    text.push(c);
                }
            }
        } else {
            let keep_from = self.clock.saturating_sub(LOOKBACK);
            while self.staged.front().map_or(false, |&(t, _)| t < keep_from) {
                self.staged.pop_front();
            }
        }
    }

    fn decode(&mut self, samples: &[f32], text: &mut String) {
        let w = TAU * self.freq / RATE;
        let a = 0.07; // two-pole low pass, about 100 Hz wide
        for &x in samples {
            let z = C32::new(x * self.phase.cos(), -x * self.phase.sin());
            self.phase += w;
            if self.phase > TAU {
                self.phase -= TAU;
            }
            self.lp1.re += a * (z.re - self.lp1.re);
            self.lp1.im += a * (z.im - self.lp1.im);
            self.lp2.re += a * (self.lp1.re - self.lp2.re);
            self.lp2.im += a * (self.lp1.im - self.lp2.im);
            let env = self.lp2.mag();

            self.env_n += 1;
            self.hold = self.hold.saturating_sub(1);
            if self.env_n % 40 == 0 {
                self.env_hist.push_back(env);
                if self.env_hist.len() > 400 {
                    self.env_hist.pop_front();
                }
                if self.env_n % 1000 == 0 && self.env_hist.len() >= 100 {
                    let mut v: Vec<f32> = self.env_hist.iter().copied().collect();
                    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let (lo, hi) = (v[v.len() / 10], v[v.len() * 9 / 10]);
                    self.contrast = hi / lo.max(1e-9);
                    if 20.0 * self.contrast.max(1e-9).log10() >= self.squelch_db {
                        self.hold = HANG;
                    }
                }
            }
            // adaptive levels: peaks decay over seconds, the floor tracks the quiet level
            let decay = 1.0 / (RATE * 4.0);
            if env > self.peak {
                self.peak = env;
            } else {
                self.peak += (env - self.peak) * decay;
            }
            if env < self.floor || self.floor == 0.0 {
                self.floor += (env - self.floor) * 0.01;
            } else {
                self.floor += (env - self.floor) * (1.0 / (RATE * 3.0));
            }
            let valid = self.peak > 1e-4 && self.peak > 3.0 * self.floor.max(1e-9);
            let span = self.peak - self.floor;
            let (hi, lo) = (self.floor + 0.55 * span, self.floor + 0.35 * span);

            let now_down = if self.down { valid && env > lo } else { valid && env > hi };
            if now_down != self.down {
                let len = self.run as f32;
                if self.down {
                    // a glitch far shorter than a dit is noise
                    if len >= 0.35 * self.dit {
                        self.pending.push(len);
                    }
                } else {
                    if len > 0.25 * self.dit && len < 4.0 * self.dit.max(self.char_gap() * 0.5) && !self.pending.is_empty() {
                        self.gaps.push_back(len);
                        if self.gaps.len() > 12 {
                            self.gaps.pop_front();
                        }
                    }
                    if len > self.char_gap() {
                        self.flush_char(text);
                    }
                }
                self.down = now_down;
                self.run = 0;
                self.word_done = false;
                continue;
            }
            self.run += 1;
            if !self.down {
                let gap = self.run as f32;
                if gap > self.char_gap() && !self.pending.is_empty() {
                    self.flush_char(text);
                }
                if gap > 5.0 * self.dit && !self.word_done && self.any {
                    text.push(' ');
                    self.word_done = true;
                    self.any = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, level: f32, seed: &mut u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * level
            })
            .collect()
    }

    fn run(tx_wpm: u32, rx_wpm: u32, tx_hz: f32, rx_hz: f32, noise_level: f32, msg: &str) -> String {
        let mut audio = vec![0.0; 4000];
        audio.extend(Modulator::new(tx_wpm, tx_hz).transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 16000]);
        if noise_level > 0.0 {
            let mut seed = 99;
            let n = noise(audio.len(), noise_level, &mut seed);
            for (a, b) in audio.iter_mut().zip(n) {
                *a += b;
            }
        }
        let mut d = Demodulator::new(rx_wpm, rx_hz);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn table_roundtrip() {
        for c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.,?'!/()&:;=+-_\"$@".chars() {
            assert_eq!(from_morse(morse(c).unwrap()), Some(c));
        }
        assert_eq!(morse('~'), None);
    }

    #[test]
    fn paris_timing() {
        // "PARIS " is 50 dit-lengths: at 20 wpm one word takes 3 s
        let audio = Modulator::new(20, 700.0).transmit_text("PARIS", 0.5);
        let secs = audio.len() as f32 / RATE;
        assert!((2.7..3.2).contains(&secs), "PARIS at 20 wpm took {secs}s");
    }

    #[test]
    fn clean_at_several_speeds() {
        for wpm in [10u32, 15, 20, 25, 30] {
            let out = run(wpm, 20, 700.0, 700.0, 0.0, "CQ CQ DE W1AW K");
            assert!(out.contains("CQ CQ DE W1AW K"), "{wpm} wpm: got {out:?}");
        }
    }

    #[test]
    fn digits_and_punctuation() {
        let out = run(18, 18, 800.0, 800.0, 0.0, "RST 599 QTH? NAME IS BOB, 73.");
        assert!(out.contains("RST 599 QTH? NAME IS BOB, 73."), "got {out:?}");
    }

    #[test]
    fn through_noise_and_off_tune() {
        let out = run(20, 20, 700.0, 715.0, 1.0, "TEST DE K1ABC");
        assert!(out.contains("TEST DE K1ABC"), "got {out:?}");
    }


    /// Radio-like static: gaussian-ish noise, optionally band-limited, with slow gain swings and crashes.
    fn static_noise(secs: usize, kind: u32, seed: &mut u32) -> Vec<f32> {
        let n = secs * RATE as usize;
        let mut rnd = |seed: &mut u32| {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let mut lp = 0.0f32;
        let mut lp2 = 0.0f32;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let g: f32 = (0..4).map(|_| rnd(seed)).sum(); // roughly gaussian
            let mut x = g;
            if kind >= 1 {
                // narrow it to a typical CW filter: about 100..800 Hz of coloured noise
                lp += 0.35 * (g - lp);
                lp2 += 0.05 * (lp - lp2);
                x = (lp - lp2) * 4.0;
            }
            if kind >= 2 {
                // AGC pumping and static crashes
                let t = i as f32 / RATE;
                x *= 1.0 + 0.6 * (t * 0.7).sin();
                if (i % 16000) < 300 && ((i / 16000) % 3 == 0) {
                    x += 6.0 * rnd(seed);
                }
            }
            out.push(x * 0.1);
        }
        out
    }

    #[test]
    #[ignore]
    fn noise_stress() {
        for (kind, gain) in (0..3u32).flat_map(|k| [1.0f32, 10.0, 100.0].map(|g| (k, g))) {
            let mut worst = 0;
            let mut total = 0;
            for seed0 in 1..=12u32 {
                let mut seed = seed0 * 7919;
                let mut x = static_noise(120, kind, &mut seed);
                x.iter_mut().for_each(|v| *v *= gain);
                let mut d = Demodulator::new(20, 600.0 + 40.0 * seed0 as f32);
                let mut out = String::new();
                d.process(&x, &mut out);
                let n = out.chars().filter(|c| !c.is_whitespace()).count();
                worst = worst.max(n);
                total += n;
            }
            eprintln!("noise kind {kind} gain {gain}: {total} characters in 12 x 120 s, worst run {worst}");
        }
    }

    #[test]
    fn silence_and_noise_print_nothing() {
        let mut seed = 5;
        let mut d = Demodulator::new(20, 700.0);
        let mut out = String::new();
        d.process(&noise(8000 * 30, 1.0, &mut seed), &mut out);
        assert!(out.trim().len() <= 2, "noise produced {out:?}");
    }
}

#[cfg(test)]
mod wavcheck {
    use super::*;

    /// Decode a recording: `DIGIRS_WAV=path cargo test wav_file -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wav_file() {
        let Ok(path) = std::env::var("DIGIRS_WAV") else { return };
        let b = std::fs::read(path).unwrap();
        let x: Vec<f32> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        // strongest tone by 8 Hz-resolution scan
        let mut best = (0.0f32, 0.0f32);
        let mut f = 300.0f32;
        while f < 1500.0 {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, s) in x.iter().enumerate() {
                let a = TAU * f * i as f32 / RATE;
                re += s * a.cos();
                im += s * a.sin();
            }
            let m = re * re + im * im;
            if m > best.0 {
                best = (m, f);
            }
            f += 10.0;
        }
        eprintln!("samples {} peak freq {}", x.len(), best.1);
        {
            let mut d = Demodulator::new(20, best.1);
            let mut sink = String::new();
            for (k, c) in x.chunks(8000).enumerate() {
                d.process(c, &mut sink);
                if k % 2 == 0 { eprintln!("t={k:>3}s contrast {:.1} peak/floor {:.1} locked {} chars {}", d.contrast, d.peak / d.floor.max(1e-9), d.locked(), sink.len()); }
            }
        }
        if let Ok(p2) = std::env::var("DIGIRS_PRIME") {
            // decode the second file after the decoder has already listened to the first one
            let b = std::fs::read(p2).unwrap();
            let y: Vec<f32> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
            let mut d = Demodulator::new(20, 600.0);
            let mut sink = String::new();
            d.process(&y, &mut sink);
            eprintln!("after prime: dit {} gaps {:?} history {:?} peak {} floor {}", d.dit, d.gaps, d.history, d.peak, d.floor);
            let mut out = String::new();
            d.process(&x, &mut out);
            eprintln!("end: dit {} gaps {:?} history {:?}", d.dit, d.gaps, d.history);
            eprintln!("--- primed wpm_est {:.1}\n{out}", d.wpm_est);
        }
        for wpm in [5u32, 12, 20, 40] {
            let mut d = Demodulator::new(wpm, 600.0);
            let mut out = String::new();
            d.process(&x, &mut out);
            eprintln!("--- start wpm {wpm}: {out}");
        }
        for fr in [best.1 - 10.0, best.1, best.1 + 10.0] {
            let mut d = Demodulator::new(20, fr);
            let mut out = String::new();
            d.process(&x, &mut out);
            eprintln!("--- freq {fr} wpm_est {:.1}\n{out}", d.wpm_est);
        }
    }
}
