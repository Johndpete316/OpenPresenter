//! The listening logic, independent of where samples and slide changes come from.
//!
//! Each live slide is a *segment*. With one verse (or chorus) per slide, a segment is
//! one pass of that part of the tune. The first time a part ends because the operator
//! moved to the next slide, its audio becomes the reference for that part of that
//! hymn ("verse", "chorus", ...). Later passes of the same part are followed against
//! it, and when the music reaches the end of the reference the engine logs a
//! suggestion to advance. It doesn't need to know *which* verse it is on.
//!
//! The engine only produces [`Event`]s. It never sends anything anywhere.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dsp::{Chroma, Features, Frame, HOP};
use crate::follow::{Featurizer, Follower, Match, Position};

/// A pass shorter or longer than this (seconds) isn't learned as a reference.
const LEARN_MIN_S: f64 = 6.0;
const LEARN_MAX_S: f64 = 300.0;
/// Don't suggest before this share of the reference's length has been heard.
const MIN_HEARD: f32 = 0.6;
/// Suggest when the best path is this close to the reference's end (seconds). The
/// reference ends where the operator advanced, which varies a little from pass to
/// pass; on the first real recordings some passes stopped 0.2-0.8 s short of it.
const END_LEAD_S: f64 = 0.5;
/// Silence gate: a suggestion needs at least this share of the reference's sound
/// to have been heard in this pass, and some sound within the last few seconds.
/// Without it, silence "matches" a reference that is mostly silence (a title slide
/// learned while nobody played) and the follower walks through it on time alone.
const MIN_SOUND: f64 = 0.5;
const RECENT_SOUND_S: f64 = 3.0;
/// A pass is only learned as a reference if at least this share of it has sound.
const LEARN_MIN_SOUND: f64 = 0.4;
/// Suggestions below this confidence aren't logged at all.
pub const MIN_CONFIDENCE: f32 = 0.15;
/// A status line every this-many seconds.
const STATUS_EVERY_S: f64 = 1.0;
/// A pause this long within this many frames (about 1 s) of the end of the learned
/// sound counts as the end.
const END_PAUSE_S: f64 = 0.3;
const END_SLOP_FRAMES: usize = 23;

/// A snapshot of what the listener is doing (pipe mode's `state` line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeState {
    pub t: f64,
    pub level_db: f32,
    /// idle (nothing live), learning (no reference for this part yet), waiting (no
    /// music yet), following.
    pub phase: String,
    pub title: String,
    pub group: String,
    pub progress: Option<f32>,
    pub confidence: Option<f32>,
    /// A suggestion was made on this slide.
    pub suggested: bool,
    /// Training (relearning this hymn).
    #[serde(default)]
    pub training: bool,
}

/// What's live, as the phone remote reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveSlide {
    pub id: String,
    pub title: String,
    pub group: String,
    /// 1-based position in play order.
    pub position: usize,
    pub total: usize,
    /// The slide that Next would show, when it's in the same presentation.
    #[serde(default)]
    pub next: Option<NextSlide>,
    /// `next` was reported (recordings from before it was logged don't have it).
    #[serde(default)]
    pub next_known: bool,
    /// The output is frozen or blanked.
    #[serde(default)]
    pub held: bool,
}

/// The next slide in the same presentation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextSlide {
    /// 1-based position in play order.
    pub position: usize,
    /// It shows some text (a blank slide doesn't).
    pub has_text: bool,
}

impl LiveSlide {
    /// Same slide, whatever its next slide or the output state.
    pub fn same_slide(&self, other: &LiveSlide) -> bool {
        self.id == other.id
            && self.position == other.position
            && self.title == other.title
            && self.group == other.group
            && self.total == other.total
    }

    /// Where a suggestion from this slide may lead: the next slide of the same
    /// presentation, and only if it has text. Moving onto a blank slide or into the
    /// next item is left to the operator (holds, repeats and endings vary).
    pub fn advance_target(&self) -> Option<usize> {
        // Leaving the title waits on whoever is speaking, not on the music.
        if self.kind() == "title" {
            return None;
        }
        if self.next_known {
            self.next
                .as_ref()
                .filter(|n| n.has_text)
                .map(|n| n.position)
        } else {
            // Older recordings: assume the usual last-verse-then-blank ending.
            (self.position + 1 < self.total).then_some(self.position + 1)
        }
    }

    /// "verse" for "Verse 2", "chorus" for "Chorus", "slide" for an unnamed group.
    pub fn kind(&self) -> String {
        let k = self
            .group
            .trim()
            .trim_end_matches(|c: char| c.is_ascii_digit() || c.is_whitespace())
            .to_lowercase();
        if k.is_empty() { "slide".into() } else { k }
    }
}

/// One line of `events.jsonl`. `t` is seconds from the start of the recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Start {
        t: f64,
        wall: String,
        version: String,
        mode: String,
        device: String,
        sample_rate: u32,
    },
    Live {
        t: f64,
        slide: Option<LiveSlide>,
    },
    Suggest {
        t: f64,
        #[serde(default)]
        id: String,
        title: String,
        group: String,
        position: usize,
        /// The slide it would advance to (1-based).
        #[serde(default)]
        to: usize,
        /// The output was frozen or blanked.
        #[serde(default)]
        held: bool,
        confidence: f32,
        progress: f32,
        shift: usize,
        reference: String,
    },
    Segment(Segment),
    Status {
        t: f64,
        level_db: f32,
        progress: Option<f32>,
        confidence: Option<f32>,
    },
    Note {
        t: f64,
        message: String,
    },
    /// oplisten asked OpenPresenter to advance (auto mode), or decided not to.
    Advance {
        t: f64,
        title: String,
        from: usize,
        to: usize,
        done: bool,
        message: String,
    },
    Stop {
        t: f64,
    },
}

impl Event {
    pub fn t(&self) -> f64 {
        match self {
            Event::Start { t, .. }
            | Event::Live { t, .. }
            | Event::Suggest { t, .. }
            | Event::Status { t, .. }
            | Event::Note { t, .. }
            | Event::Advance { t, .. }
            | Event::Stop { t } => *t,
            Event::Segment(s) => s.end,
        }
    }
}

/// A finished slide: when it was live, and what the listener made of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub title: String,
    pub group: String,
    pub position: usize,
    pub total: usize,
    pub start: f64,
    pub end: f64,
    /// How it ended: "next slide", "previous slide", "other slide", "other item",
    /// "cleared", "recording stopped".
    pub ended_by: String,
    /// Where the reference came from (`None`: nothing to follow yet).
    pub reference: Option<String>,
    /// The reference pass that matched best ("Verse 2 (2026-12-05 120801)").
    #[serde(default)]
    pub matched: Option<String>,
    /// When the listener suggested advancing, and how far that was from the
    /// operator's change (negative = the suggestion came first).
    pub suggested: Option<f64>,
    pub delta: Option<f64>,
    pub confidence: Option<f32>,
    /// How far through the reference the listener thought the music was when the
    /// slide changed.
    pub progress_at_end: Option<f32>,
    /// This pass became the reference for its part.
    pub learned: bool,
}

/// A stored reference pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reference {
    pub title: String,
    pub kind: String,
    /// The slide group it was learned from ("Verse 2"); older files only have
    /// `kind`, which stands in for it.
    #[serde(default)]
    pub group: String,
    pub sample_rate: u32,
    pub hop: usize,
    /// "this session" or the session it was learned in.
    pub source: String,
    /// Frames with sound only (older files also have silent frames, dropped on load).
    pub frames: Vec<Chroma>,
    /// Silent frames between the last sound and the operator's press.
    #[serde(default)]
    pub tail: usize,
}

/// One learned pass of a part.
#[derive(Clone)]
pub struct RefPass {
    /// Slide group it came from ("Verse 2"), or the part ("verse") in one-per-part mode.
    pub group: String,
    pub frames: Arc<Vec<Chroma>>,
    pub source: String,
    /// Learned in this session (not saved yet).
    pub fresh: bool,
    /// Silent frames between the last sound and the operator's press (the frames
    /// themselves are dropped: silence is never matched or scored).
    pub tail: usize,
}

impl RefPass {
    /// "Verse 2 (2026-12-05 120801)".
    pub fn label(&self) -> String {
        format!("{} ({})", self.group, self.source)
    }
}

/// References by (hymn title, part). With `per_verse` every slide group keeps its
/// own pass (Verse 1, Verse 2, ...), and a pass is followed against all of its
/// part's passes; otherwise one pass per part, as at first.
#[derive(Default)]
pub struct Refs {
    map: HashMap<(String, String), Vec<RefPass>>,
    pub per_verse: bool,
    /// Hymns retrained this session: their earlier references are set aside on save.
    retrained: std::collections::HashSet<String>,
}

impl Refs {
    pub fn empty(per_verse: bool) -> Self {
        Self {
            per_verse,
            ..Self::default()
        }
    }

    /// Load every `*.json` reference under `dir` recorded at `sample_rate`.
    pub fn load(dir: &Path, sample_rate: u32, per_verse: bool) -> (Self, Vec<String>) {
        let mut refs = Self {
            per_verse,
            ..Self::default()
        };
        let mut notes = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return (refs, notes);
        };
        for hymn in entries.flatten() {
            let Ok(parts) = std::fs::read_dir(hymn.path()) else {
                continue;
            };
            for part in parts.flatten() {
                let path = part.path();
                if path.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let r: Option<Reference> = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok());
                match r {
                    Some(r)
                        if (r.frames.iter().filter(|c| !is_silent(c)).count() as f64)
                            < LEARN_MIN_SOUND * r.frames.len() as f64 =>
                    {
                        notes.push(format!(
                            "ignored reference {} / {}: it's mostly silence",
                            r.title, r.kind
                        ));
                    }
                    Some(r) if r.sample_rate == sample_rate && r.hop == HOP => {
                        let (frames, tail) = without_silence(r.frames, r.tail);
                        let group = if r.group.is_empty() || !per_verse {
                            r.kind.clone()
                        } else {
                            r.group.clone()
                        };
                        refs.insert(
                            &r.title,
                            &r.kind,
                            RefPass {
                                group,
                                frames: Arc::new(frames),
                                source: r.source,
                                fresh: false,
                                tail,
                            },
                        );
                    }
                    Some(r) => notes.push(format!(
                        "skipped reference {} / {}: recorded at {} Hz, this input is {} Hz",
                        r.title, r.kind, r.sample_rate, sample_rate
                    )),
                    None => notes.push(format!("couldn't read reference {}", path.display())),
                }
            }
        }
        (refs, notes)
    }

    /// Add or replace (same group) a pass.
    fn insert(&mut self, title: &str, kind: &str, pass: RefPass) {
        let v = self
            .map
            .entry((title.to_owned(), kind.to_owned()))
            .or_default();
        v.retain(|p| !p.group.eq_ignore_ascii_case(&pass.group));
        v.push(pass);
    }

    /// Number of stored passes.
    pub fn len(&self) -> usize {
        self.map.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Passes learned in this session (not yet saved).
    pub fn new_count(&self) -> usize {
        self.map.values().flatten().filter(|p| p.fresh).count()
    }

    fn get(&self, title: &str, kind: &str) -> Vec<RefPass> {
        self.map
            .get(&(title.to_owned(), kind.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    /// The group name a pass of `slide` is stored under.
    fn group_of(&self, slide: &LiveSlide) -> String {
        if self.per_verse {
            slide.group.trim().to_owned()
        } else {
            slide.kind()
        }
    }

    /// Whether a pass of this slide's group was already learned this session.
    fn learned_fresh(&self, slide: &LiveSlide) -> bool {
        let group = self.group_of(slide);
        self.get(&slide.title, &slide.kind())
            .iter()
            .any(|p| p.fresh && p.group.eq_ignore_ascii_case(&group))
    }

    /// Forget a hymn's earlier references (training replaces them).
    fn retrain(&mut self, title: &str) {
        if self.retrained.insert(title.to_owned()) {
            for ((t, _), passes) in &mut self.map {
                if t == title {
                    passes.retain(|p| p.fresh);
                }
            }
        }
    }

    /// Hymns retrained this session.
    pub fn retrained(&self) -> Vec<String> {
        let mut v: Vec<String> = self.retrained.iter().cloned().collect();
        v.sort();
        v
    }

    fn learn(&mut self, slide: &LiveSlide, frames: Vec<Chroma>) {
        let group = self.group_of(slide);
        let (frames, tail) = without_silence(frames, 0);
        self.insert(
            &slide.title,
            &slide.kind(),
            RefPass {
                group,
                frames: Arc::new(frames),
                source: "this session".into(),
                fresh: true,
                tail,
            },
        );
    }

    /// Write the passes learned in this session to `dir/<hymn>/<group>.json`
    /// (`only_retrained`: just the hymns retrained this session). A retrained hymn's
    /// earlier folder is first moved to `dir/_replaced/<hymn> <session>`, not deleted.
    pub fn save_new(
        &self,
        dir: &Path,
        sample_rate: u32,
        session: &str,
        only_retrained: bool,
    ) -> Vec<PathBuf> {
        let mut written = Vec::new();
        for title in &self.retrained {
            let has_new = self
                .map
                .iter()
                .any(|((t, _), ps)| t == title && ps.iter().any(|p| p.fresh));
            let old = dir.join(safe_name(title));
            if has_new && old.is_dir() {
                let aside = dir.join("_replaced");
                let _ = std::fs::create_dir_all(&aside);
                let _ = std::fs::rename(
                    &old,
                    aside.join(safe_name(&format!("{} {session}", safe_name(title)))),
                );
            }
        }
        for ((title, kind), passes) in &self.map {
            if only_retrained && !self.retrained.contains(title) {
                continue;
            }
            for p in passes.iter().filter(|p| p.fresh) {
                let folder = dir.join(safe_name(title));
                let path = folder.join(format!("{}.json", safe_name(&p.group.to_lowercase())));
                let r = Reference {
                    title: title.clone(),
                    kind: kind.clone(),
                    group: p.group.clone(),
                    sample_rate,
                    hop: HOP,
                    source: session.to_owned(),
                    frames: p
                        .frames
                        .iter()
                        .map(|c| c.map(|v| (v * 1000.0).round() / 1000.0))
                        .collect(),
                    tail: p.tail,
                };
                let ok = std::fs::create_dir_all(&folder).is_ok()
                    && serde_json::to_string(&r)
                        .ok()
                        .is_some_and(|s| std::fs::write(&path, s).is_ok());
                if ok {
                    written.push(path);
                }
            }
        }
        written
    }
}

/// Drop silent frames (silence is neither matched nor scored), counting the ones
/// after the last sound into the tail.
fn without_silence(frames: Vec<Chroma>, tail: usize) -> (Vec<Chroma>, usize) {
    let trailing = frames.iter().rev().take_while(|c| is_silent(c)).count();
    let kept = frames.into_iter().filter(|c| !is_silent(c)).collect();
    (kept, tail + trailing)
}

/// A file name from a title: letters, digits, spaces and a few safe marks.
pub fn safe_name(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_'(),.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let t = t.trim().trim_end_matches('.').to_owned();
    if t.is_empty() { "untitled".into() } else { t }
}

struct Open {
    slide: LiveSlide,
    start: f64,
    frames: Vec<Chroma>,
    followers: Vec<Follower>,
    /// For each follower: its reference pass's label and how many frames of it
    /// have sound.
    labels: Vec<String>,
    ref_sounds: Vec<usize>,
    /// For each follower: its pass's silent tail (frames), and when it reached the
    /// end of its pass's sound.
    tails: Vec<usize>,
    at_end: Vec<Option<f64>>,
    /// "N reference(s)", or `None` with nothing to follow.
    reference: Option<String>,
    suggestion: Option<(f64, f32)>,
    /// Which pass the suggestion (or the end) matched best.
    matched: Option<String>,
    /// Frames with sound (not silence) heard so far.
    sound: usize,
    /// When sound was last heard.
    last_sound: f64,
}

impl Open {
    /// The follower that matches best so far (lowest mean cost).
    fn best(&self) -> Option<(&Follower, Position)> {
        self.best_index().map(|(i, p)| (&self.followers[i], p))
    }

    fn best_index(&self) -> Option<(usize, Position)> {
        self.followers
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.last().map(|p| (i, p)))
            .min_by(|a, b| a.1.mean_cost.total_cmp(&b.1.mean_cost))
    }
}

/// Feed it samples and slide changes in time order; it returns events.
pub struct Engine {
    mode: Match,
    sample_rate: u32,
    features: Features,
    frames_buf: Vec<Frame>,
    /// Samples fed so far (at `sample_rate`).
    samples: u64,
    pending: VecDeque<(f64, Option<LiveSlide>)>,
    live: Option<LiveSlide>,
    open: Option<Open>,
    pub refs: Refs,
    last_status: f64,
    level_db: f32,
    /// Training: relearn the live hymn from scratch (no following, no suggestions),
    /// replacing its references. Ends by itself when another hymn goes live.
    training: bool,
    /// The hymn being trained (the first one live after training was turned on).
    training_title: Option<String>,
}

impl Engine {
    pub fn new(sample_rate: u32, refs: Refs, mode: Match) -> Self {
        Self {
            mode,
            sample_rate,
            features: Features::new(sample_rate),
            frames_buf: Vec::new(),
            samples: 0,
            pending: VecDeque::new(),
            live: None,
            open: None,
            refs,
            last_status: f64::NEG_INFINITY,
            level_db: -120.0,
            training: false,
            training_title: None,
        }
    }

    pub fn training(&self) -> bool {
        self.training
    }

    /// Turn training on or off. On: the live hymn (or the next one) is learned again
    /// from scratch and replaces its saved references; the current slide stops
    /// following at once.
    pub fn set_training(&mut self, on: bool) {
        self.training = on;
        self.training_title = None;
        if on && let Some(o) = self.open.as_mut() {
            self.training_title = Some(o.slide.title.clone());
            o.followers.clear();
            o.labels.clear();
            o.ref_sounds.clear();
            o.tails.clear();
            o.at_end.clear();
            o.reference = None;
        }
    }

    /// Seconds of audio fed so far.
    pub fn now(&self) -> f64 {
        self.samples as f64 / f64::from(self.sample_rate)
    }

    pub fn level_db(&self) -> f32 {
        self.level_db
    }

    /// Short description of what's happening, for the console.
    pub fn describe(&self) -> String {
        match &self.open {
            None => "nothing live".into(),
            Some(o) => {
                let what = format!("{} | {}", o.slide.group, o.slide.title);
                match (&o.reference, o.best()) {
                    (None, _) => format!("{what}  (learning this part)"),
                    (Some(_), Some((_, p))) => format!(
                        "{what}  following {:.0}%  confidence {:.0}%{}",
                        p.progress * 100.0,
                        p.confidence() * 100.0,
                        if o.suggestion.is_some() {
                            "  SUGGESTED"
                        } else {
                            ""
                        }
                    ),
                    (Some(_), None) => format!("{what}  waiting for music"),
                }
            }
        }
    }

    /// What it's doing now, for OpenPresenter's indicator (pipe mode).
    pub fn state(&self) -> PipeState {
        let (phase, title, group, progress, confidence, suggested) = match &self.open {
            None => ("idle", String::new(), String::new(), None, None, false),
            Some(o) => {
                let best = o.best().map(|(_, p)| p);
                let phase = match (&o.reference, best) {
                    (None, _) => "learning",
                    (Some(_), Some(_)) => "following",
                    (Some(_), None) => "waiting",
                };
                (
                    phase,
                    o.slide.title.clone(),
                    o.slide.group.clone(),
                    best.map(|p| round3(p.progress)),
                    best.map(|p| round3(p.confidence())),
                    o.suggestion.is_some(),
                )
            }
        };
        PipeState {
            t: self.now(),
            level_db: (self.level_db * 10.0).round() / 10.0,
            phase: phase.into(),
            title,
            group,
            progress,
            confidence,
            suggested,
            training: self.training,
        }
    }

    /// A slide change at audio time `t`. Applied once the audio reaches `t`.
    pub fn push_live(&mut self, t: f64, slide: Option<LiveSlide>) {
        self.pending.push_back((t, slide));
    }

    /// Feed decimated mono samples.
    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<Event> {
        let mut events = Vec::new();
        let mut frames = std::mem::take(&mut self.frames_buf);
        frames.clear();
        self.features.push(samples, &mut frames);
        for fr in &frames {
            let t = fr.end as f64 / f64::from(self.sample_rate);
            self.apply_pending(t, &mut events);
            self.frame(t, fr, &mut events);
        }
        let end = self.samples + samples.len() as u64;
        self.samples = end;
        let now = self.now();
        self.apply_pending(now, &mut events);
        self.frames_buf = frames;
        events
    }

    /// Apply every remaining slide change and close the open slide.
    pub fn finish(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        let now = self.now();
        while let Some((t, s)) = self.pending.pop_front() {
            self.change(t.min(now), s, &mut events);
        }
        if let Some(o) = self.open.take() {
            events.push(Event::Segment(self.close(
                o,
                now,
                "recording stopped",
                false,
            )));
        }
        events
    }

    fn apply_pending(&mut self, t: f64, events: &mut Vec<Event>) {
        while self.pending.front().is_some_and(|(at, _)| *at <= t) {
            if let Some((at, s)) = self.pending.pop_front() {
                self.change(at, s, events);
            }
        }
    }

    fn change(&mut self, t: f64, slide: Option<LiveSlide>, events: &mut Vec<Event>) {
        if slide == self.live {
            return;
        }
        events.push(Event::Live {
            t,
            slide: slide.clone(),
        });
        // Same slide, only its next slide or the output state changed: keep following.
        if let (Some(new), Some(o)) = (&slide, self.open.as_mut())
            && new.same_slide(&o.slide)
        {
            o.slide = new.clone();
            self.live = slide;
            return;
        }
        if let Some(o) = self.open.take() {
            let (ended_by, learnable) = match (&slide, &o.slide) {
                (None, _) => ("cleared", false),
                (Some(n), p) if n.id == p.id && n.position == p.position + 1 => {
                    ("next slide", true)
                }
                (Some(n), p) if n.id == p.id && n.position + 1 == p.position => {
                    ("previous slide", false)
                }
                (Some(n), p) if n.id == p.id => ("other slide", false),
                (Some(_), _) => ("other item", false),
            };
            events.push(Event::Segment(self.close(o, t, ended_by, learnable)));
        }
        self.live = slide.clone();
        if let Some(s) = slide {
            if self.training {
                match &self.training_title {
                    None => self.training_title = Some(s.title.clone()),
                    Some(t) if *t != s.title => {
                        events.push(Event::Note {
                            t: self.now(),
                            message: format!("training finished for {t}"),
                        });
                        self.training = false;
                        self.training_title = None;
                    }
                    Some(_) => {}
                }
            }
            let kind = s.kind();
            let passes = if self.training {
                Vec::new()
            } else {
                self.refs.get(&s.title, &kind)
            };
            let mut followers = Vec::new();
            let mut labels = Vec::new();
            let mut ref_sounds = Vec::new();
            let mut tails = Vec::new();
            for pass in &passes {
                let feats = Arc::new(Featurizer::all(self.mode, &pass.frames));
                let sound = pass.frames.iter().filter(|c| !is_silent(c)).count();
                for sh in self.mode.shifts() {
                    followers.push(Follower::new(feats.clone(), sh, self.mode));
                    labels.push(pass.label());
                    ref_sounds.push(sound);
                    tails.push(pass.tail);
                }
            }
            let at_end = vec![None; followers.len()];
            let reference = match passes.len() {
                0 => None,
                1 => Some(passes[0].label()),
                n => Some(format!("{n} passes")),
            };
            self.open = Some(Open {
                slide: s,
                start: t,
                frames: Vec::new(),
                followers,
                labels,
                ref_sounds,
                tails,
                at_end,
                reference,
                suggestion: None,
                matched: None,
                sound: 0,
                last_sound: f64::NEG_INFINITY,
            });
        }
    }

    fn close(&mut self, o: Open, end: f64, ended_by: &str, learnable: bool) -> Segment {
        let dur = end - o.start;
        let fresh = self.refs.learned_fresh(&o.slide);
        let training = self.training;
        let learned = learnable
            && (training || !fresh)
            && (LEARN_MIN_S..=LEARN_MAX_S).contains(&dur)
            && o.frames.iter().filter(|c| !is_silent(c)).count() as f64
                >= LEARN_MIN_SOUND * o.frames.len() as f64;
        let progress_at_end = o.best().map(|(_, p)| p.progress);
        let matched = o
            .matched
            .clone()
            .or_else(|| o.best_index().map(|(i, _)| o.labels[i].clone()));
        let seg = Segment {
            title: o.slide.title.clone(),
            group: o.slide.group.clone(),
            position: o.slide.position,
            total: o.slide.total,
            start: o.start,
            end,
            ended_by: ended_by.into(),
            reference: o.reference.clone(),
            matched,
            suggested: o.suggestion.map(|s| s.0),
            delta: o.suggestion.map(|s| s.0 - end),
            confidence: o.suggestion.map(|s| s.1),
            progress_at_end,
            learned,
        };
        if learned {
            if training {
                self.refs.retrain(&o.slide.title);
            }
            self.refs.learn(&o.slide, o.frames);
        }
        seg
    }

    fn frame(&mut self, t: f64, fr: &Frame, events: &mut Vec<Event>) {
        self.level_db = fr.db;
        let end_frames = (END_LEAD_S * f64::from(self.sample_rate) / HOP as f64).round() as usize;
        let mut status_progress = None;
        let mut status_conf = None;
        if let Some(o) = self.open.as_mut() {
            o.frames.push(fr.chroma);
            // Silence is skipped: a pause neither moves the followers nor counts
            // for or against the match (references are kept without silence too).
            if !is_silent(&fr.chroma) {
                o.sound += 1;
                o.last_sound = t;
                for (f, at_end) in o.followers.iter_mut().zip(&mut o.at_end) {
                    if let Some(p) = f.push(&fr.chroma)
                        && p.index + 1 >= f.len()
                        && at_end.is_none()
                    {
                        *at_end = Some(t);
                    }
                }
            }
            if let Some((bi, len, shift, p)) = o
                .best_index()
                .map(|(i, p)| (i, o.followers[i].len(), o.followers[i].shift, p))
            {
                // Suggest END_LEAD_S before the operator's press last time: inside the
                // sound, or a while after it ended if the press came after a pause.
                let secs = |frames: usize| frames as f64 * HOP as f64 / f64::from(self.sample_rate);
                let tail = o.tails[bi];
                let wait = secs(tail.saturating_sub(end_frames));
                let near_end = if end_frames >= tail {
                    p.index + (end_frames - tail) + 1 >= len
                } else {
                    o.at_end[bi].is_some_and(|at| t - at >= wait)
                };
                // Or the music stopped just short of the end (a slower last line can
                // leave the follower a little behind): the pause itself is the end.
                let silent_for = t - o.last_sound;
                let stopped_at_end = is_silent(&fr.chroma)
                    && p.index + END_SLOP_FRAMES >= len
                    && silent_for >= wait.max(END_PAUSE_S);
                let near_end = near_end || stopped_at_end;
                status_progress = Some(p.progress);
                status_conf = Some(p.confidence());
                let heard = p.frames as f32 / len as f32;
                let target = o.slide.advance_target();
                if let Some(to) = target
                    && o.suggestion.is_none()
                    && heard >= MIN_HEARD
                    && near_end
                    && p.confidence() >= MIN_CONFIDENCE
                    && o.sound > 0
                    && o.sound as f64 >= MIN_SOUND * o.ref_sounds[bi] as f64
                    && t - o.last_sound <= RECENT_SOUND_S
                {
                    let conf = p.confidence();
                    o.suggestion = Some((t, conf));
                    o.matched = Some(o.labels[bi].clone());
                    events.push(Event::Suggest {
                        t,
                        id: o.slide.id.clone(),
                        title: o.slide.title.clone(),
                        group: o.slide.group.clone(),
                        position: o.slide.position,
                        to,
                        held: o.slide.held,
                        confidence: round3(conf),
                        progress: round3(p.progress),
                        shift,
                        reference: o.labels[bi].clone(),
                    });
                }
            }
        }
        if t - self.last_status >= STATUS_EVERY_S {
            self.last_status = t;
            events.push(Event::Status {
                t,
                level_db: (fr.db * 10.0).round() / 10.0,
                progress: status_progress.map(round3),
                confidence: status_conf.map(round3),
            });
        }
    }
}

fn is_silent(c: &Chroma) -> bool {
    c.iter().all(|v| *v == 0.0)
}

fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slide(group: &str, position: usize) -> LiveSlide {
        LiveSlide {
            id: "p1".into(),
            title: "Hymn".into(),
            group: group.into(),
            position,
            total: 4,
            next: None,
            next_known: false,
            held: false,
        }
    }

    #[test]
    fn advance_targets() {
        let mut s = slide("Verse 1", 1);
        assert_eq!(s.advance_target(), Some(2), "older logs: not the last two");
        s.position = 3;
        assert_eq!(
            s.advance_target(),
            None,
            "older logs: final verse before the blank"
        );
        s.next_known = true;
        assert_eq!(s.advance_target(), None, "next is another item");
        s.next = Some(NextSlide {
            position: 4,
            has_text: false,
        });
        assert_eq!(s.advance_target(), None, "next is blank");
        s.next = Some(NextSlide {
            position: 5,
            has_text: true,
        });
        assert_eq!(
            s.advance_target(),
            Some(5),
            "skips a disabled slide like Next does"
        );
    }

    #[test]
    fn kinds() {
        assert_eq!(slide("Verse 2", 1).kind(), "verse");
        assert_eq!(slide("Chorus", 1).kind(), "chorus");
        assert_eq!(slide("  ", 1).kind(), "slide");
        assert_eq!(slide("V3", 1).kind(), "v");
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("Holy, Holy, Holy!"), "Holy, Holy, Holy_");
        assert_eq!(safe_name("a/b\\c:d"), "a_b_c_d");
        assert_eq!(safe_name("..."), "untitled");
    }
}
