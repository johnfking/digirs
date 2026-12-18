//! 45.45 baud / 170 Hz shift RTTY (ITA2 / Baudot) modem at 8 kHz.

use crate::dsp::{C32, RATE, TAU};

pub const BAUD: f32 = 45.45;
pub const SHIFT: f32 = 170.0;
const BIT: f32 = RATE / BAUD; // ~176 samples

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
    freq: f32, // centre
    phase: f32,
    figs: bool,
}

impl Modulator {
    pub fn new(freq: f32) -> Self {
        Self { freq, phase: 0.0, figs: false }
    }

    fn tone(&mut self, mark: bool, nsamp: usize, amp: f32, out: &mut Vec<f32>) {
        let f = if mark { self.freq - SHIFT / 2.0 } else { self.freq + SHIFT / 2.0 };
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
        bit(self, false, BIT, out);
        for i in 0..5 {
            bit(self, (code >> i) & 1 == 1, BIT, out);
        }
        bit(self, true, BIT * 1.5, out);
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut carry = 0.0f32;
        // leading idle
        self.tone(true, (BIT * 12.0) as usize, amp, &mut out);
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
        self.tone(true, (BIT * 6.0) as usize, amp, &mut out);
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
}

impl Demodulator {
    pub fn new(freq: f32) -> Self {
        let n = BIT.round() as usize;
        Self {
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
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.freq = f;
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let wm = TAU * (self.freq - SHIFT / 2.0) / RATE;
        let ws = TAU * (self.freq + SHIFT / 2.0) / RATE;
        for &x in samples {
            let m = self.mark_w.push(C32::new(x * self.pm.cos(), -x * self.pm.sin()));
            let s = self.space_w.push(C32::new(x * self.ps.cos(), -x * self.ps.sin()));
            self.pm = (self.pm + wm) % TAU;
            self.ps = (self.ps + ws) % TAU;
            let (mm, sm) = (m.mag(), s.mag());
            let disc = (mm - sm) / (mm + sm + 1e-6); // +1 = mark, -1 = space

            match self.state {
                State::Idle => {
                    if self.prev_disc >= 0.0 && disc < 0.0 && sm > 1e-3 {
                        // Zero crossing = start edge + half a bit (window centre lag).
                        self.state = State::Frame;
                        self.t = BIT / 2.0; // time until sampling the start bit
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
                                if mark {
                                    self.emit(text);
                                }
                                self.state = State::Idle;
                                self.prev_disc = disc;
                                continue;
                            }
                        }
                        self.bit_idx += 1;
                        self.t += BIT;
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
        let mut m = Modulator::new(1500.0);
        let mut audio = vec![0.0; 500];
        audio.extend(m.transmit_text(msg, 0.5));
        audio.extend(vec![0.0; 3000]);
        let mut d = Demodulator::new(1500.0);
        let mut out = String::new();
        d.process(&audio, &mut out);
        assert!(out.contains("RYRYRY DE W1AW 599 73"), "got {out:?}");
        assert!(out.contains("THE QUICK BROWN FOX 0123456789"), "got {out:?}");
    }
}
