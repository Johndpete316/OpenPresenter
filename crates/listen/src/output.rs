//! What a session leaves behind: `events.jsonl` (everything, one JSON per line),
//! `labels.txt` (an Audacity label track) and `summary.txt` (one row per slide).

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::engine::{Event, Segment};

pub struct Output {
    dir: PathBuf,
    events: BufWriter<File>,
    labels: BufWriter<File>,
    segments: Vec<Segment>,
    suggestions: usize,
    /// Times oplisten advanced the slide itself.
    advanced: Vec<f64>,
}

impl Output {
    pub fn create(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_owned(),
            events: BufWriter::new(File::create(dir.join("events.jsonl"))?),
            labels: BufWriter::new(File::create(dir.join("labels.txt"))?),
            segments: Vec::new(),
            suggestions: 0,
            advanced: Vec::new(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write one event. Lines are flushed straight away so a crash or a pulled plug
    /// keeps everything up to that moment.
    pub fn write(&mut self, e: &Event) -> std::io::Result<()> {
        if let Ok(line) = serde_json::to_string(e) {
            writeln!(self.events, "{line}")?;
        }
        if let Some(label) = label(e) {
            let t = e.t();
            writeln!(self.labels, "{t:.3}\t{t:.3}\t{label}")?;
            self.labels.flush()?;
        }
        match e {
            Event::Segment(s) => self.segments.push(s.clone()),
            Event::Suggest { .. } => self.suggestions += 1,
            Event::Advance { t, done: true, .. } => self.advanced.push(*t),
            _ => {}
        }
        if !matches!(e, Event::Status { .. }) {
            self.events.flush()?;
        }
        Ok(())
    }

    /// Write `summary.txt`; returns its text.
    pub fn finish(mut self) -> std::io::Result<String> {
        self.events.flush()?;
        self.labels.flush()?;
        let text = summary(&self.segments, &self.advanced);
        std::fs::write(self.dir.join("summary.txt"), &text)?;
        Ok(text)
    }
}

fn label(e: &Event) -> Option<String> {
    match e {
        Event::Live { slide: Some(s), .. } => Some(format!(
            "LIVE {} ({}/{}) | {}",
            s.group, s.position, s.total, s.title
        )),
        Event::Live { slide: None, .. } => Some("LIVE (nothing)".into()),
        Event::Suggest {
            group, confidence, ..
        } => Some(format!(
            "SUGGEST next {:.0}% | end of {group}",
            confidence * 100.0
        )),
        Event::Note { message, .. } => Some(format!("NOTE {message}")),
        Event::Advance {
            from,
            to,
            done: true,
            ..
        } => Some(format!("ADVANCED {from} -> {to}")),
        Event::Advance {
            done: false,
            message,
            ..
        } => Some(format!("NOT ADVANCED ({message})")),
        _ => None,
    }
}

/// `m:ss.s`, the way Audacity shows times.
pub fn clock(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    let s = t - m * 60.0;
    format!("{m:.0}:{s:04.1}")
}

/// `advanced`: times oplisten changed the slide itself; those changes aren't counted
/// as the operator's.
pub fn summary(segments: &[Segment], advanced: &[f64]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Slide | Hymn | Live | Changed | Suggested | Difference | Confidence | Notes"
    );
    let _ = writeln!(out, "---|---|---|---|---|---|---|---");
    let mut followed = 0;
    let mut suggested = 0;
    let mut within1 = 0;
    let mut within2 = 0;
    let mut deltas = Vec::new();
    for s in segments {
        let mut notes = Vec::new();
        // The poller sees our own change a moment after asking for it.
        let by_us = advanced.iter().any(|a| (0.0..=1.5).contains(&(s.end - a)));
        if by_us {
            notes.push("advanced by oplisten".to_owned());
        }
        if s.learned {
            notes.push("learned as reference".to_owned());
        }
        if s.ended_by != "next slide" {
            notes.push(format!("ended by {}", s.ended_by));
        }
        let (sugg, diff, conf) = match (s.suggested, s.delta, s.confidence) {
            (Some(at), Some(d), Some(c)) => {
                suggested += 1;
                if s.ended_by == "next slide" && !by_us {
                    deltas.push(d);
                    if d.abs() <= 1.0 {
                        within1 += 1;
                    }
                    if d.abs() <= 2.0 {
                        within2 += 1;
                    }
                }
                (
                    clock(at),
                    format!("{d:+.1} s"),
                    format!("{:.0}%", c * 100.0),
                )
            }
            _ => {
                if s.reference.is_some() {
                    let p = s.progress_at_end.map_or_else(
                        || "no music heard".into(),
                        |p| format!("{:.0}% through", p * 100.0),
                    );
                    notes.push(format!("no suggestion before the change ({p})"));
                } else if !s.learned {
                    notes.push("no reference yet".into());
                }
                ("-".into(), "-".into(), "-".into())
            }
        };
        if s.reference.is_some() {
            followed += 1;
        }
        let _ = writeln!(
            out,
            "{} ({}/{}) | {} | {} | {} | {} | {} | {} | {}",
            s.group,
            s.position,
            s.total,
            s.title,
            clock(s.start),
            clock(s.end),
            sugg,
            diff,
            conf,
            notes.join("; ")
        );
    }
    deltas.sort_by(f64::total_cmp);
    let median = if deltas.is_empty() {
        "-".to_owned()
    } else {
        format!("{:+.1} s", deltas[deltas.len() / 2])
    };
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Slides: {}. Followed (had a reference): {followed}. Suggestions: {suggested}. Advanced by oplisten: {}.",
        segments.len(),
        advanced.len()
    );
    let _ = writeln!(
        out,
        "Of the suggestions where the operator (not oplisten) went to the next slide: {} total, {within1} within 1 s, {within2} within 2 s, median difference {median}.",
        deltas.len()
    );
    let _ = writeln!(
        out,
        "Difference = suggestion minus the operator's change: negative means the suggestion came first."
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks() {
        assert_eq!(clock(0.0), "0:00.0");
        assert_eq!(clock(65.25), "1:05.2");
        assert_eq!(clock(3600.0), "60:00.0");
    }
}
