//! Signal browser: finds the signals on the waterfall and, for the PSK family, decodes several of them at once.
//!
//! The scanner smooths the waterfall's power spectrum and picks out peaks that stand well above the noise floor.
//! Each peak gets its own PSK demodulator, so you can read every conversation in the passband and click one to tune.

use crate::cw;
use crate::rtty;
use crate::psk31::{self, Demodulator};
use crate::waterfall::{BINS, FFT_N, MAX_HZ};
use std::time::{Duration, Instant};

const BIN_HZ: f32 = crate::dsp::RATE / FFT_N as f32;
const MAX_CHANNELS: usize = 8;
/// Default squelch: a carrier must stand this many dB above the noise right around it to be listed.
pub const DEFAULT_SQUELCH_DB: f32 = 10.0;
const KEEP_TEXT: usize = 600;

/// What to run on each carrier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decode {
    /// list the carriers only
    Off,
    /// PSK family: (kind, speed)
    Psk(u8, u32),
    /// CW at roughly this many words per minute to start with
    Cw(u32),
    /// RTTY with this baud and shift: a signal is a pair of tones one shift apart
    Rtty(rtty::Config),
}

impl Decode {
    /// (bins either side a carrier must be the strongest in, Hz inside which two peaks are one signal)
    fn spacing(self) -> (usize, f32) {
        match self {
            // a PSK31 signal is about 60 Hz wide and an idling carrier shows two lobes
            Decode::Psk(..) | Decode::Off => (8, 40.0),
            // CW signals are narrow and sit close together
            Decode::Cw(_) => (3, 20.0),
            // each RTTY tone is narrow, and the pair is only ~170 Hz apart
            Decode::Rtty(_) => (4, 20.0),
        }
    }
}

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
    /// squelch: dB above the local noise floor a carrier needs to be listed
    pub min_snr: f32,
    /// the last couple of seconds of raw rows, to compare how two frequencies are keyed
    hist: std::collections::VecDeque<Vec<f32>>,
}

impl Scanner {
    pub fn new() -> Self {
        Self { avg: vec![-120.0; BINS], primed: false, min_snr: DEFAULT_SQUELCH_DB, hist: Default::default() }
    }

    /// Fold in the newest waterfall row (power per bin, dB).
    pub fn feed(&mut self, row_db: &[f32]) {
        self.hist.push_back(row_db[..BINS].to_vec());
        if self.hist.len() > 80 {
            self.hist.pop_front();
        }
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

    /// How alike two frequencies' levels have moved lately (-1..1). Two things keyed by the same hand, such as a
    /// signal and its harmonic, move together; two stations do not.
    fn keying_similarity(&self, a_hz: f32, b_hz: f32) -> f32 {
        let bin = |hz: f32| ((hz / BIN_HZ).round() as usize).clamp(1, BINS - 2);
        let (ba, bb) = (bin(a_hz), bin(b_hz));
        let series = |b: usize| -> Vec<f32> { self.hist.iter().map(|r| r[b - 1].max(r[b]).max(r[b + 1])).collect() };
        let (x, y) = (series(ba), series(bb));
        let n = x.len() as f32;
        if n < 20.0 {
            return 0.0;
        }
        let (mx, my) = (x.iter().sum::<f32>() / n, y.iter().sum::<f32>() / n);
        let (mut sxy, mut sxx, mut syy) = (0.0f32, 0.0f32, 0.0f32);
        for (a, b) in x.iter().zip(&y) {
            sxy += (a - mx) * (b - my);
            sxx += (a - mx) * (a - mx);
            syy += (b - my) * (b - my);
        }
        if sxx < 1.0 || syy < 1.0 {
            return 0.0; // one of them is not being keyed at all: no evidence they match
        }
        sxy / (sxx * syy).sqrt()
    }

    /// The noise level at every bin: the median of the spectrum within about 150 Hz either side. Real static is
    /// not flat (it tilts, and the radio's filters shape it), so a single floor for the whole passband would call
    /// the loud end of the noise a crowd of signals.
    fn local_floor(&self) -> Vec<f32> {
        const HALF: usize = 40;
        let mut out = vec![0.0; BINS];
        let mut win: Vec<f32> = Vec::with_capacity(2 * HALF / 2 + 2);
        for (i, o) in out.iter_mut().enumerate() {
            win.clear();
            let (a, b) = (i.saturating_sub(HALF), (i + HALF).min(BINS - 1));
            let mut j = a;
            while j <= b {
                win.push(self.avg[j]);
                j += 2;
            }
            win.sort_by(|x, y| x.partial_cmp(y).unwrap());
            *o = win[win.len() / 2];
        }
        out
    }

    /// Strongest carriers first.
    /// Signals as the decoder will see them. For RTTY each signal is two tones one shift apart, so the peaks are
    /// paired up and reported at the centre of the pair.
    pub fn peaks(&self, max: usize, how: Decode) -> Vec<Peak> {
        let Decode::Rtty(cfg) = how else { return self.raw_peaks(max, how) };
        let tones = self.raw_peaks(max * 2, how);
        let tol = (cfg.shift * 0.2).max(12.0);
        let mut pairs: Vec<(Peak, usize, usize)> = vec![];
        for i in 0..tones.len() {
            for j in i + 1..tones.len() {
                let (a, b) = (tones[i], tones[j]);
                if ((b.hz - a.hz) - cfg.shift).abs() <= tol && (a.snr - b.snr).abs() < 14.0 {
                    pairs.push((Peak { hz: (a.hz + b.hz) / 2.0, snr: a.snr.min(b.snr) }, i, j));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.snr.partial_cmp(&a.0.snr).unwrap());
        let mut used = vec![false; tones.len()];
        let mut out = vec![];
        for (p, i, j) in pairs {
            if !used[i] && !used[j] {
                used[i] = true;
                used[j] = true;
                out.push(p);
            }
        }
        out.truncate(max);
        out.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
        out
    }

    fn raw_peaks(&self, max: usize, how: Decode) -> Vec<Peak> {
        let (guard, merge_hz) = how.spacing();
        let floors = self.local_floor();
        let lo = (250.0 / BIN_HZ) as usize;
        let hi = ((MAX_HZ - 150.0) / BIN_HZ) as usize;
        let mut out = vec![];
        for i in lo.max(guard.max(6))..hi.min(BINS - guard.max(6)) {
            let v = self.avg[i];
            let floor = floors[i];
            if v - floor < self.min_snr {
                continue;
            }
            let is_max = (i - guard..=i + guard).all(|j| j == i || self.avg[j] < v || (self.avg[j] == v && j > i));
            if !is_max {
                continue;
            }
            // Power-weighted centre of the signal. A PSK carrier idling shows two lobes either side of its true
            // frequency, so the loudest bin alone can be 15 Hz off; the centroid lands on the carrier.
            let (mut sw, mut sx) = (0.0f32, 0.0f32);
            for j in i - guard.min(6)..=i + guard.min(6) {
                if self.avg[j] - floors[j] > 3.0 {
                    let w = 10f32.powf((self.avg[j] - floors[j]) / 10.0);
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
            if p.hz - last_hz < merge_hz && !merged.is_empty() {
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
        if matches!(how, Decode::Rtty(_)) {
            // keying sidebands of a strong tone, 40 to 90 Hz either side; the partner tone is 170 Hz away, so safe
            let all = out.clone();
            out.retain(|p| !all.iter().any(|q| q.snr > p.snr + 12.0 && (q.hz - p.hz).abs() < 110.0));
        }
        if matches!(how, Decode::Cw(_) | Decode::Psk(..)) {
            // A strong signal is distorted by the radio and the sound chain, which makes copies of it at exactly
            // twice and three times its frequency. Those are not stations.
            let all = out.clone();
            let this = &*self;
            out.retain(|p| {
                !all.iter().any(|q| {
                    q.snr > p.snr
                        && [2.0f32, 3.0, 4.0].iter().any(|k| (p.hz - k * q.hz).abs() < 6.0 + 0.05 * p.hz)
                        && this.keying_similarity(p.hz, q.hz) > 0.7
                })
            });
        }
        if matches!(how, Decode::Cw(_)) {
            // A strong keyed carrier throws key-click sidebands for 100 Hz either side. Anything that far below a
            // near neighbour is its skirt, and so is anything 24 dB down within 500 Hz: not a station.
            let all = out.clone();
            out.retain(|p| {
                !all.iter().any(|q| {
                    let d = (q.hz - p.hz).abs();
                    (q.snr > p.snr + 12.0 && d < 150.0) || (q.snr > p.snr + 24.0 && d < 500.0)
                })
            });
        }
        out.sort_by(|a, b| b.snr.partial_cmp(&a.snr).unwrap());
        out.truncate(max);
        out.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
        out
    }
}

enum Demod {
    Psk(Demodulator),
    Cw(cw::Demodulator),
    Rtty(rtty::Demodulator),
}

impl Demod {
    fn process(&mut self, samples: &[f32], out: &mut String) {
        match self {
            Demod::Psk(d) => d.process(samples, out),
            Demod::Cw(d) => d.process(samples, out),
            Demod::Rtty(d) => d.process(samples, out),
        }
    }
    fn set_freq(&mut self, f: f32) {
        match self {
            Demod::Psk(d) => d.set_freq(f),
            Demod::Cw(d) => d.set_freq(f),
            Demod::Rtty(d) => d.set_freq(f),
        }
    }
}

pub struct Channel {
    pub hz: f32,
    pub snr: f32,
    /// strongest level seen lately: a fading signal must not drag the decoder onto its skirts
    best: f32,
    pub text: String,
    demod: Demod,
    /// frequency the demodulator is currently set to
    tuned: f32,
    seen: Instant,
}

impl Channel {
    /// Best estimate of the carrier: where the decoder is set plus what its AFC has locked onto.
    pub fn freq(&self) -> f32 {
        match &self.demod {
            Demod::Psk(d) => self.tuned + d.afc_offset(),
            Demod::Cw(_) | Demod::Rtty(_) => self.tuned,
        }
    }

    /// Which polarity an RTTY channel settled on (None for other modes).
    pub fn reversed(&self) -> Option<bool> {
        match &self.demod {
            Demod::Rtty(d) => Some(d.reversed()),
            _ => None,
        }
    }

    /// Estimated sending speed, for CW channels.
    pub fn wpm(&self) -> Option<f32> {
        match &self.demod {
            Demod::Cw(d) => Some(d.wpm_est),
            _ => None,
        }
    }

    /// The last `n` characters, with line breaks shown as spaces.
    pub fn tail(&self, n: usize) -> String {
        let t: Vec<char> = self.text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
        t[t.len().saturating_sub(n)..].iter().collect::<String>().trim_start().to_string()
    }
}

pub struct Browser {
    /// squelch for the CW decoders, dB
    pub cw_squelch_db: f32,
    pub scanner: Scanner,
    pub chans: Vec<Channel>,
    /// what the channels were built for
    cfg: Decode,
    since_scan: usize,
    /// peaks seen in consecutive scans, not yet steady enough to start a decoder on: (Hz, scans)
    cands: Vec<(f32, u32)>,
}

impl Browser {
    pub fn new() -> Self {
        Self { cw_squelch_db: cw::DEFAULT_SQUELCH_DB, scanner: Scanner::new(), chans: vec![], cfg: Decode::Off, since_scan: 0, cands: vec![] }
    }

    /// Call every frame with the newest waterfall row and the audio that produced it.
    /// `how` chooses the per-signal decoder (they cost a little CPU), or `Off` to only list the carriers.
    pub fn update(&mut self, row_db: &[f32], samples: &[f32], how: Decode, now: Instant) {
        self.scanner.feed(row_db);
        for c in &mut self.chans {
            if let Demod::Cw(d) = &mut c.demod {
                d.squelch_db = self.cw_squelch_db;
            }
        }
        let decode = how != Decode::Off;
        if self.cfg != how {
            self.cfg = how;
            self.chans.clear();
            self.cands.clear();
        }
        let (_, merge_hz) = how.spacing();
        let reach = if matches!(how, Decode::Rtty(_)) { 25.0 } else { merge_hz * 0.75 }; // a peak this close to a decoder belongs to it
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
        let peaks = self.scanner.peaks(MAX_CHANNELS, how);
        let mut next: Vec<(f32, u32)> = vec![];
        for p in &peaks {
            if let Some(c) = self.chans.iter_mut().find(|c| (c.hz - p.hz).abs() < reach) {
                c.snr = p.snr;
                c.seen = now;
                c.best = (c.best * 0.995).max(p.snr);
                if p.snr > c.best - 10.0 {
                    c.hz += 0.3 * (p.hz - c.hz);
                    if (c.hz - c.tuned).abs() > if matches!(how, Decode::Psk(..)) { 3.0 } else { 2.0 } {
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
                let demod = match how {
                    Decode::Psk(kind, speed) => Demod::Psk(psk31::make_demod(kind, speed, f)),
                    Decode::Cw(wpm) => {
                        let mut d = cw::Demodulator::new(wpm, f);
                        d.squelch_db = self.cw_squelch_db;
                        Demod::Cw(d)
                    }
                    Decode::Rtty(cfg) => Demod::Rtty(rtty::Demodulator::new(rtty::Config { auto: true, ..cfg }, f)),
                    Decode::Off => unreachable!(),
                };
                self.chans.push(Channel { hz: p.hz, snr: p.snr, best: p.snr, text: String::new(), demod, tuned: f, seen: now });
            } else {
                next.push((p.hz, n));
            }
        }
        self.cands = next;
        // two decoders closer than a PSK signal is wide are on the same signal: keep the stronger
        self.chans.sort_by(|a, b| a.hz.partial_cmp(&b.hz).unwrap());
        let mut i = 1;
        while i < self.chans.len() {
            if self.chans[i].hz - self.chans[i - 1].hz < reach {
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
    fn run(audio: &[f32], how: Decode) -> Browser {
        let mut wf = Waterfall::new();
        let mut b = Browser::new();
        let mut t = Instant::now();
        for chunk in audio.chunks(240) {
            wf.feed(chunk, -100.0, -30.0);
            t += Duration::from_millis(30);
            b.update(&wf.last_row_db, chunk, how, t);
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
        let b = run(&x, Decode::Psk(0, 1));
        let peaks = b.scanner.peaks(8, Decode::Psk(0, 1));
        assert_eq!(peaks.len(), 3, "{peaks:?}");
        for (p, want) in peaks.iter().zip([900.0, 1500.0, 2100.0]) {
            assert!((p.hz - want).abs() < 3.0, "{p:?} vs {want}");
            assert!(p.snr > 15.0);
        }
    }


    /// Radio-like static: gaussian noise tilted towards the low end, with gain pumping and crashes.
    fn static_noise(secs: usize, tilt: f32, seed: &mut u32) -> Vec<f32> {
        let mut rnd = |seed: &mut u32| {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let (mut lp, mut hi) = (0.0f32, 0.0f32);
        (0..secs * 8000)
            .map(|i| {
                let g: f32 = (0..4).map(|_| rnd(seed)).sum();
                lp += 0.03 * (g - lp);
                hi += 0.6 * (g - hi); // rolls off the top
                let t = i as f32 / 8000.0;
                let mut x = (hi + tilt * lp * 6.0) * (1.0 + 0.5 * (t * 0.9).sin());
                if (i % 24000) < 200 && (i / 24000) % 2 == 0 {
                    x += 5.0 * rnd(seed);
                }
                x * 0.03
            })
            .collect()
    }

    /// (most channels at once, characters of junk on screen at the end)
    fn junk(how: Decode, tilt: f32, seed0: u32) -> (usize, usize) {
        let mut seed = seed0;
        let x = static_noise(40, tilt, &mut seed);
        let mut wf = Waterfall::new();
        let mut b = Browser::new();
        let mut t = Instant::now();
        let (mut most, mut chars) = (0, 0);
        for (k, chunk) in x.chunks(240).enumerate() {
            wf.feed(chunk, -100.0, -30.0);
            t += Duration::from_millis(30);
            b.update(&wf.last_row_db, chunk, how, t);
            most = most.max(b.chans.len());
            if k % 33 == 0 {
                chars = chars.max(b.chans.iter().map(|c| c.text.chars().filter(|c| !c.is_whitespace()).count()).sum());
            }
        }
        (most, chars)
    }

    #[test]
    fn static_makes_no_signals() {
        for how in [Decode::Cw(20), Decode::Psk(0, 1)] {
            for tilt in [0.0f32, 1.0, 3.0] {
                for seed in [3u32, 17, 99, 1234] {
                    let (most, chars) = junk(how, tilt, seed);
                    assert!(most == 0 && chars == 0, "{how:?} tilt {tilt} seed {seed}: {most} channels, {chars} characters");
                }
            }
        }
    }

    #[test]
    fn nothing_on_pure_noise() {
        let mut seed = 9;
        let x = noise(8000 * 10, 0.05, &mut seed);
        let b = run(&x, Decode::Psk(0, 1));
        assert!(b.scanner.peaks(8, Decode::Psk(0, 1)).is_empty());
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
        let b = run(&x[..8000 * 22], Decode::Psk(0, 1));
        let find = |hz: f32| b.chans.iter().find(|c| (c.hz - hz).abs() < 10.0).unwrap_or_else(|| panic!("no channel near {hz}: {:?}", b.chans.iter().map(|c| c.hz).collect::<Vec<_>>()));
        assert!(find(1000.0).text.contains("DE W1AW"), "got {:?}", find(1000.0).text);
        assert!(find(1650.0).text.contains("DE K1ABC"), "got {:?}", find(1650.0).text);
    }

    #[test]
    fn decodes_two_cw_signals_at_once() {
        let mut seed = 21;
        let a = cw::Modulator::new(18, 700.0).transmit_text(&"CQ CQ DE W1AW W1AW K ".repeat(5), 0.2);
        let c = cw::Modulator::new(25, 900.0).transmit_text(&"TEST DE K1ABC K1ABC ".repeat(6), 0.2);
        let n = a.len().max(c.len()) + 8000;
        let noise = noise(n, 0.01, &mut seed);
        let x: Vec<f32> = (0..n).map(|i| noise[i] + a.get(i).copied().unwrap_or(0.0) + c.get(i).copied().unwrap_or(0.0)).collect();
        let cut = (x.len() as f32 * 0.9) as usize;
        let b = run(&x[..cut], Decode::Cw(20));
        let find = |hz: f32| b.chans.iter().find(|c| (c.hz - hz).abs() < 10.0).unwrap_or_else(|| panic!("no channel near {hz}: {:?}", b.chans.iter().map(|c| c.hz).collect::<Vec<_>>()));
        assert!(find(700.0).text.contains("W1AW"), "got {:?}", find(700.0).text);
        assert!(find(900.0).text.contains("K1ABC"), "got {:?}", find(900.0).text);
        assert!(find(900.0).wpm().is_some());
    }


    #[test]
    fn decodes_crowded_cw_band() {
        // stations 300 Hz apart: each one is inside the neighbours' reference channels
        let mut seed = 41;
        let msgs = ["CQ CQ DE W1AW W1AW K ", "TEST DE K1ABC K1ABC ", "QRZ DE N2XYZ N2XYZ "];
        let sigs: Vec<Vec<f32>> = [(600.0f32, 13u32), (900.0, 20), (1200.0, 28)]
            .iter()
            .zip(msgs)
            .map(|(&(hz, wpm), m)| cw::Modulator::new(wpm, hz).transmit_text(&m.repeat(8), 0.2))
            .collect();
        let n = sigs.iter().map(|v| v.len()).max().unwrap() + 8000;
        let noise = noise(n, 0.01, &mut seed);
        let x: Vec<f32> = (0..n).map(|i| noise[i] + sigs.iter().map(|v| v.get(i).copied().unwrap_or(0.0)).sum::<f32>()).collect();
        let shortest = sigs.iter().map(|v| v.len()).min().unwrap();
        let b = run(&x[..(shortest as f32 * 0.9) as usize], Decode::Cw(20));
        for (hz, want) in [(600.0f32, "W1AW"), (900.0, "K1ABC"), (1200.0, "N2XYZ")] {
            let c = b.chans.iter().find(|c| (c.hz - hz).abs() < 10.0).unwrap_or_else(|| panic!("no channel near {hz}: {:?} peaks {:?}", b.chans.iter().map(|c| (c.hz, c.snr)).collect::<Vec<_>>(), b.scanner.peaks(8, Decode::Cw(20))));
            assert!(c.text.contains(want), "{hz} Hz: {:?}", c.text);
        }
        assert_eq!(b.chans.len(), 3, "{:?}", b.chans.iter().map(|c| (c.hz, c.snr)).collect::<Vec<_>>());
    }


    #[test]
    fn harmonics_are_not_stations() {
        let mut seed = 77;
        let sig = cw::Modulator::new(20, 660.0).transmit_text(&"CQ CQ DE W1AW W1AW K ".repeat(6), 0.3);
        let n = sig.len() + 8000;
        let noise = noise(n, 0.01, &mut seed);
        // clip the signal like an overdriven audio chain: this puts copies at 2x and 3x the tone
        let x: Vec<f32> = (0..n).map(|i| (noise[i] + sig.get(i).copied().unwrap_or(0.0) * 3.0).clamp(-0.4, 0.4)).collect();
        let b = run(&x[..(sig.len() as f32 * 0.9) as usize], Decode::Cw(20));
        let hz: Vec<f32> = b.chans.iter().map(|c| c.hz).collect();
        assert_eq!(hz.len(), 1, "channels {:?}", b.chans.iter().map(|c| (c.hz, c.snr)).collect::<Vec<_>>());
        assert!((hz[0] - 660.0).abs() < 5.0);
    }

    #[test]
    fn decodes_two_rtty_signals_at_once() {
        let mut seed = 31;
        let normal = rtty::Config { auto: false, ..rtty::Config::default() };
        let reversed = rtty::Config { reverse: true, auto: false, ..rtty::Config::default() };
        let a = rtty::Modulator::new(normal, 1000.0).transmit_text(&"CQ CQ DE W1AW W1AW K ".repeat(3), 0.2);
        let c = rtty::Modulator::new(reversed, 1700.0).transmit_text(&"RYRY TEST DE K1ABC K1ABC ".repeat(3), 0.2);
        let n = a.len().max(c.len()) + 8000;
        let noise = noise(n, 0.01, &mut seed);
        let x: Vec<f32> = (0..n).map(|i| noise[i] + a.get(i).copied().unwrap_or(0.0) + c.get(i).copied().unwrap_or(0.0)).collect();
        let cut = (x.len() as f32 * 0.93) as usize;
        let b = run(&x[..cut], Decode::Rtty(rtty::Config::default()));
        let find = |hz: f32| b.chans.iter().find(|c| (c.hz - hz).abs() < 15.0).unwrap_or_else(|| panic!("no channel near {hz}: {:?}", b.chans.iter().map(|c| c.hz).collect::<Vec<_>>()));
        assert!(find(1000.0).text.contains("DE W1AW"), "got {:?}", find(1000.0).text);
        assert!(find(1700.0).text.contains("DE K1ABC"), "got {:?}", find(1700.0).text);
        assert_eq!(find(1000.0).reversed(), Some(false));
        assert_eq!(find(1700.0).reversed(), Some(true));
        assert_eq!(b.chans.len(), 2, "each signal is one channel, not one per tone: {:?}", b.chans.iter().map(|c| (c.hz, c.snr)).collect::<Vec<_>>());
    }

    #[test]
    fn changing_speed_resets_channels() {
        let mut seed = 3;
        let mut x = noise(8000 * 6, 0.02, &mut seed);
        for (i, s) in x.iter_mut().enumerate() {
            *s += 0.1 * (crate::dsp::TAU * 1200.0 * i as f32 / RATE).sin();
        }
        let mut b = run(&x, Decode::Psk(0, 1));
        assert!(!b.chans.is_empty());
        let row = vec![-120.0; BINS];
        b.update(&row, &[], Decode::Psk(0, 2), Instant::now());
        assert!(b.chans.is_empty());
    }
}


#[cfg(test)]
mod wavcheck {
    use super::*;
    use crate::waterfall::Waterfall;

    /// `DIGIRS_WAV=path DIGIRS_HOW=cw|psk cargo test browser::wavcheck -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wav_file() {
        let Ok(path) = std::env::var("DIGIRS_WAV") else { return };
        let b = std::fs::read(path).unwrap();
        let x: Vec<f32> = b[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        let how = match std::env::var("DIGIRS_HOW").as_deref() {
            Ok("psk") => Decode::Psk(0, 1),
            Ok("rtty") => Decode::Rtty(rtty::Config::default()),
            _ => Decode::Cw(20),
        };
        let mut wf = Waterfall::new();
        let mut br = Browser::new();
        let mut t = Instant::now();
        for (n, chunk) in x.chunks(240).enumerate() {
            wf.feed(chunk, -100.0, -30.0);
            t += Duration::from_millis(30);
            br.update(&wf.last_row_db, chunk, how, t);
            if n % 200 == 0 {
                eprintln!("{:>5.1}s  {:?}", n as f32 * 0.03, br.chans.iter().map(|c| (c.hz as i32, c.snr as i32)).collect::<Vec<_>>());
            }
        }
        for c in &br.chans {
            eprintln!("--- {:.0} Hz  {:.0} dB  {:?} wpm\n{}", c.freq(), c.snr, c.wpm(), c.text);
        }
    }
}
