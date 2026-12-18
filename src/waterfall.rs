//! FFT waterfall: 2048-point Hann-windowed FFT over the 8 kHz stream, 512-sample hop.

use eframe::egui::{Color32, ColorImage};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::sync::Arc;

pub const FFT_N: usize = 2048;
const HOP: usize = 512;
pub const MAX_HZ: f32 = 3000.0;
pub const BINS: usize = (MAX_HZ / (crate::dsp::RATE / FFT_N as f32)) as usize; // 768
pub const ROWS: usize = 320;

pub struct Waterfall {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<f32>,
    pixels: Vec<Color32>,
    lut: Vec<Color32>,
    pub last_row_db: Vec<f32>,
    pub dirty: bool,
}

fn gradient(stops: &[(f32, [u8; 3])], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = (t - t0) / (t1 - t0);
            let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * f) as u8;
            return Color32::from_rgb(l(c0[0], c1[0]), l(c0[1], c1[1]), l(c0[2], c1[2]));
        }
    }
    let c = stops.last().unwrap().1;
    Color32::from_rgb(c[0], c[1], c[2])
}

impl Waterfall {
    pub fn new() -> Self {
        let stops = [
            (0.00, [5, 7, 18]),
            (0.22, [14, 36, 110]),
            (0.45, [24, 150, 200]),
            (0.68, [120, 225, 150]),
            (0.84, [250, 215, 80]),
            (1.00, [255, 80, 60]),
        ];
        let lut = (0..256).map(|i| gradient(&stops, i as f32 / 255.0)).collect();
        let window = (0..FFT_N)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (FFT_N - 1) as f32).cos())
            .collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(FFT_N),
            window,
            buf: Vec::new(),
            pixels: vec![Color32::from_rgb(5, 7, 18); BINS * ROWS],
            lut,
            last_row_db: vec![-120.0; BINS],
            dirty: true,
        }
    }

    pub fn feed(&mut self, samples: &[f32], floor_db: f32, ceil_db: f32) {
        self.buf.extend_from_slice(samples);
        while self.buf.len() >= FFT_N {
            let mut data: Vec<Complex<f32>> =
                self.buf[..FFT_N].iter().zip(&self.window).map(|(&s, &w)| Complex::new(s * w, 0.0)).collect();
            self.fft.process(&mut data);
            // scroll down one row, write the new row at the top
            self.pixels.copy_within(0..BINS * (ROWS - 1), BINS);
            let norm = FFT_N as f32 / 4.0;
            for b in 0..BINS {
                let m = data[b].norm() / norm;
                let db = 20.0 * (m + 1e-9).log10();
                self.last_row_db[b] = db;
                let t = (db - floor_db) / (ceil_db - floor_db).max(1.0);
                self.pixels[b] = self.lut[(t.clamp(0.0, 1.0) * 255.0) as usize];
            }
            self.buf.drain(..HOP);
            self.dirty = true;
        }
    }

    pub fn image(&self) -> ColorImage {
        ColorImage { size: [BINS, ROWS], pixels: self.pixels.clone() }
    }

    /// Rough noise-floor / peak estimate from the latest row, for the Auto button.
    pub fn auto_range(&self) -> (f32, f32) {
        let mut v = self.last_row_db.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let floor = v[v.len() / 4] - 6.0;
        let ceil = (v[v.len() - 1] - 3.0).max(floor + 30.0);
        (floor, ceil)
    }
}
