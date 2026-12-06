//! Online alignment of live chroma against a reference pass of the same music.
//!
//! Open-end dynamic time warping with an anchored start: every path begins near the
//! start of the reference, takes local steps (1,1), (1,2) or (2,1) (tempo between half
//! and double), and stays inside a global band around the reference tempo. Each live
//! frame adds exactly one cost term to every path, so after `j` frames all paths are
//! comparable and the best one says where in the reference the music is now.
//! O(reference length) per frame: a 60 s reference is ~1400 cells, a few microseconds.

use std::sync::Arc;

use crate::dsp::Chroma;

/// Paths may start anywhere in the first this-many reference frames (~2 s): the slide
/// change and the first note are never exactly in the same place twice.
pub const START_SLACK: usize = 46;
/// Live tempo allowed relative to the reference: between 1/BAND and BAND.
pub const BAND: f32 = 1.45;
const INF: f32 = f32::INFINITY;

/// What passes are compared on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Match {
    /// Pitch-class profiles frame by frame, same key or 1-2 semitones up.
    #[default]
    Notes,
    /// Likely chord at each moment (24 major/minor triads, lightly smoothed), in any
    /// of the 12 keys. A different voicing or fill over the same chords still matches.
    Chords,
}

impl Match {
    pub fn shifts(self) -> Vec<usize> {
        match self {
            Match::Notes => vec![0, 1, 2],
            Match::Chords => (0..12).collect(),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Match::Notes => "notes",
            Match::Chords => "chords",
        }
    }
}

/// A frame's feature: the chroma (first 12 values) or chord likelihoods (24),
/// L2-normalised; all zeros is silence.
pub type Feat = [f32; 24];

/// How sharply chord scores are turned into likelihoods.
const CHORD_SHARPNESS: f32 = 12.0;
/// Exponential smoothing of chord likelihoods per frame (~0.15 s at 23 frames/s).
const CHORD_SMOOTH: f32 = 0.35;

/// Turns chroma into features, frame by frame (keeps the smoothing state).
#[derive(Clone)]
pub struct Featurizer {
    mode: Match,
    smooth: Option<[f32; 24]>,
}

impl Featurizer {
    pub fn new(mode: Match) -> Self {
        Self { mode, smooth: None }
    }

    pub fn push(&mut self, c: &Chroma) -> Feat {
        let mut out = [0.0; 24];
        if c.iter().all(|v| *v == 0.0) {
            self.smooth = None;
            return out;
        }
        match self.mode {
            Match::Notes => out[..12].copy_from_slice(c),
            Match::Chords => {
                let p = chord_likelihoods(c);
                let s = match self.smooth {
                    Some(prev) => {
                        let mut s = [0.0; 24];
                        for k in 0..24 {
                            s[k] = CHORD_SMOOTH * p[k] + (1.0 - CHORD_SMOOTH) * prev[k];
                        }
                        s
                    }
                    None => p,
                };
                self.smooth = Some(s);
                out = s;
            }
        }
        let n = out.iter().map(|v| v * v).sum::<f32>().sqrt();
        if n > 1e-9 {
            for v in &mut out {
                *v /= n;
            }
        }
        out
    }

    /// Features for a whole reference pass.
    pub fn all(mode: Match, frames: &[Chroma]) -> Vec<Feat> {
        let mut f = Self::new(mode);
        frames.iter().map(|c| f.push(c)).collect()
    }
}

/// Likelihood of each major (0-11) and minor (12-23) triad, by root.
pub fn chord_likelihoods(c: &Chroma) -> [f32; 24] {
    let mut score = [0.0f32; 24];
    let norm = 3f32.sqrt();
    for root in 0..12 {
        let maj = c[root] + c[(root + 4) % 12] + c[(root + 7) % 12];
        let min = c[root] + c[(root + 3) % 12] + c[(root + 7) % 12];
        score[root] = maj / norm;
        score[12 + root] = min / norm;
    }
    let max = score.iter().copied().fold(f32::MIN, f32::max);
    let mut sum = 0.0;
    for v in &mut score {
        *v = (CHORD_SHARPNESS * (*v - max)).exp();
        sum += *v;
    }
    for v in &mut score {
        *v /= sum;
    }
    score
}

/// Cost of silence against silence: it lines up (better than silence against
/// music, 1.0) but isn't evidence of the tune, so it doesn't raise confidence.
pub const SILENCE_COST: f32 = 0.3;

/// 0 for identical profiles, 1 for unrelated ones; silence matches only silence.
pub fn cost(a: &Feat, b: &Feat) -> f32 {
    let za = a.iter().all(|v| *v == 0.0);
    let zb = b.iter().all(|v| *v == 0.0);
    match (za, zb) {
        (true, true) => SILENCE_COST,
        (true, false) | (false, true) => 1.0,
        (false, false) => {
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            (1.0 - dot).clamp(0.0, 1.0)
        }
    }
}

/// Rotate a live profile down by `shift` semitones (a pianist playing a key higher).
pub fn unshift(q: &Chroma, shift: usize) -> Chroma {
    let mut out = [0.0; 12];
    for (k, o) in out.iter_mut().enumerate() {
        *o = q[(k + shift) % 12];
    }
    out
}

/// Where the follower thinks the music is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// Reference frame index of the best path's end.
    pub index: usize,
    /// Live frames seen.
    pub frames: usize,
    /// `index / (len - 1)`, 0..=1.
    pub progress: f32,
    /// Mean cost along the best path (0 = perfect).
    pub mean_cost: f32,
    /// Recent cost at the best path's end (exponential average).
    pub local_cost: f32,
}

impl Position {
    /// 0..=1 from the costs: unrelated audio scores about 0.4-0.6, the same tune well
    /// below 0.25.
    pub fn confidence(&self) -> f32 {
        let c = 0.5 * self.mean_cost + 0.5 * self.local_cost;
        (1.0 - c / 0.45).clamp(0.0, 1.0)
    }
}

pub struct Follower {
    reference: Arc<Vec<Feat>>,
    pub shift: usize,
    live: Featurizer,
    /// Accumulated costs for live frames j-1 and j-2.
    d1: Vec<f32>,
    d2: Vec<f32>,
    /// Costs of live frame j-1 against every reference frame.
    c1: Vec<f32>,
    j: usize,
    local: f32,
    last: Option<Position>,
}

impl Follower {
    /// `reference`: features from [`Featurizer::all`] with the same `mode`.
    pub fn new(reference: Arc<Vec<Feat>>, shift: usize, mode: Match) -> Self {
        let n = reference.len();
        Self {
            reference,
            shift,
            live: Featurizer::new(mode),
            d1: vec![INF; n],
            d2: vec![INF; n],
            c1: vec![INF; n],
            j: 0,
            local: 0.5,
            last: None,
        }
    }

    pub fn len(&self) -> usize {
        self.reference.len()
    }

    pub fn is_empty(&self) -> bool {
        self.reference.is_empty()
    }

    pub fn last(&self) -> Option<Position> {
        self.last
    }

    /// Add one live frame. `None` once every path has run out (the live music is far
    /// longer than the reference) or for an empty reference.
    pub fn push(&mut self, live: &Chroma) -> Option<Position> {
        let n = self.reference.len();
        if n == 0 {
            return None;
        }
        let q = self.live.push(&unshift(live, self.shift));
        let j = self.j;
        let jf = j as f32;
        let lo = ((jf / BAND) as usize).saturating_sub(START_SLACK);
        let hi = (((jf * BAND) as usize) + START_SLACK).min(n - 1);
        let mut d = vec![INF; n];
        let mut c = vec![INF; n];
        for i in lo..=hi {
            c[i] = cost(&self.reference[i], &q);
        }
        if j == 0 {
            let k = START_SLACK.min(n);
            d[..k].copy_from_slice(&c[..k]);
        } else {
            for i in lo..=hi {
                let mut best = INF;
                if i >= 1 {
                    best = best.min(self.d1[i - 1]);
                }
                if i >= 2 {
                    best = best.min(self.d1[i - 2]);
                }
                if i >= 1 && j >= 2 {
                    best = best.min(self.d2[i - 1] + self.c1[i]);
                }
                if j < START_SLACK && i < START_SLACK {
                    // Still allowed to be waiting at the start (intro silence, a late
                    // first note): stay on the same reference frame.
                    best = best.min(self.d1[i]);
                }
                if best.is_finite() {
                    d[i] = best + c[i];
                }
            }
        }
        self.d2 = std::mem::replace(&mut self.d1, d);
        self.c1 = c;
        self.j += 1;
        let min = self.d1.iter().copied().fold(INF, f32::min);
        if !min.is_finite() {
            return None;
        }
        // Held chords make many cells tie; among (near) ties, keep moving one step
        // from where we were rather than jumping to either end of the tie.
        let tol = 1e-3 * self.j as f32 + 1e-6;
        let expect = self.last.map_or(0, |p| p.index + 1);
        let index = self
            .d1
            .iter()
            .enumerate()
            .filter(|(_, v)| **v <= min + tol)
            .min_by_key(|(i, _)| i.abs_diff(expect))
            .map_or(0, |(i, _)| i);
        let total = self.d1[index];
        let here = self.c1[index];
        self.local = if j == 0 {
            here
        } else {
            0.85 * self.local + 0.15 * here
        };
        let p = Position {
            index,
            frames: self.j,
            progress: if n > 1 {
                index as f32 / (n - 1) as f32
            } else {
                1.0
            },
            mean_cost: total / self.j as f32,
            local_cost: self.local,
        };
        self.last = Some(p);
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::dsp::normalize;

    /// A made-up "tune": a sequence of chords, each held for `hold` frames.
    fn tune(chords: &[[usize; 3]], hold: usize) -> Vec<Chroma> {
        let mut v = Vec::new();
        for ch in chords {
            let mut c = [0.02; 12];
            for &p in ch {
                c[p] = 1.0;
            }
            normalize(&mut c);
            for _ in 0..hold {
                v.push(c);
            }
        }
        v
    }

    fn notes(r: &Arc<Vec<Chroma>>, shift: usize) -> Follower {
        Follower::new(
            Arc::new(Featurizer::all(Match::Notes, r)),
            shift,
            Match::Notes,
        )
    }

    fn chords(r: &[Chroma], shift: usize) -> Follower {
        Follower::new(
            Arc::new(Featurizer::all(Match::Chords, r)),
            shift,
            Match::Chords,
        )
    }

    #[test]
    fn chords_ignore_voicing_and_follow_any_key() {
        // Same progression, different voicing (inversions, doubled notes, a passing
        // tone) and a fourth higher: chords still follow it; notes don't as well.
        let r = tune(&HYMN, 20);
        let mut live = Vec::new();
        for (k, ch) in HYMN.iter().enumerate() {
            let mut c = [0.03; 12];
            for &p in ch {
                c[(p + 5) % 12] = if p == ch[0] { 1.0 } else { 0.6 };
            }
            c[(ch[0] + 5 + 2) % 12] += 0.35 * (k % 2) as f32; // passing tone
            normalize(&mut c);
            live.extend(std::iter::repeat_n(c, 22));
        }
        let mut f = chords(&r, 5);
        let mut last = None;
        for q in &live {
            last = f.push(q);
        }
        let p = last.unwrap();
        assert!(p.progress > 0.95, "{p:?}");
        assert!(p.confidence() > 0.8, "{p:?}");
        // Unrelated chords stay low.
        let other = tune(&[[1, 6, 10], [3, 8, 11], [1, 4, 8]], 80);
        let mut f = chords(&r, 0);
        let mut last = None;
        for q in &other {
            last = f.push(q);
        }
        assert!(last.unwrap().confidence() < 0.4, "{last:?}");
    }

    #[test]
    fn chord_likelihoods_pick_the_triad() {
        let mut c = [0.0; 12];
        for p in [9, 0, 4] {
            c[p] = 1.0; // A minor
        }
        let l = chord_likelihoods(&c);
        let best = (0..24).max_by(|a, b| l[*a].total_cmp(&l[*b])).unwrap();
        assert_eq!(best, 12 + 9);
    }

    const HYMN: [[usize; 3]; 12] = [
        [0, 4, 7],
        [5, 9, 0],
        [7, 11, 2],
        [0, 4, 7],
        [9, 0, 4],
        [2, 5, 9],
        [7, 11, 2],
        [0, 4, 7],
        [4, 7, 11],
        [5, 9, 0],
        [7, 11, 2],
        [0, 4, 7],
    ];

    #[test]
    fn follows_same_tempo_to_the_end() {
        let r = Arc::new(tune(&HYMN, 20));
        let mut f = notes(&r, 0);
        let mut last = None;
        for q in r.iter() {
            last = f.push(q);
        }
        let p = last.unwrap();
        assert!(p.index >= r.len() - 3, "{p:?}");
        assert!(p.confidence() > 0.9);
    }

    #[test]
    fn follows_slower_playing() {
        let r = Arc::new(tune(&HYMN, 20));
        let live = tune(&HYMN, 26); // 30% slower
        let mut f = notes(&r, 0);
        let mut at_half = None;
        let mut last = None;
        for (k, q) in live.iter().enumerate() {
            last = f.push(q);
            if k == live.len() / 2 {
                at_half = last;
            }
        }
        let half = at_half.unwrap();
        assert!((half.progress - 0.5).abs() < 0.08, "{half:?}");
        assert!(last.unwrap().progress > 0.95);
    }

    #[test]
    fn follows_a_key_higher_with_shift() {
        let r = Arc::new(tune(&HYMN, 20));
        let up: Vec<[usize; 3]> = HYMN.iter().map(|c| c.map(|p| (p + 2) % 12)).collect();
        let live = tune(&up, 20);
        let mut plain = notes(&r, 0);
        let mut shifted = notes(&r, 2);
        let (mut a, mut b) = (None, None);
        for q in &live {
            a = plain.push(q);
            b = shifted.push(q);
        }
        assert!(b.unwrap().mean_cost < a.unwrap().mean_cost);
        assert!(b.unwrap().progress > 0.95);
    }

    #[test]
    fn unrelated_music_has_low_confidence() {
        let r = Arc::new(tune(&HYMN, 20));
        let other = tune(&[[1, 6, 10], [3, 8, 11], [1, 4, 8]], 80);
        let mut f = notes(&r, 0);
        let mut last = None;
        for q in &other {
            last = f.push(q);
        }
        assert!(last.unwrap().confidence() < 0.3, "{last:?}");
    }

    #[test]
    fn waits_through_leading_silence() {
        let r = Arc::new(tune(&HYMN, 20));
        let mut live = vec![[0.0; 12]; 30];
        live.extend(r.iter().copied());
        let mut f = notes(&r, 0);
        let mut last = None;
        for q in &live {
            last = f.push(q);
        }
        assert!(last.unwrap().progress > 0.95, "{last:?}");
    }
}
