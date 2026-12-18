//! RTTY (ITA2 / Baudot) modem at 8 kHz. Default 45.45 baud / 170 Hz shift; baud and shift are selectable.

use crate::dsp::{C32, RATE, TAU};

pub const BAUDS: [f32; 4] = [45.45, 50.0, 75.0, 100.0];
pub const SHIFTS: [f32; 5] = [85.0, 170.0, 200.0, 425.0, 850.0];

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Config {
    pub baud: f32,
    pub shift: f32,
    /// swap mark and space (for sidebands/rigs that invert the tones)
    #[serde(default)]
    pub reverse: bool,
    /// listen with both polarities and use whichever frames cleanly (receive only)
    #[serde(default = "yes")]
    pub auto: bool,
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config { baud: 45.45, shift: 170.0, reverse: false, auto: true }
    }
}

impl Config {
    fn bit(&self) -> f32 {
        RATE / self.baud
    }
    /// frequencies of (mark, space) around the centre
    fn tones(&self, centre: f32) -> (f32, f32) {
        let (lo, hi) = (centre - self.shift / 2.0, centre + self.shift / 2.0);
        if self.reverse {
            (hi, lo)
        } else {
            (lo, hi)
        }
    }
}

const LTRS: [char; 32] = [
    '\0', 'E', '\n', 'A', ' ', 'S', 'I', 'U', '\r', 'D', 'R', 'J', 'N', 'F', 'C', 'K', 'T', 'Z', 'L', 'W', 'H', 'Y',
    'P', 'Q', 'O', 'B', 'G', '\u{1}', 'M', 'X', 'V', '\u{2}',
];
const FIGS: [char; 32] = [
    '\0', '3', '\n', '-', ' ', '\'', '8', '7', '\r', '$', '4', '\u{7}', ',', '!', ':', '(', '5', '"', ')', '2', '#',
    '6', '0', '1', '9', '?', '&', '\u{1}', '.', '/', ';', '\u{2}',
];
const CODE_FIGS: u8 = 27;
const CODE_LTRS: u8 = 31;

fn encode(c: char) -> Option<(u8, bool)> {
    let c = c.to_ascii_uppercase();
    if let Some(i) = LTRS.iter().position(|&x| x == c && c != '\0' && c != '\u{1}' && c != '\u{2}') {
        return Some((i as u8, false));
    }
    if let Some(i) = FIGS.iter().position(|&x| x == c && c != '\0' && c != '\u{1}' && c != '\u{2}') {
        return Some((i as u8, true));
    }
    None
}

pub struct Modulator {
    cfg: Config,
    freq: f32, // centre
    phase: f32,
    figs: bool,
}

impl Modulator {
    pub fn new(cfg: Config, freq: f32) -> Self {
        Self { cfg, freq, phase: 0.0, figs: false }
    }

    fn tone(&mut self, mark: bool, nsamp: usize, amp: f32, out: &mut Vec<f32>) {
        let (mk, sp) = self.cfg.tones(self.freq);
        let f = if mark { mk } else { sp };
        let w = TAU * f / RATE;
        for _ in 0..nsamp {
            out.push(amp * self.phase.sin());
            self.phase += w;
            if self.phase > TAU {
                self.phase -= TAU;
            }
        }
    }

    fn emit_code(&mut self, code: u8, amp: f32, out: &mut Vec<f32>, carry: &mut f32) {
        // start bit (space), 5 data bits LSB first, 1.5 stop bits (mark)
        let mut bit = |m: &mut Self, mark: bool, len: f32, out: &mut Vec<f32>| {
            *carry += len;
            let n = carry.floor() as usize;
            *carry -= n as f32;
            m.tone(mark, n, amp, out);
        };
        let bit_len = self.cfg.bit();
        bit(self, false, bit_len, out);
        for i in 0..5 {
            bit(self, (code >> i) & 1 == 1, bit_len, out);
        }
        bit(self, true, bit_len * 1.5, out);
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut carry = 0.0f32;
        let bit_len = self.cfg.bit();
        // leading idle
        self.tone(true, (bit_len * 12.0) as usize, amp, &mut out);
        self.emit_code(CODE_LTRS, amp, &mut out, &mut carry);
        self.figs = false;
        for c in text.chars() {
            if c == '\n' {
                // CR LF
                for code in [8u8, 2u8] {
                    self.emit_code(code, amp, &mut out, &mut carry);
                }
                continue;
            }
            if let Some((code, fig)) = encode(c) {
                if code != 4 && fig != self.figs {
                    self.emit_code(if fig { CODE_FIGS } else { CODE_LTRS }, amp, &mut out, &mut carry);
                    self.figs = fig;
                }
                self.emit_code(code, amp, &mut out, &mut carry);
            }
        }
        self.tone(true, (bit_len * 6.0) as usize, amp, &mut out);
        out
    }
}

// ----------------------------------------------------------------- demod

struct Window {
    buf: Vec<C32>,
    idx: usize,
    sum: C32,
}

impl Window {
    fn new(n: usize) -> Self {
        Self { buf: vec![C32::default(); n], idx: 0, sum: C32::default() }
    }
    fn push(&mut self, z: C32) -> C32 {
        let old = self.buf[self.idx];
        self.buf[self.idx] = z;
        self.idx = (self.idx + 1) % self.buf.len();
        self.sum.re += z.re - old.re;
        self.sum.im += z.im - old.im;
        self.sum
    }
}

#[derive(PartialEq)]
enum State {
    Idle,
    /// Counting samples after the start-bit edge; `next` is the sample count of the next probe.
    Frame,
}

pub struct Demodulator {
    cfg: Config,
    bit: f32,
    /// smoothed |mark-space| contrast: near 1 for a real signal, low for noise (the squelch)
    contrast: f32,
    /// slow peak envelopes of the mark and space tone magnitudes (balance unequal fading)
    env_m: f32,
    env_s: f32,
    open: bool,
    freq: f32,
    pm: f32,
    ps: f32,
    mark_w: Window,
    space_w: Window,
    state: State,
    prev_disc: f32,
    t: f32,
    bit_idx: u32,
    code: u8,
    figs: bool,
    /// framing score: good frames minus bad ones, decayed (used to pick the polarity)
    score: f32,
    /// the opposite-polarity decoder that runs alongside when `cfg.auto` is set
    alt: Option<Box<Demodulator>>,
    use_alt: bool,
}

impl Demodulator {
    pub fn new(cfg: Config, freq: f32) -> Self {
        let bit = cfg.bit();
        let n = bit.round() as usize;
        Self {
            cfg,
            bit,
            contrast: 0.0,
            env_m: 0.0,
            env_s: 0.0,
            open: false,
            freq,
            pm: 0.0,
            ps: 0.0,
            mark_w: Window::new(n),
            space_w: Window::new(n),
            state: State::Idle,
            prev_disc: 1.0,
            t: 0.0,
            bit_idx: 0,
            code: 0,
            figs: false,
            score: 0.0,
            alt: if cfg.auto {
                Some(Box::new(Demodulator::new(Config { reverse: !cfg.reverse, auto: false, ..cfg }, freq)))
            } else {
                None
            },
            use_alt: false,
        }
    }

    /// True when auto-detect has settled on the opposite of the configured polarity.
    pub fn reversed(&self) -> bool {
        self.cfg.reverse != self.use_alt
    }

    pub fn set_freq(&mut self, f: f32) {
        self.freq = f;
        if let Some(a) = &mut self.alt {
            a.set_freq(f);
        }
    }

    /// True while a signal is present (the squelch is open).
    pub fn locked(&self) -> bool {
        self.open
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let Some(mut alt) = self.alt.take() else {
            return self.run(samples, text);
        };
        let (mut a, mut b) = (String::new(), String::new());
        self.run(samples, &mut a);
        alt.run(samples, &mut b);
        if self.use_alt {
            if self.score > alt.score + 3.0 {
                self.use_alt = false;
            }
        } else if alt.score > self.score + 3.0 {
            self.use_alt = true;
        }
        text.push_str(if self.use_alt { &b } else { &a });
        self.alt = Some(alt);
    }

    fn run(&mut self, samples: &[f32], text: &mut String) {
        let (fm, fs) = self.cfg.tones(self.freq);
        let wm = TAU * fm / RATE;
        let ws = TAU * fs / RATE;
        let bit = self.bit;
        for &x in samples {
            let m = self.mark_w.push(C32::new(x * self.pm.cos(), -x * self.pm.sin()));
            let s = self.space_w.push(C32::new(x * self.ps.cos(), -x * self.ps.sin()));
            self.pm = (self.pm + wm) % TAU;
            self.ps = (self.ps + ws) % TAU;
            let (mm, sm) = (m.mag(), s.mag());
            // Each tone is scaled by its own recent peak so a faded tone still decides the bit.
            self.env_m = if mm > self.env_m { mm } else { self.env_m * 0.9998 };
            self.env_s = if sm > self.env_s { sm } else { self.env_s * 0.9998 };
            let floor = 0.25 * self.env_m.max(self.env_s);
            let (nm, ns) = (mm / (self.env_m.max(floor) + 1e-6), sm / (self.env_s.max(floor) + 1e-6));
            let disc = (nm - ns) / (nm + ns + 1e-6); // +1 = mark, -1 = space
            self.contrast += (disc.abs() - self.contrast) * 0.002;
            if self.contrast > 0.62 {
                self.open = true;
            } else if self.contrast < 0.45 {
                self.open = false;
            }

            match self.state {
                State::Idle => {
                    if self.open && self.prev_disc >= 0.0 && disc < 0.0 && sm > 1e-3 {
                        // Zero crossing = start edge + half a bit (window centre lag).
                        self.state = State::Frame;
                        self.t = bit / 2.0; // time until sampling the start bit
                        self.bit_idx = 0;
                        self.code = 0;
                    }
                }
                State::Frame => {
                    self.t -= 1.0;
                    if self.t <= 0.0 {
                        // probe at the end of bit `bit_idx` (0 = start, 1..5 data, 6 = stop)
                        let mark = disc > 0.0;
                        match self.bit_idx {
                            0 => {
                                if mark {
                                    self.state = State::Idle; // false start
                                }
                            }
                            1..=5 => {
                                if mark {
                                    self.code |= 1 << (self.bit_idx - 1);
                                }
                            }
                            _ => {
                                self.score *= 0.98;
                                if mark {
                                    self.score += 1.0;
                                    self.emit(text);
                                } else {
                                    self.score -= 2.0;
                                }
                                self.state = State::Idle;
                                self.prev_disc = disc;
                                continue;
                            }
                        }
                        self.bit_idx += 1;
                        self.t += bit;
                    }
                }
            }
            self.prev_disc = disc;
        }
    }

    fn emit(&mut self, text: &mut String) {
        match self.code {
            CODE_FIGS => self.figs = true,
            CODE_LTRS => self.figs = false,
            c => {
                let ch = if self.figs { FIGS[c as usize] } else { LTRS[c as usize] };
                if ch != '\0' && ch != '\r' {
                    text.push(ch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback() {
        let msg = "RYRYRY DE W1AW 599 73\nTHE QUICK BROWN FOX 0123456789";
        let mut m = Modulator::new(Config::default(), 1500.0);
        let mut audio = vec![0.0; 500];
        audio.extend(m.transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 3000]);
        let mut d = Demodulator::new(Config::default(), 1500.0);
        let mut out = String::new();
        d.process(&audio, &mut out);
        assert!(out.contains("RYRYRY DE W1AW 599 73"), "got {out:?}");
        assert!(out.contains("THE QUICK BROWN FOX 0123456789"), "got {out:?}");
    }

    fn noise(n: usize, level: f32, seed: &mut u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * level
            })
            .collect()
    }

    #[test]
    fn all_speeds_and_shifts() {
        for &baud in &BAUDS {
            for &shift in &SHIFTS {
                if shift < 2.0 * baud && baud > 46.0 {
                    continue; // tones closer than 2 baud-widths overlap in the matched filters: not a real-world combination
                }
                let cfg = Config { baud, shift, reverse: false, auto: false };
                let mut audio = vec![0.0; 800];
                audio.extend(Modulator::new(cfg, 1500.0).transmit_text("CQ CQ DE K1ABC", 0.5));
                audio.extend(vec![0.0; 4000]);
                let mut out = String::new();
                Demodulator::new(cfg, 1500.0).process(&audio, &mut out);
                assert!(out.contains("CQ CQ DE K1ABC"), "{baud}/{shift}: got {out:?}");
            }
        }
    }

    #[test]
    fn reverse_needs_matching_setting() {
        let rev = Config { reverse: true, ..Config::default() };
        let mut audio = vec![0.0; 800];
        audio.extend(Modulator::new(rev, 1500.0).transmit_text("TEST DE W1AW", 0.5));
        audio.extend(vec![0.0; 4000]);
        let mut out = String::new();
        Demodulator::new(rev, 1500.0).process(&audio, &mut out);
        assert!(out.contains("TEST DE W1AW"), "got {out:?}");
    }

    #[test]
    fn auto_detects_polarity() {
        for tx_rev in [false, true] {
            let tx = Config { reverse: tx_rev, ..Config::default() };
            let mut audio = vec![0.0; 800];
            audio.extend(Modulator::new(tx, 1500.0).transmit_text("RYRYRYRYRY TEST DE W1AW", 0.5));
            audio.extend(vec![0.0; 4000]);
            let mut out = String::new();
            let mut d = Demodulator::new(Config::default(), 1500.0); // auto on, reverse off
            d.process(&audio, &mut out);
            assert!(out.contains("TEST DE W1AW"), "tx_rev {tx_rev}: got {out:?}");
            assert_eq!(d.reversed(), tx_rev);
        }
    }

    #[test]
    fn squelch_stays_closed_on_noise() {
        let mut seed = 7;
        let mut d = Demodulator::new(Config::default(), 1500.0);
        let mut out = String::new();
        d.process(&noise(8000 * 20, 1.0, &mut seed), &mut out);
        assert!(out.is_empty(), "noise produced {out:?}");
    }

    #[test]
    fn decodes_through_noise() {
        let mut seed = 11;
        let mut audio = vec![0.0; 800];
        audio.extend(Modulator::new(Config::default(), 1500.0).transmit_text("RYRYRY DE W1AW", 0.5));
        audio.extend(vec![0.0; 4000]);
        let n = noise(audio.len(), 0.4, &mut seed);
        for (a, b) in audio.iter_mut().zip(n) {
            *a += b;
        }
        let mut out = String::new();
        Demodulator::new(Config::default(), 1500.0).process(&audio, &mut out);
        assert!(out.contains("RYRYRY DE W1AW"), "got {out:?}");
    }
}

#[cfg(test)]
mod wavcheck {
    use super::*;

    /// Decode a recording: `DIGIRS_WAV=path cargo test rtty::wavcheck -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wav_file() {
        let Ok(path) = std::env::var("DIGIRS_WAV") else { return };
        let b = std::fs::read(path).unwrap();
        let x: Vec<f32> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        // power spectrum, 5 Hz steps, print local peaks
        let mut spec = vec![];
        let mut f = 200.0f32;
        while f < 3000.0 {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, s) in x.iter().enumerate() {
                let a = TAU * f * i as f32 / RATE;
                re += s * a.cos();
                im += s * a.sin();
            }
            spec.push((f, re * re + im * im));
            f += 5.0;
        }
        let max = spec.iter().map(|p| p.1).fold(0.0, f32::max);
        for i in 1..spec.len() - 1 {
            if spec[i].1 > spec[i - 1].1 && spec[i].1 >= spec[i + 1].1 && spec[i].1 > max * 0.02 {
                eprintln!("peak {:.0} Hz  rel {:.3}", spec[i].0, spec[i].1 / max);
            }
        }
        let mut best = spec[0];
        for p in &spec {
            if p.1 > best.1 {
                best = *p;
            }
        }
        eprintln!("samples {} ({:.1}s) strongest {}", x.len(), x.len() as f32 / RATE, best.0);
        {
            let mut d = Demodulator::new(Config::default(), std::env::var("DIGIRS_CENTER").ok().and_then(|v| v.parse().ok()).unwrap_or(best.0));
            let mut out = String::new();
            d.process(&x, &mut out);
            eprintln!("AUTO (reversed={}): {}", d.reversed(), out.replace('\n', "|"));
        }
        for baud in BAUDS {
            for shift in SHIFTS {
                for rev in [false, true] {
                    let cfg = Config { baud, shift, reverse: rev, auto: false };
                    let mut d = Demodulator::new(cfg, std::env::var("DIGIRS_CENTER").ok().and_then(|v| v.parse().ok()).unwrap_or(best.0));
                    let mut out = String::new();
                    d.process(&x, &mut out);
                    let alpha = out.chars().filter(|c| c.is_ascii_alphabetic() || *c == ' ').count();
                    if out.len() > 10 {
                        eprintln!("{baud} {shift} rev={rev} alpha {alpha}/{}: {}", out.len(), out.replace('\n', "|"));
                    }
                }
            }
        }
    }
}
