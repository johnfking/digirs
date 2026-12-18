//! Receiver front end shared by DominoEX and THOR: 18 equally spaced tones, one tone per symbol.
//!
//! A sliding DFT over exactly one symbol gives the tone magnitudes at every sample; symbol timing is
//! the phase at which the strongest tone is largest (it is smallest while two tones share the window).

use crate::dsp::RATE;

pub const NUMTONES: usize = 18;

pub struct Front {
    ntones: usize,
    n: usize,
    basetone: usize,
    mix_phase: f64,
    ring: Vec<(f64, f64)>,
    ring_pos: usize,
    twiddle: Vec<(f64, f64)>,
    /// per-bin rotation across a whole window (1 unless the bin is not a whole number)
    wrap: Vec<(f64, f64)>,
    bins: Vec<(f64, f64)>,
    sync_avg: Vec<f32>,
    best: usize,
    pos: usize,
    quality: f32,
    locked: bool,
    since_lock: usize,
}

/// One received symbol.
pub struct Tick<'a> {
    /// strongest tone, 0..NUMTONES
    pub tone: usize,
    /// tone magnitudes
    pub mags: &'a [f64],
    /// signal present
    pub locked: bool,
    /// true on the first symbol after the signal appeared
    pub new_lock: bool,
}

impl Front {
    /// `symlen` samples per symbol; tones are `spaced` FFT bins apart.
    pub fn new(symlen: usize, spaced: usize) -> Self {
        Self::with_tones(symlen, spaced as f64, NUMTONES)
    }

    /// `spaced` is the distance between tones in FFT bins of the symbol window (it need not be a whole number).
    pub fn with_tones(symlen: usize, spaced: f64, ntones: usize) -> Self {
        let basetone = ((1000.0 * symlen as f32 / RATE).round() as usize).max(2);
        let twiddle = (0..ntones)
            .map(|k| {
                let a = std::f64::consts::TAU * (basetone as f64 + k as f64 * spaced) / symlen as f64;
                (a.cos(), a.sin())
            })
            .collect();
        let wrap = (0..ntones)
            .map(|k| {
                let a = std::f64::consts::TAU * (basetone as f64 + k as f64 * spaced);
                (a.cos(), a.sin())
            })
            .collect();
        Self {
            ntones,
            wrap,
            n: symlen,
            basetone,
            mix_phase: 0.0,
            ring: vec![(0.0, 0.0); symlen],
            ring_pos: 0,
            twiddle,
            bins: vec![(0.0, 0.0); ntones],
            sync_avg: vec![0.0; symlen],
            best: 0,
            pos: 0,
            quality: 0.0,
            locked: false,
            since_lock: 0,
        }
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub fn quality(&self) -> f32 {
        self.quality
    }

    /// `f0` is the audio frequency of tone 0, `tone_spacing` the spacing between tones in Hz.
    pub fn process(&mut self, samples: &[f32], f0: f64, mut sink: impl FnMut(Tick)) {
        let n = self.n;
        let bin_hz = RATE as f64 / n as f64;
        let w = std::f64::consts::TAU * (f0 - self.basetone as f64 * bin_hz) / RATE as f64;
        for &x in samples {
            let z = (x as f64 * self.mix_phase.cos(), -(x as f64) * self.mix_phase.sin());
            self.mix_phase += w;
            if self.mix_phase > std::f64::consts::TAU {
                self.mix_phase -= std::f64::consts::TAU;
            } else if self.mix_phase < 0.0 {
                self.mix_phase += std::f64::consts::TAU;
            }
            let old = self.ring[self.ring_pos];
            self.ring[self.ring_pos] = z;
            self.ring_pos = (self.ring_pos + 1) % n;

            let mut mx = 0.0f64;
            for ((b, &(wr, wi)), &(cr, ci)) in self.bins.iter_mut().zip(&self.twiddle).zip(&self.wrap) {
                let (ar, ai) = (b.0 + z.0 - (old.0 * cr - old.1 * ci), b.1 + z.1 - (old.0 * ci + old.1 * cr));
                *b = (ar * wr - ai * wi, ar * wi + ai * wr);
                mx = mx.max(b.0 * b.0 + b.1 * b.1);
            }
            // learn timing quickly right after a signal appears, slowly once it is established
            let alpha = if self.since_lock < 40 { 0.25 } else { 0.03 };
            let a = &mut self.sync_avg[self.pos];
            *a += alpha * (mx.sqrt() as f32 - *a);

            if self.pos == self.best {
                self.symbol(&mut sink);
                self.pick_timing();
            }
            self.pos = (self.pos + 1) % n;
        }
    }

    fn pick_timing(&mut self) {
        let n = self.sync_avg.len();
        let width = (n / 100).clamp(2, 12);
        let smooth = |p: usize| -> f32 {
            let mut t = 0.0;
            for d in 0..=2 * width {
                t += self.sync_avg[(p + n + d - width) % n];
            }
            t
        };
        // while the signal is new, simply follow the strongest phase; later require a clear win to move
        let margin = if self.since_lock < 60 { 1.0 } else { 1.03 };
        let mut best = self.best;
        let mut bv = smooth(best);
        // step by a few samples: the peak is broad, and this keeps the search cheap for long symbols
        let step = (n / 1024).max(1);
        let mut p = 0;
        while p < n {
            let v = smooth(p);
            if v > bv * margin {
                best = p;
                bv = v;
            }
            p += step;
        }
        self.best = best;
    }

    fn symbol(&mut self, sink: &mut impl FnMut(Tick)) {
        let mags: Vec<f64> = self.bins.iter().map(|b| (b.0 * b.0 + b.1 * b.1).sqrt()).collect();
        let sum: f64 = mags.iter().sum::<f64>().max(1e-12);
        let avg = sum / self.ntones as f64;
        let (mut tone, mut mx) = (0usize, 0.0f64);
        for (i, &m) in mags.iter().enumerate() {
            if m > mx {
                mx = m;
                tone = i;
            }
        }
        let q = (((mx / avg) - 1.0) / (self.ntones as f64 - 1.0)) as f32;
        self.quality += 0.15 * (q - self.quality);
        let mut new_lock = false;
        if !self.locked && self.quality > 0.3 {
            self.locked = true;
            new_lock = true;
            self.since_lock = 0;
            self.sync_avg.iter_mut().for_each(|v| *v = 0.0);
        } else if self.locked && self.quality < 0.18 {
            self.locked = false;
        }
        if self.locked {
            self.since_lock += 1;
        }
        sink(Tick { tone, mags: &mags, locked: self.locked, new_lock });
    }
}
