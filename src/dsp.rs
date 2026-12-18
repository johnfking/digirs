//! Shared DSP helpers. All modems run at a fixed internal rate of 8 kHz.

pub const RATE: f32 = 8000.0;
pub const TAU: f32 = std::f32::consts::TAU;

/// Area-averaging resampler (cheap anti-alias) from an arbitrary rate down to RATE.
pub struct Downsampler {
    step: f32,
    t: f32,
    sum: f32,
    n: u32,
}

impl Downsampler {
    pub fn new(in_rate: f32) -> Self {
        Self { step: RATE / in_rate, t: 0.0, sum: 0.0, n: 0 }
    }

    pub fn push(&mut self, x: f32, out: &mut Vec<f32>) {
        self.sum += x;
        self.n += 1;
        self.t += self.step;
        if self.t >= 1.0 {
            self.t -= 1.0;
            out.push(self.sum / self.n as f32);
            self.sum = 0.0;
            self.n = 0;
        }
    }
}

/// Linear-interpolating upsampler used on the TX path (RATE -> device rate).
pub struct Upsampler {
    step: f32, // source samples consumed per output sample
    pos: f32,
    prev: f32,
    next: f32,
}

impl Upsampler {
    pub fn new(out_rate: f32) -> Self {
        Self { step: RATE / out_rate, pos: 1.0, prev: 0.0, next: 0.0 }
    }

    /// Produce one output sample, pulling source samples through `src` as required.
    /// Returns None when the source ran dry.
    pub fn next(&mut self, src: &mut impl FnMut() -> Option<f32>) -> Option<f32> {
        while self.pos >= 1.0 {
            self.pos -= 1.0;
            self.prev = self.next;
            self.next = src()?;
        }
        let y = self.prev + (self.next - self.prev) * self.pos;
        self.pos += self.step;
        Some(y)
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct C32 {
    pub re: f32,
    pub im: f32,
}

impl C32 {
    pub fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }
    pub fn mag(self) -> f32 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
    pub fn mul_conj(self, o: C32) -> C32 {
        // self * conj(o)
        C32::new(self.re * o.re + self.im * o.im, self.im * o.re - self.re * o.im)
    }
    pub fn arg(self) -> f32 {
        self.im.atan2(self.re)
    }
}
