//! AX.25 packet radio over AFSK: 1200 baud (Bell 202, as used for APRS on VHF) and 300 baud (HF).
//!
//! Transmit: the text is sent as one UI frame. Write it as `SOURCE>DEST,VIA1,VIA2:information`
//! (the way APRS packets are usually written); without a header, the frame is sent from the station
//! callsign to CQ. Receive: frames with a good CRC are printed in the same notation.
//!
//! The demodulator correlates against the mark and space tones over one bit, recovers the bit clock from
//! the tone changes with a small phase-locked loop, undoes NRZI and bit stuffing, and checks the CRC.

use crate::dsp::{RATE, TAU};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub struct Config {
    /// true: 1200 baud (1200/2200 Hz); false: 300 baud (1600/1800 Hz)
    pub vhf: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { vhf: true }
    }
}

impl Config {
    pub fn baud(&self) -> f32 {
        if self.vhf {
            1200.0
        } else {
            300.0
        }
    }
    pub fn shift(&self) -> f32 {
        if self.vhf {
            1000.0
        } else {
            200.0
        }
    }
    pub fn name(&self) -> &'static str {
        if self.vhf {
            "Packet 1200"
        } else {
            "Packet 300"
        }
    }
    /// The tones are centred on `center`: mark below, space above.
    fn tones(&self, center: f32) -> (f32, f32) {
        (center - self.shift() / 2.0, center + self.shift() / 2.0)
    }
}

// ----------------------------------------------------------------------- AX.25

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0x8408 } else { crc >> 1 };
        }
    }
    !crc
}

/// "CALL-5" to its seven address bytes.
fn address(text: &str, last: bool) -> [u8; 7] {
    let (call, ssid) = match text.split_once('-') {
        Some((c, s)) => (c, s.trim_end_matches('*').parse::<u8>().unwrap_or(0).min(15)),
        None => (text.trim_end_matches('*'), 0),
    };
    let mut out = [b' ' << 1; 7];
    for (i, b) in call.bytes().take(6).enumerate() {
        out[i] = b.to_ascii_uppercase() << 1;
    }
    out[6] = 0x60 | (ssid << 1) | last as u8;
    out
}

fn address_text(a: &[u8]) -> String {
    let call: String = a[..6].iter().map(|&b| (b >> 1) as char).collect::<String>().trim_end().to_string();
    let ssid = (a[6] >> 1) & 0x0F;
    if ssid > 0 {
        format!("{call}-{ssid}")
    } else {
        call
    }
}

/// Build a UI frame (without flags or CRC) from `SRC>DST,VIA:info`.
fn build_frame(text: &str, default_src: &str) -> Vec<u8> {
    let text = text.trim_end_matches(['\r', '\n']);
    let (header, info) = match text.split_once(':') {
        Some((h, i)) if h.contains('>') => (h.to_string(), i.to_string()),
        _ => (format!("{}>CQ", if default_src.is_empty() { "NOCALL" } else { default_src }), text.to_string()),
    };
    let (src, route) = header.split_once('>').unwrap();
    let mut parts = route.split(',');
    let dest = parts.next().unwrap_or("CQ");
    let digis: Vec<&str> = parts.take(8).collect();
    let mut frame = Vec::new();
    frame.extend(address(dest, false));
    frame.extend(address(src, digis.is_empty()));
    for (i, d) in digis.iter().enumerate() {
        frame.extend(address(d, i + 1 == digis.len()));
    }
    frame.push(0x03); // UI frame
    frame.push(0xF0); // no layer 3
    frame.extend(info.bytes());
    frame
}

/// Text form of a received frame, or None if it is not a UI/information frame we understand.
fn describe_frame(f: &[u8]) -> Option<String> {
    if f.len() < 16 {
        return None;
    }
    let mut addrs = Vec::new();
    let mut i = 0;
    loop {
        if i + 7 > f.len() || addrs.len() >= 10 {
            return None;
        }
        addrs.push(&f[i..i + 7]);
        i += 7;
        if f[i - 1] & 1 == 1 {
            break;
        }
    }
    if addrs.len() < 2 || i + 2 > f.len() {
        return None;
    }
    let (dest, src) = (address_text(addrs[0]), address_text(addrs[1]));
    let mut route = dest;
    for a in &addrs[2..] {
        route.push(',');
        route.push_str(&address_text(a));
        if a[6] & 0x80 != 0 {
            route.push('*');
        }
    }
    let info: String = f[i + 2..].iter().map(|&b| if (32..127).contains(&b) || b == b'\t' { b as char } else if b == b'\r' || b == b'\n' { ' ' } else { '.' }).collect();
    Some(format!("{src}>{route}:{info}\n"))
}

// ------------------------------------------------------------------- transmit

pub struct Modulator {
    cfg: Config,
    center: f32,
    callsign: String,
}

impl Modulator {
    pub fn new(cfg: Config, center: f32, callsign: &str) -> Self {
        Self { cfg, center, callsign: callsign.to_string() }
    }

    pub fn transmit_text(&mut self, text: &str, amp: f32) -> Vec<f32> {
        let mut frames = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            frames.push(build_frame(line, &self.callsign));
        }
        let mut bits: Vec<bool> = Vec::new();
        let flag = |bits: &mut Vec<bool>| bits.extend((0..8).map(|i| (0x7Eu8 >> i) & 1 == 1));
        // key-up delay of flags (about 300 ms)
        let lead = (0.3 * self.cfg.baud() / 8.0).ceil() as usize + 2;
        for _ in 0..lead {
            flag(&mut bits);
        }
        for (n, f) in frames.iter().enumerate() {
            let mut data = f.clone();
            let crc = crc16(&data);
            data.push(crc as u8);
            data.push((crc >> 8) as u8);
            let mut ones = 0;
            for byte in data {
                for i in 0..8 {
                    let b = (byte >> i) & 1 == 1;
                    bits.push(b);
                    if b {
                        ones += 1;
                        if ones == 5 {
                            bits.push(false); // bit stuffing
                            ones = 0;
                        }
                    } else {
                        ones = 0;
                    }
                }
            }
            flag(&mut bits);
            if n + 1 < frames.len() {
                flag(&mut bits);
            }
        }
        for _ in 0..3 {
            flag(&mut bits);
        }

        // NRZI: a 0 changes tone, a 1 keeps it
        let (mark, space) = self.cfg.tones(self.center);
        let sps = RATE / self.cfg.baud();
        let mut out = Vec::with_capacity((bits.len() as f32 * sps) as usize + 16);
        let mut phase = 0.0f32;
        let mut tone_is_mark = true;
        let mut t = 0.0f32;
        for (k, &b) in bits.iter().enumerate() {
            if !b {
                tone_is_mark = !tone_is_mark;
            }
            let w = TAU * if tone_is_mark { mark } else { space } / RATE;
            let end = (k + 1) as f32 * sps;
            while t < end {
                out.push(amp * phase.sin());
                phase += w;
                if phase > TAU {
                    phase -= TAU;
                }
                t += 1.0;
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
    cfg: Config,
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
    last_tone: bool,
    level: f32,
    // HDLC
    shreg: u8,
    ones: u32,
    bits: Vec<bool>,
    in_frame: bool,
    pub frames_ok: u32,
    pub frames_bad: u32,
}

impl Demodulator {
    pub fn new(cfg: Config, center: f32) -> Self {
        let sps = RATE / cfg.baud();
        let win = sps.round() as usize;
        Self {
            cfg,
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
            last_tone: true,
            level: 0.0,
            shreg: 0,
            ones: 0,
            bits: Vec::new(),
            in_frame: false,
            frames_ok: 0,
            frames_bad: 0,
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.center = f;
    }

    /// True while a frame is being received.
    pub fn locked(&self) -> bool {
        self.in_frame
    }

    pub fn process(&mut self, samples: &[f32], text: &mut String) {
        let (mark, space) = self.cfg.tones(self.center);
        let (wm, ws) = (TAU * mark / RATE, TAU * space / RATE);
        let sps = RATE / self.cfg.baud();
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
            // one-bit boxcar over each tone's correlation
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

            // bit clock: the filter output crosses zero half a bit after each tone change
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
                let tone = d > 0.0;
                let bit = tone == self.last_tone; // NRZI: no change is a 1
                self.last_tone = tone;
                self.bit(bit, text);
            }
            if self.clock >= sps {
                self.clock -= sps;
                self.sampled = false;
            }
        }
    }

    fn bit(&mut self, bit: bool, text: &mut String) {
        self.shreg = (self.shreg >> 1) | if bit { 0x80 } else { 0 };
        if bit {
            self.ones += 1;
            if self.ones > 6 {
                // abort: seven or more ones in a row
                self.in_frame = false;
                self.bits.clear();
            }
        } else {
            let was = self.ones;
            self.ones = 0;
            if was == 6 {
                // flag: end of any frame in progress
                if self.in_frame {
                    self.finish(text);
                }
                self.in_frame = true;
                self.bits.clear();
                return;
            }
            if was == 5 {
                return; // stuffed zero
            }
        }
        if self.in_frame && self.ones <= 6 {
            self.bits.push(bit);
            if self.bits.len() > 8 * 400 {
                self.in_frame = false;
                self.bits.clear();
            }
        }
    }

    fn finish(&mut self, text: &mut String) {
        // The flag's leading zero and six ones were collected as data bits: drop those seven.
        let n = self.bits.len();
        if n < 7 || (n - 7) % 8 != 0 || (n - 7) / 8 < 17 {
            self.bits.clear();
            if n > 7 + 8 * 8 {
                self.frames_bad += 1;
            }
            return;
        }
        let bytes: Vec<u8> = self.bits[..n - 7]
            .chunks(8)
            .map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | ((b as u8) << i)))
            .collect();
        self.bits.clear();
        let (body, fcs) = bytes.split_at(bytes.len() - 2);
        let crc = crc16(body);
        if fcs[0] == crc as u8 && fcs[1] == (crc >> 8) as u8 {
            if let Some(line) = describe_frame(body) {
                self.frames_ok += 1;
                text.push_str(&line);
            }
        } else {
            self.frames_bad += 1;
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

    fn run(cfg: Config, text: &str, lead: usize, noise: f32, stretch: f32) -> String {
        let mut audio = vec![0.0f32; lead];
        audio.extend(Modulator::new(cfg, 1700.0, "N0CALL").transmit_text(text, 0.5));
        audio.extend(vec![0.0; 4000]);
        if stretch != 1.0 {
            // crude resampling to emulate a sound card clock error
            let n = (audio.len() as f32 / stretch) as usize;
            audio = (0..n)
                .map(|i| {
                    let p = i as f32 * stretch;
                    let k = p as usize;
                    let f = p - k as f32;
                    audio[k] * (1.0 - f) + audio[(k + 1).min(audio.len() - 1)] * f
                })
                .collect();
        }
        let mut seed = 77;
        for a in audio.iter_mut() {
            *a += noise * lcg(&mut seed);
        }
        let mut d = Demodulator::new(cfg, 1700.0);
        let mut out = String::new();
        d.process(&audio, &mut out);
        out
    }

    #[test]
    fn crc_known_value() {
        // the standard CRC-16/X.25 check value
        assert_eq!(crc16(b"123456789"), 0x906E);
    }

    #[test]
    fn frame_text_roundtrip() {
        let f = build_frame("W1AW-5>APRS,WIDE1-1,WIDE2-1:!4903.50N/07201.75W-Test", "");
        assert_eq!(describe_frame(&f).unwrap(), "W1AW-5>APRS,WIDE1-1,WIDE2-1:!4903.50N/07201.75W-Test\n");
        let f = build_frame("hello there", "k1abc");
        assert_eq!(describe_frame(&f).unwrap(), "K1ABC>CQ:hello there\n");
    }

    #[test]
    fn clean_loopback_both_speeds() {
        for cfg in [Config { vhf: true }, Config { vhf: false }] {
            let out = run(cfg, "W1AW>APRS:Hello packet world", 1000, 0.0, 1.0);
            assert_eq!(out, "W1AW>APRS:Hello packet world\n", "{}", cfg.name());
        }
    }

    #[test]
    fn stuffing_stress_payload() {
        // runs of ones and flag-like bytes must survive bit stuffing
        let payload: String = ['\u{7e}', '\u{7f}', '~', '?', '}', '~', '~'].iter().collect();
        let msg = format!("W1AW>APRS:{payload}{payload}~~~~");
        let out = run(Config::default(), &msg, 321, 0.0, 1.0);
        assert!(out.contains("W1AW>APRS:"), "got {out:?}");
        assert_eq!(out.matches('\n').count(), 1, "got {out:?}");
    }

    #[test]
    fn several_frames_in_one_transmission() {
        let msg = "W1AW>APRS:one\nK1ABC>APRS:two\nN0CALL>CQ:three";
        let out = run(Config::default(), msg, 500, 0.0, 1.0);
        assert_eq!(out, "W1AW>APRS:one\nK1ABC>APRS:two\nN0CALL>CQ:three\n");
    }

    #[test]
    fn noise_and_clock_error() {
        for stretch in [1.0f32, 1.004, 0.996] {
            let out = run(Config::default(), "W1AW>APRS:Hello packet world", 777, 0.3, stretch);
            assert_eq!(out, "W1AW>APRS:Hello packet world\n", "stretch {stretch}");
        }
    }

    #[test]
    fn corrupted_frames_are_dropped() {
        let cfg = Config::default();
        let mut audio = vec![0.0f32; 500];
        audio.extend(Modulator::new(cfg, 1700.0, "N0CALL").transmit_text("W1AW>APRS:Hello", 0.5));
        audio.extend(vec![0.0; 4000]);
        // knock out a stretch in the middle of the frame
        let mid = audio.len() / 2;
        for a in &mut audio[mid..mid + 40] {
            *a = 0.0;
        }
        let mut d = Demodulator::new(cfg, 1700.0);
        let mut out = String::new();
        d.process(&audio, &mut out);
        assert!(out.is_empty(), "damaged frame was accepted: {out:?}");
    }

    #[test]
    fn noise_alone_prints_nothing() {
        let mut seed = 5;
        let noise: Vec<f32> = (0..8000 * 30).map(|_| 0.5 * lcg(&mut seed)).collect();
        for cfg in [Config { vhf: true }, Config { vhf: false }] {
            let mut d = Demodulator::new(cfg, 1700.0);
            let mut out = String::new();
            d.process(&noise, &mut out);
            assert!(out.is_empty(), "{} printed {out:?}", cfg.name());
        }
    }
}
