//! Forward error correction shared by the MFSK-family modes: a rate-1/2 convolutional encoder, a soft
//! Viterbi decoder, and the diagonal interleaver used by MFSK and THOR (after Fldigi, GPL).

pub fn parity(x: u32) -> u32 {
    x.count_ones() & 1
}

/// NASA K=7 polynomials
pub const K7: (usize, u32, u32) = (7, 0x6d, 0x4f);
/// K=15 polynomials (octal 044735 and 063057), used by the fast THOR modes
pub const K15: (usize, u32, u32) = (15, 0o44735, 0o63057);

fn output_table(k: usize, p1: u32, p2: u32) -> Vec<u8> {
    (0..1u32 << k).map(|i| (parity(p1 & i) | (parity(p2 & i) << 1)) as u8).collect()
}

pub struct Encoder {
    shreg: u32,
    mask: u32,
    out: Vec<u8>,
}

impl Encoder {
    pub fn new((k, p1, p2): (usize, u32, u32)) -> Self {
        Self { shreg: 0, mask: (1 << k) - 1, out: output_table(k, p1, p2) }
    }

    /// Returns two coded bits: bit 0 from the first polynomial, bit 1 from the second.
    pub fn encode(&mut self, bit: bool) -> u32 {
        self.shreg = (self.shreg << 1) | bit as u32;
        self.out[(self.shreg & self.mask) as usize] as u32
    }
}

pub struct Interleaver {
    size: usize,
    depth: usize,
    fwd: bool,
    table: Vec<u8>,
}

impl Interleaver {
    pub fn new(size: usize, depth: usize, fwd: bool) -> Self {
        let fill = if fwd { 0 } else { 128 };
        Self { size, depth, fwd, table: vec![fill; size * size * depth] }
    }

    pub fn symbols(&mut self, syms: &mut [u8]) {
        let n = self.size;
        for k in 0..self.depth {
            let base = n * n * k;
            for i in 0..n {
                let row = base + n * i;
                for j in 0..n - 1 {
                    self.table[row + j] = self.table[row + j + 1];
                }
                self.table[row + n - 1] = syms[i];
            }
            for i in 0..n {
                let row = base + n * i;
                syms[i] = if self.fwd { self.table[row + n - i - 1] } else { self.table[row + i] };
            }
        }
    }

    /// Forget everything in flight (receive side: back to "no information").
    pub fn reset(&mut self) {
        let fill = if self.fwd { 0 } else { 128 };
        self.table.iter_mut().for_each(|v| *v = fill);
    }

    pub fn bits(&mut self, v: u32) -> u32 {
        let n = self.size;
        let mut syms: Vec<u8> = (0..n).map(|i| ((v >> (n - i - 1)) & 1) as u8).collect();
        self.symbols(&mut syms);
        syms.iter().fold(0, |acc, &b| (acc << 1) | b as u32)
    }
}

pub struct Viterbi {
    nstates: usize,
    path: usize,
    trace: usize,
    output: Vec<u8>,
    metrics: Vec<i32>, // path x nstates
    hist: Vec<u32>,
    ptr: usize,
}

impl Viterbi {
    pub fn new((k, p1, p2): (usize, u32, u32), trace: usize) -> Self {
        let nstates = 1 << (k - 1);
        let path = (trace + 16).next_power_of_two();
        Self {
            nstates,
            path,
            trace,
            output: output_table(k, p1, p2),
            metrics: vec![0; path * nstates],
            hist: vec![0; path * nstates],
            ptr: 0,
        }
    }

    pub fn reset(&mut self) {
        self.metrics.iter_mut().for_each(|v| *v = 0);
        self.hist.iter_mut().for_each(|v| *v = 0);
        self.ptr = 0;
    }

    /// Feed one pair of soft symbols (128 = unknown, above 128 leans to 1). Returns the decoded bit,
    /// delayed by the traceback depth, and the growth of the best path metric.
    pub fn decode(&mut self, sym: [u8; 2]) -> (bool, i32) {
        let m = |bit: bool, s: u8| -> i32 { if bit { s as i32 - 128 } else { 128 - s as i32 } };
        let mut met = [0i32; 4];
        for (o, slot) in met.iter_mut().enumerate() {
            *slot = m(o & 2 != 0, sym[1]) + m(o & 1 != 0, sym[0]);
        }
        let ns = self.nstates;
        let cur = self.ptr;
        let prev = (cur + self.path - 1) % self.path;
        let mut best = i32::MIN;
        for n in 0..ns {
            let (s0, s1) = (n, n + ns);
            let (p0, p1) = (s0 >> 1, s1 >> 1);
            let m0 = self.metrics[prev * ns + p0] + met[self.output[s0] as usize];
            let m1 = self.metrics[prev * ns + p1] + met[self.output[s1] as usize];
            let (mv, from) = if m0 > m1 { (m0, p0) } else { (m1, p1) };
            self.metrics[cur * ns + n] = mv;
            self.hist[cur * ns + n] = from as u32;
            best = best.max(mv);
        }
        let mut state = 0usize;
        for n in 0..ns {
            let v = &mut self.metrics[cur * ns + n];
            *v -= best; // keep the numbers small
            if *v == 0 {
                state = n;
            }
        }
        let mut p = cur;
        for _ in 0..self.trace {
            state = self.hist[p * ns + state] as usize;
            p = (p + self.path - 1) % self.path;
        }
        self.ptr = (cur + 1) % self.path;
        (state & 1 != 0, best)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(code: (usize, u32, u32), trace: usize) {
        let msg: Vec<bool> = (0..300).map(|i| (i * 7 + i / 3) % 5 < 2).collect();
        let mut enc = Encoder::new(code);
        let mut v = Viterbi::new(code, trace);
        let mut out = Vec::new();
        for (k, &b) in msg.iter().chain([false; 400].iter()).enumerate() {
            let o = enc.encode(b);
            let sym = [if o & 1 != 0 { 255 } else { 0 }, if o & 2 != 0 { 255 } else { 0 }];
            let (bit, _) = v.decode(sym);
            if k >= trace {
                out.push(bit);
            }
        }
        // bit k comes out `trace` steps late; compare what we have
        for i in 0..msg.len() - trace {
            assert_eq!(out[i], msg[i], "bit {i} (K={})", code.0);
        }
    }

    #[test]
    fn k7_roundtrip() {
        roundtrip(K7, 45);
    }

    #[test]
    fn k15_roundtrip() {
        roundtrip(K15, 180);
    }

    #[test]
    fn corrects_errors() {
        let mut enc = Encoder::new(K7);
        let mut v = Viterbi::new(K7, 45);
        let msg: Vec<bool> = (0..400).map(|i| (i * 13 + i / 7) % 3 == 0).collect();
        let mut out = Vec::new();
        for (k, &b) in msg.iter().chain([false; 100].iter()).enumerate() {
            let o = enc.encode(b);
            let mut sym = [if o & 1 != 0 { 255u8 } else { 0 }, if o & 2 != 0 { 255 } else { 0 }];
            if k % 11 == 5 {
                sym[0] = 255 - sym[0]; // flip a coded bit now and then
            }
            let (bit, _) = v.decode(sym);
            if k >= 45 {
                out.push(bit);
            }
        }
        for i in 0..300 {
            assert_eq!(out[i], msg[i], "bit {i} should have been corrected");
        }
    }
}
