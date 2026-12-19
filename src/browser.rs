//! Signal browser: finds the signals on the waterfall and, for the PSK family, decodes several of them at once.
//!
//! The scanner smooths the waterfall's power spectrum and picks out peaks that stand well above the noise floor.
//! Each peak gets its own PSK demodulator, so you can read every conversation in the passband and click one to tune.

use crate::psk31::{self, Demodulator};
use crate::waterfall::{BINS, FFT_N, MAX_HZ};
use std::time::{Duration, Instant};

const BIN_HZ: f32 = crate::dsp::RATE / FFT_N as f32;
const MAX_CHANNELS: usize = 8;
const MIN_SNR_DB: f32 = 9.0;
/// a signal must be the strongest within this many bins either side (about 31 Hz) to count as its own carrier
const GUARD_BINS: usize = 8;
const KEEP_TEXT: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    pub hz: f32,
    /// dB above the noise floor
    pub snr: f32,
}

/// Smooths the waterfall rows and lists the carriers in them.
pub struct Scanner {
    avg: Vec<f32>,
    primed: bool,
}

impl Scanner {
    pub fn new() -> Self {
        Self { avg: vec![-120.0; BINS], primed: false }
    }

    /// Fold in the newest waterfall row (power per bin, dB).
    pub fn feed(&mut self, row_db: &[f32]) {
        if !self.primed {
            self.avg.copy_from_slice(&row_db[..BINS]);
            self.primed = true;
            return;
        }
        for (a, &r) in self.avg.iter_mut().zip(row_db) {
            *a += 0.12 * (r - *a);
        }
    }

    pub fn noise_floor(&self) -> f32 {
        let lo = (200.0 / BIN_HZ) as usize;
        let hi = ((MAX_HZ - 100.0) / BIN_HZ) as usize;
        let mut v: Vec<f32> = self.avg[lo..hi.min(BINS)].to_vec();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    }

    /// Strongest carriers first.
    pub fn peaks(&self, max: usize) -> Vec<Peak> {
        let floor = self.noise_floor();
        let lo = (250.0 / BIN_HZ) as usize;
        let hi = ((MAX_HZ - 150.0) / BIN_HZ) as usize;
        let mut out = vec![];
        for i in lo.max(GUARD_BINS)..hi.min(BINS - GUARD_BINS) {
            let v = self.avg[i];
            if v - floor < MIN_SNR_DB {
                continue;
            }
            let is_max = (i - GUARD_BINS..=i + GUARD_BINS).all(|j| j == i || self.avg[j] < v || (self.avg[j] == v && j > i));
            if !is_max {
                continue;
            }
            // Power-weighted centre of the signal. A PSK carrier idling shows two lobes either side of its true
            // frequency, so the loudest bin alone can be 15 Hz off; the centroid lands on the carrier.
            let (mut sw, mut sx) = (0.0f32, 0.0f32);
            for j in i - 6..=i + 6 {
                if self.avg[j] - floor > 3.0 {
                    let w = 10f32.powf((self.avg[j] - floor) / 10.0);
                    sw += w;
                    sx += w * j as f32;
                }
            }
            let centre = if sw > 0.0 { sx / sw } else { i as f32 };
            out.push(Peak { hz: centre * BIN_HZ, snr: v - floor });
        }
        // Peaks closer than a PSK31 signal is wide are one signal (an idling carrier shows two lobes): merge them
        // into their power-weighted centre.
        out.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
        let mut merged: Vec<(f32, f32, f32)> = vec![]; // (sum of power*hz, sum of power, best snr)
        let mut last_hz = f32::MIN;
        for p in &out {
            let w = 10f32.powf(p.snr / 10.0);
            if p.hz - last_hz < 40.0 && !merged.is_empty() {
                let m = merged.last_mut().unwrap();
                m.0 += w * p.hz;
                m.1 += w;
                m.2 = m.2.max(p.snr);
            } else {
                merged.push((w * p.hz, w, p.snr));
            }
            last_hz = p.hz;
        }
        out = merged.into_iter().map(|(a, w, snr)| Peak { hz: a / w, snr }).collect();
        out.sort_by(|a, b| b.snr.partial_cmp(&a.snr).unwrap());
        out.truncate(max);
        out.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
        out
    }
}

pub struct Channel {
    pub hz: f32,
    pub snr: f32,
    /// strongest level seen lately: a fading signal must not drag the decoder onto its skirts
    best: f32,
    pub text: String,
    demod: Demodulator,
    /// frequency the demodulator is currently set to
    tuned: f32,
    seen: Instant,
}

impl Channel {
    /// Best estimate of the carrier: where the decoder is set plus what its AFC has locked onto.
    pub fn freq(&self) -> f32 {
        self.tuned + self.demod.afc_offset()
    }

    /// The last `n` characters, with line breaks shown as spaces.
    pub fn tail(&self, n: usize) -> String {
        let t: Vec<char> = self.text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
        t[t.len().saturating_sub(n)..].iter().collect::<String>().trim_start().to_string()
    }
}

pub struct Browser {
    pub scanner: Scanner,
    pub chans: Vec<Channel>,
    /// (kind, speed) the channels were built for
    cfg: (u8, u32),
    since_scan: usize,
    /// peaks seen in consecutive scans, not yet steady enough to start a decoder on: (Hz, scans)
    cands: Vec<(f32, u32)>,
}

impl Browser {
    pub fn new() -> Self {
        Self { scanner: Scanner::new(), chans: vec![], cfg: (0, 1), since_scan: 0, cands: vec![] }
    }

    pub fn clear(&mut self) {
        self.chans.clear();
    }

    /// Call every frame with the newest waterfall row and the audio that produced it.
    /// `decode` turns the per-signal PSK decoders on (they cost a little CPU).
    pub fn update(&mut self, row_db: &[f32], samples: &[f32], decode: bool, kind: u8, speed: u32, now: Instant) {
        self.scanner.feed(row_db);
        if self.cfg != (kind, speed) {
            self.cfg = (kind, speed);
            self.chans.clear();
        }
        // channels see all of the audio
        if decode {
            for c in &mut self.chans {
                let mut out = String::new();
                c.demod.process(samples, &mut out);
                c.text.push_str(&out);
                if c.text.len() > KEEP_TEXT {
                    let mut cut = c.text.len() - KEEP_TEXT;
                    while !c.text.is_char_boundary(cut) {
                        cut += 1;
                    }
                    c.text.drain(..cut);
                }
            }
        }
        self.since_scan += 1;
        if self.since_scan < 4 {
            return;
        }
        self.since_scan = 0;
        let peaks = self.scanner.peaks(MAX_CHANNELS);
        let mut next: Vec<(f32, u32)> = vec![];
        for p in &peaks {
            if let Some(c) = self.chans.iter_mut().find(|c| (c.hz - p.hz).abs() < 30.0) {
                c.snr = p.snr;
                c.seen = now;
                c.best = (c.best * 0.995).max(p.snr);
                if p.snr > c.best - 10.0 {
                    c.hz += 0.3 * (p.hz - c.hz);
                    if (c.hz - c.tuned).abs() > 3.0 {
                        c.tuned = c.hz.round();
                        c.demod.set_freq(c.tuned);
                    }
                }
                continue;
            }
            // a new carrier must hold steady for a few scans before a decoder is started on it
            let n = self.cands.iter().find(|(f, _)| (f - p.hz).abs() < 5.0).map(|c| c.1 + 1).unwrap_or(1);
            if n >= 5 && decode && self.chans.len() < MAX_CHANNELS {
                let f = p.hz.round();
                self.chans.push(Channel { hz: p.hz, snr: p.snr, best: p.snr, text: String::new(), demod: psk31::make_demod(kind, speed, f), tuned: f, seen: now });
            } else {
                next.push((p.hz, n));
            }
        }
        self.cands = next;
        // two decoders closer than a PSK signal is wide are on the same signal: keep the stronger
        self.chans.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
        let mut i = 1;
        while i < self.chans.len() {
            if self.chans[i].hz - self.chans[i - 1].hz < 30.0 {
                let drop = if self.chans[i].snr > self.chans[i - 1].snr { i - 1 } else { i };
                self.chans.remove(drop);
            } else {
                i += 1;
            }
        }
        self.chans.retain(|c| now.duration_since(c.seen) < Duration::from_secs(12));
        self.chans.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::RATE;
    use crate::waterfall::Waterfall;

    fn noise(n: usize, amp: f32, seed: &mut u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((*seed >> 8) as f32 / (1 << 24) as f32 - 0.5) * 2.0 * amp
            })
            .collect()
    }

    /// Run audio through a real waterfall and the browser, in chunks like the app does.
    fn run(audio: &[f32], kind: u8, speed: u32) -> Browser {
        let mut wf = Waterfall::new();
        let mut b = Browser::new();
        let mut t = Instant::now();
        for chunk in audio.chunks(240) {
            wf.feed(chunk, -100.0, -30.0);
            t += Duration::from_millis(30);
            b.update(&wf.last_row_db, chunk, true, kind, speed, t);
        }
        b
    }

    #[test]
    fn finds_carriers_on_noise() {
        let mut seed = 5;
        let secs = 12;
        let mut x = noise(8000 * secs, 0.02, &mut seed);
        for (f, a) in [(900.0f32, 0.08f32), (1500.0, 0.05), (2100.0, 0.1)] {
            for (i, s) in x.iter_mut().enumerate() {
                *s += a * (crate::dsp::TAU * f * i as f32 / RATE).sin();
            }
        }
        let b = run(&x, 0, 1);
        let peaks = b.scanner.peaks(8);
        assert_eq!(peaks.len(), 3, "{peaks:?}");
        for (p, want) in peaks.iter().zip([900.0, 1500.0, 2100.0]) {
            assert!((p.hz - want).abs() < 3.0, "{p:?} vs {want}");
            assert!(p.snr > 15.0);
        }
    }

    #[test]
    fn nothing_on_pure_noise() {
        let mut seed = 9;
        let x = noise(8000 * 10, 0.05, &mut seed);
        let b = run(&x, 0, 1);
        assert!(b.scanner.peaks(8).is_empty());
        assert!(b.chans.is_empty());
    }

    #[test]
    fn decodes_two_psk_signals_at_once() {
        let mut seed = 11;
        let a = psk31::Modulator::new(1, 1000.0).transmit_text(&"CQ CQ DE W1AW W1AW K ".repeat(4), 0.2);
        let c = psk31::Modulator::new(1, 1650.0).transmit_text(&"TEST DE K1ABC K1ABC ".repeat(4), 0.2);
        let n = a.len().max(c.len()) + 16000;
        let noise = noise(n, 0.01, &mut seed);
        let x: Vec<f32> = (0..n).map(|i| noise[i] + a.get(i).copied().unwrap_or(0.0) + c.get(i).copied().unwrap_or(0.0)).collect();
        let b = run(&x[..8000 * 22], 0, 1);
        let find = |hz: f32| b.chans.iter().find(|c| (c.hz - hz).abs() < 10.0).unwrap_or_else(|| panic!("no channel near {hz}: {:?}", b.chans.iter().map(|c| c.hz).collect::<Vec<_>>()));
        assert!(find(1000.0).text.contains("DE W1AW"), "got {:?}", find(1000.0).text);
        assert!(find(1650.0).text.contains("DE K1ABC"), "got {:?}", find(1650.0).text);
    }

    #[test]
    fn changing_speed_resets_channels() {
        let mut seed = 3;
        let mut x = noise(8000 * 6, 0.02, &mut seed);
        for (i, s) in x.iter_mut().enumerate() {
            *s += 0.1 * (crate::dsp::TAU * 1200.0 * i as f32 / RATE).sin();
        }
        let mut b = run(&x, 0, 1);
        assert!(!b.chans.is_empty());
        let row = vec![-120.0; BINS];
        b.update(&row, &[], true, 0, 2, Instant::now());
        assert!(b.chans.is_empty());
    }
}

