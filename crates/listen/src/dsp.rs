//! Audio in, features out: an anti-aliased integer decimator and a chroma extractor.
//!
//! Everything here is plain arithmetic on owned buffers, so the live recorder and the
//! offline replay produce identical features from the same samples.

use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex};

/// Samples per analysis frame (about 170 ms at 24 kHz: enough resolution for bass notes).
pub const FRAME: usize = 4096;
/// Samples between frames (about 43 ms at 24 kHz).
pub const HOP: usize = 1024;
/// Frames quieter than this (dBFS) count as silence: their chroma is all zeros.
pub const SILENCE_DB: f32 = -55.0;
/// Lowest and highest frequencies that feed the chroma (A1 to about C8).
const F_MIN: f32 = 55.0;
const F_MAX: f32 = 4200.0;
/// Log compression applied to each pitch class before normalising.
const GAMMA: f32 = 1000.0;

/// One pitch-class profile, L2-normalised, or all zeros for silence.
pub type Chroma = [f32; 12];

/// One analysis frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub chroma: Chroma,
    /// Loudness of the latest hop, dBFS.
    pub db: f32,
    /// Samples fed before this frame was produced (its last sample's index + 1).
    pub end: u64,
}

/// The decimation factor for an input rate: the largest integer that keeps the output
/// at or above 22.05 kHz (48 kHz → 24 kHz, 44.1 kHz → 22.05 kHz, 96 kHz → 24 kHz).
pub fn factor_for(rate: u32) -> u32 {
    (rate / 22_050).max(1)
}

/// Low-pass FIR (windowed sinc) + keep every `factor`-th sample.
pub struct Decimator {
    factor: usize,
    taps: Vec<f32>,
    /// Ring of the last `taps.len()` input samples.
    hist: Vec<f32>,
    pos: usize,
    phase: usize,
}

impl Decimator {
    pub fn new(factor: u32) -> Self {
        let factor = factor.max(1) as usize;
        let taps = if factor == 1 {
            vec![1.0]
        } else {
            let n = 16 * factor + 1;
            let cutoff = 0.45 / factor as f32; // cycles per input sample
            let mid = (n / 2) as f32;
            let mut t: Vec<f32> = (0..n)
                .map(|i| {
                    let x = i as f32 - mid;
                    let sinc = if x == 0.0 {
                        2.0 * cutoff
                    } else {
                        (2.0 * std::f32::consts::PI * cutoff * x).sin() / (std::f32::consts::PI * x)
                    };
                    let w = 0.42
                        - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos()
                        + 0.08 * (4.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos();
                    sinc * w
                })
                .collect();
            let sum: f32 = t.iter().sum();
            for v in &mut t {
                *v /= sum;
            }
            t
        };
        let len = taps.len();
        Self {
            factor,
            taps,
            hist: vec![0.0; len],
            pos: 0,
            phase: 0,
        }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let n = self.taps.len();
        for &x in input {
            self.hist[self.pos] = x;
            self.pos = (self.pos + 1) % n;
            self.phase += 1;
            if self.phase == self.factor {
                self.phase = 0;
                // Oldest sample first: hist[pos], hist[pos+1], ...
                let mut acc = 0.0;
                for (k, tap) in self.taps.iter().enumerate() {
                    acc += tap * self.hist[(self.pos + k) % n];
                }
                out.push(acc);
            }
        }
    }
}

/// Turns a mono sample stream into [`Frame`]s every [`HOP`] samples.
pub struct Features {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// The last `FRAME` samples (oldest first), growing until full.
    buf: Vec<f32>,
    since_hop: usize,
    /// (FFT bin, pitch class) for every bin between F_MIN and F_MAX.
    bins: Vec<(usize, usize)>,
    input: Vec<f32>,
    spectrum: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    norm: f32,
    total: u64,
}

impl Features {
    pub fn new(sample_rate: u32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FRAME);
        let window: Vec<f32> = (0..FRAME)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FRAME as f32).cos())
            .collect();
        let norm = window.iter().sum::<f32>() / 2.0;
        let bin_hz = sample_rate as f32 / FRAME as f32;
        let bins = (1..FRAME / 2)
            .filter_map(|b| {
                let f = b as f32 * bin_hz;
                (F_MIN..=F_MAX).contains(&f).then(|| {
                    let midi = 69.0 + 12.0 * (f / 440.0).log2();
                    (b, (midi.round() as i64).rem_euclid(12) as usize)
                })
            })
            .collect();
        let input = fft.make_input_vec();
        let spectrum = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();
        Self {
            fft,
            window,
            buf: Vec::with_capacity(FRAME + HOP),
            since_hop: 0,
            bins,
            input,
            spectrum,
            scratch,
            norm,
            total: 0,
        }
    }

    /// Feed samples; each completed frame is appended to `out`.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<Frame>) {
        for &x in samples {
            self.buf.push(x);
            self.since_hop += 1;
            self.total += 1;
            if self.buf.len() > FRAME {
                // Keep the buffer bounded without shifting on every sample.
                if self.buf.len() >= FRAME + HOP {
                    self.buf.drain(..self.buf.len() - FRAME);
                }
            }
            if self.since_hop >= HOP && self.buf.len() >= FRAME {
                self.since_hop = 0;
                out.push(self.frame());
            }
        }
    }

    fn frame(&mut self) -> Frame {
        let start = self.buf.len() - FRAME;
        let win = &self.buf[start..];
        let hop = &win[FRAME - HOP..];
        let rms = (hop.iter().map(|v| v * v).sum::<f32>() / HOP as f32).sqrt();
        let db = 20.0 * rms.max(1e-9).log10();
        if db < SILENCE_DB {
            return Frame {
                chroma: [0.0; 12],
                db,
                end: self.total,
            };
        }
        for ((i, w), x) in self.input.iter_mut().zip(&self.window).zip(win) {
            *i = w * x;
        }
        if self
            .fft
            .process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch)
            .is_err()
        {
            return Frame {
                chroma: [0.0; 12],
                db,
                end: self.total,
            };
        }
        let mut energy = [0.0f32; 12];
        for &(b, pc) in &self.bins {
            energy[pc] += self.spectrum[b].norm_sqr();
        }
        let mut chroma = [0.0f32; 12];
        for (c, e) in chroma.iter_mut().zip(energy) {
            *c = (1.0 + GAMMA * e.sqrt() / self.norm).ln();
        }
        normalize(&mut chroma);
        Frame {
            chroma,
            db,
            end: self.total,
        }
    }
}

/// Scale to unit length (all zeros stays all zeros).
pub fn normalize(c: &mut Chroma) {
    let n = c.iter().map(|v| v * v).sum::<f32>().sqrt();
    if n > 1e-9 {
        for v in c.iter_mut() {
            *v /= n;
        }
    } else {
        *c = [0.0; 12];
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn tone(rate: u32, freqs: &[f32], secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                freqs
                    .iter()
                    .map(|f| (2.0 * std::f32::consts::PI * f * t).sin() * 0.2)
                    .sum()
            })
            .collect()
    }

    #[test]
    fn factors() {
        assert_eq!(factor_for(48_000), 2);
        assert_eq!(factor_for(44_100), 2);
        assert_eq!(factor_for(96_000), 4);
        assert_eq!(factor_for(22_050), 1);
        assert_eq!(factor_for(16_000), 1);
    }

    #[test]
    fn decimator_keeps_low_and_removes_high() {
        let mut d = Decimator::new(2);
        let mut low = Vec::new();
        d.push(&tone(48_000, &[440.0], 0.5), &mut low);
        assert_eq!(low.len(), 12_000);
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        assert!(rms(&low[1000..]) > 0.12, "440 Hz passes");
        let mut d = Decimator::new(2);
        let mut high = Vec::new();
        d.push(&tone(48_000, &[15_000.0], 0.5), &mut high);
        assert!(rms(&high[1000..]) < 0.01, "15 kHz is removed, not aliased");
    }

    #[test]
    fn c_major_chord_lights_c_e_g() {
        let rate = 24_000;
        let mut f = Features::new(rate);
        let mut frames = Vec::new();
        f.push(&tone(rate, &[261.63, 329.63, 392.0], 1.0), &mut frames);
        assert!(frames.len() > 15);
        let c = frames.last().unwrap().chroma;
        let mut idx: Vec<usize> = (0..12).collect();
        idx.sort_by(|a, b| c[*b].total_cmp(&c[*a]));
        let mut top = idx[..3].to_vec();
        top.sort_unstable();
        assert_eq!(top, vec![0, 4, 7]);
    }

    #[test]
    fn silence_is_zero() {
        let mut f = Features::new(24_000);
        let mut frames = Vec::new();
        f.push(&vec![0.0; 24_000], &mut frames);
        assert!(
            frames
                .iter()
                .all(|fr| fr.chroma == [0.0; 12] && fr.db < SILENCE_DB)
        );
    }
}
