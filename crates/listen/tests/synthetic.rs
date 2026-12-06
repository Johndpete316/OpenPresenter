//! End to end on a synthetic "hymn": piano-like tones, verses at different tempos,
//! slide changes like an operator's. Checks that later verses get a suggestion close
//! to where the operator advanced, through the engine and through `oplisten replay`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use listen::engine::{Engine, Event, LiveSlide, Refs, Segment};
use listen::follow::Match;

const RATE: u32 = 24_000;

/// (root pitch class, quality) per beat; quality 0 = major, 1 = minor.
const VERSE: [(i32, i32, i32); 16] = [
    // (root, minor?, melody offset above root)
    (0, 0, 4),
    (5, 0, 0),
    (7, 0, 2),
    (0, 0, 7),
    (9, 1, 3),
    (2, 1, 7),
    (7, 0, 4),
    (7, 0, 7),
    (0, 0, 4),
    (4, 1, 3),
    (5, 0, 4),
    (2, 1, 3),
    (0, 0, 7),
    (7, 0, 4),
    (7, 0, 2),
    (0, 0, 0),
];
const CHORUS: [(i32, i32, i32); 8] = [
    (5, 0, 4),
    (5, 0, 7),
    (0, 0, 4),
    (0, 0, 7),
    (2, 1, 3),
    (7, 0, 4),
    (0, 0, 4),
    (0, 0, 0),
];

fn midi_hz(m: i32) -> f32 {
    440.0 * 2f32.powf((m - 69) as f32 / 12.0)
}

/// Render chords: each beat is `beat` seconds; the last chord is held two beats.
fn render(chords: &[(i32, i32, i32)], beat: f32, shift: i32, out: &mut Vec<f32>, seed: &mut u32) {
    for (k, &(root, minor, mel)) in chords.iter().enumerate() {
        let dur = if k + 1 == chords.len() {
            beat * 2.0
        } else {
            beat
        };
        let n = (dur * RATE as f32) as usize;
        let r = root + shift;
        let third = if minor == 1 { 3 } else { 4 };
        let notes = [36 + r, 48 + r, 52 + r - 4 + third, 55 + r, 60 + r + mel];
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let env = (-t * 2.5).exp() * (1.0 - (-t * 200.0).exp());
            let mut v = 0.0;
            for &m in &notes {
                let f = midi_hz(m);
                for h in 1..=5 {
                    v += (2.0 * std::f32::consts::PI * f * h as f32 * t).sin() / (h * h) as f32;
                }
            }
            // A little noise, like a real feed.
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((*seed >> 9) as f32 / (1 << 23) as f32 - 0.5) * 0.004;
            out.push(v * env * 0.04 + noise);
        }
    }
}

fn silence(secs: f32, out: &mut Vec<f32>) {
    out.extend(std::iter::repeat_n(0.0, (secs * RATE as f32) as usize));
}

struct Song {
    audio: Vec<f32>,
    /// (time, slide) as the operator put them live.
    changes: Vec<(f64, Option<LiveSlide>)>,
}

/// Parts in order with their beat length and key shift. The operator moves to the
/// next slide `early` seconds before each part starts, and clears 3 s after the end.
fn song(parts: &[(&str, f32, i32)], early: f64) -> Song {
    let mut audio = Vec::new();
    let mut seed = 7;
    let mut starts = Vec::new();
    silence(2.0, &mut audio);
    for &(kind, beat, shift) in parts {
        starts.push(audio.len() as f64 / f64::from(RATE));
        let chords: &[_] = if kind.starts_with("Chorus") {
            &CHORUS
        } else {
            &VERSE
        };
        render(chords, beat, shift, &mut audio, &mut seed);
        silence(0.8, &mut audio);
    }
    let end = audio.len() as f64 / f64::from(RATE);
    silence(4.0, &mut audio);
    let total = parts.len();
    let mut changes = Vec::new();
    for (i, (&(group, _, _), &start)) in parts.iter().zip(&starts).enumerate() {
        let t = if i == 0 { 0.5 } else { start - early };
        changes.push((
            t,
            Some(LiveSlide {
                id: "p1".into(),
                title: "Test Hymn".into(),
                group: group.into(),
                position: i + 1,
                total,
                next: (i + 1 < total).then(|| listen::engine::NextSlide {
                    position: i + 2,
                    has_text: true,
                }),
                next_known: true,
                held: false,
            }),
        ));
    }
    changes.push((end + 3.0, None));
    Song { audio, changes }
}

fn run_with(s: &Song, mode: Match) -> Vec<Segment> {
    let mut e = Engine::new(RATE, Refs::default(), mode);
    for (t, sl) in &s.changes {
        e.push_live(*t, sl.clone());
    }
    let mut events = Vec::new();
    for chunk in s.audio.chunks(3000) {
        events.extend(e.push_samples(chunk));
    }
    events.extend(e.finish());
    events
        .into_iter()
        .filter_map(|ev| match ev {
            Event::Segment(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// Both ways of matching must pass every song.
fn run(s: &Song) -> Vec<Segment> {
    let chords = run_with(s, Match::Chords);
    println!("-- chords");
    for c in &chords {
        println!("{} delta={:?} conf={:?}", c.group, c.delta, c.confidence);
    }
    let notes = run_with(s, Match::Notes);
    for (a, b) in notes.iter().zip(&chords) {
        assert_eq!(
            a.suggested.is_some(),
            b.suggested.is_some(),
            "{} vs {}",
            a.group,
            b.group
        );
        if let (Some(x), Some(y)) = (a.delta, b.delta) {
            assert!(y.abs() <= 1.0, "chords: {} {y:+.2}", b.group);
            assert!((x - y).abs() < 1.0);
        }
    }
    notes
}

fn check(segs: &[Segment], expect_followed: &[usize]) {
    for s in segs {
        println!(
            "{} ref={:?} learned={} sugg={:?} delta={:?} conf={:?} end_progress={:?} ended_by={}",
            s.group,
            s.reference,
            s.learned,
            s.suggested,
            s.delta,
            s.confidence,
            s.progress_at_end,
            s.ended_by
        );
    }
    for &i in expect_followed {
        let s = &segs[i];
        let d = s
            .delta
            .unwrap_or_else(|| panic!("no suggestion for {}", s.group));
        assert!(
            d.abs() <= 1.0,
            "{}: suggestion {d:+.2} s from the change",
            s.group
        );
        assert!(s.confidence.unwrap() > 0.5, "{}: low confidence", s.group);
    }
}

#[test]
fn verses_at_different_tempos() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Verse 2", 0.82, 0),
            ("Verse 3", 0.70, 0),
            ("Verse 4", 0.90, 0),
        ],
        0.4,
    );
    let segs = run(&s);
    assert_eq!(segs.len(), 4);
    assert!(segs[0].learned && segs[0].reference.is_none());
    check(&segs, &[1, 2]);
    // The last verse leads out of the song: left to the operator.
    assert!(segs[3].suggested.is_none());
}

#[test]
fn last_verse_up_a_key() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Verse 2", 0.78, 0),
            ("Verse 3", 0.80, 2),
            ("Verse 4", 0.80, 2),
        ],
        0.3,
    );
    let segs = run(&s);
    check(&segs, &[1, 2]);
}

#[test]
fn verses_and_choruses() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Chorus", 0.75, 0),
            ("Verse 2", 0.80, 0),
            ("Chorus", 0.80, 0),
            ("Verse 3", 0.72, 0),
            ("Chorus", 0.72, 0),
        ],
        0.4,
    );
    let segs = run(&s);
    assert!(segs[0].learned && segs[1].learned);
    check(&segs, &[2, 3, 4]);
}

#[test]
fn replay_command_reproduces_a_session() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Verse 2", 0.80, 0),
            ("Verse 3", 0.72, 0),
        ],
        0.4,
    );
    let dir = std::env::temp_dir().join(format!("oplisten-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut w = hound::WavWriter::create(
        dir.join("audio.wav"),
        hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for v in &s.audio {
        w.write_sample((v.clamp(-1.0, 1.0) * 32767.0) as i16)
            .unwrap();
    }
    w.finalize().unwrap();
    let mut lines = String::new();
    for (t, slide) in &s.changes {
        lines += &serde_json::to_string(&Event::Live {
            t: *t,
            slide: slide.clone(),
        })
        .unwrap();
        lines += "\n";
    }
    std::fs::write(dir.join("events.jsonl"), lines).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_oplisten"))
        .arg("replay")
        .arg(&dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    println!("{stdout}{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success());
    assert!(stdout.contains("Suggestions: 1. "), "{stdout}");
    let replay = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("replay "))
        .unwrap()
        .path();
    let labels = std::fs::read_to_string(replay.join("labels.txt")).unwrap();
    assert!(labels.contains("SUGGEST next"));
    assert!(labels.contains("LIVE Verse 2 (2/3) | Test Hymn"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn silence_never_suggests() {
    // The title slide is learned while the pianist plays only a short intro chord,
    // the rest is silence. Next time the title is up and nothing plays at all.
    let title = |pos: usize| LiveSlide {
        id: "p1".into(),
        title: "Test Hymn".into(),
        group: "Title".into(),
        position: pos,
        total: 3,
        next: Some(listen::engine::NextSlide {
            position: 2,
            has_text: true,
        }),
        next_known: true,
        held: false,
    };
    let verse = LiveSlide {
        group: "Verse 1".into(),
        position: 2,
        next: None,
        ..title(2)
    };
    let mut audio = Vec::new();
    let mut seed = 3;
    // First time: 12 s of title with 2 s of music in it, then the verse.
    silence(1.0, &mut audio);
    render(&VERSE[..2], 0.75, 0, &mut audio, &mut seed);
    silence(9.5, &mut audio);
    let second = audio.len() as f64 / f64::from(RATE);
    // Second time: 30 s of title in complete silence.
    silence(30.0, &mut audio);
    let mut e = Engine::new(RATE, Refs::default(), Match::Notes);
    e.push_live(0.0, Some(title(1)));
    e.push_live(12.0, Some(verse.clone()));
    e.push_live(second, Some(title(1)));
    let mut events = Vec::new();
    for chunk in audio.chunks(3000) {
        events.extend(e.push_samples(chunk));
    }
    events.extend(e.finish());
    let suggestions: Vec<_> = events
        .iter()
        .filter(|ev| matches!(ev, Event::Suggest { .. }))
        .collect();
    assert!(suggestions.is_empty(), "{suggestions:?}");
    // And a mostly silent title isn't learned in the first place.
    let segs: Vec<_> = events
        .iter()
        .filter_map(|ev| match ev {
            Event::Segment(s) => Some(s),
            _ => None,
        })
        .collect();
    assert!(!segs[0].learned, "{:?}", segs[0]);
}

#[test]
fn per_verse_references_learn_every_verse() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Verse 2", 0.82, 0),
            ("Verse 3", 0.70, 0),
            ("Verse 4", 0.90, 0),
        ],
        0.4,
    );
    let mut e = Engine::new(RATE, Refs::empty(true), Match::Notes);
    for (t, sl) in &s.changes {
        e.push_live(*t, sl.clone());
    }
    let mut events = Vec::new();
    for chunk in s.audio.chunks(3000) {
        events.extend(e.push_samples(chunk));
    }
    events.extend(e.finish());
    let segs: Vec<Segment> = events
        .into_iter()
        .filter_map(|ev| match ev {
            Event::Segment(s) => Some(s),
            _ => None,
        })
        .collect();
    check(&segs, &[1, 2]);
    // Every verse that ended with a next-slide press is kept, under its own name.
    assert!(segs[0].learned && segs[1].learned && segs[2].learned);
    assert_eq!(segs[2].reference.as_deref(), Some("2 passes"));
    assert_eq!(e.refs.new_count(), 3);
}

fn feed(e: &mut Engine, s: &Song) -> Vec<Segment> {
    for (t, sl) in &s.changes {
        e.push_live(*t, sl.clone());
    }
    let mut events = Vec::new();
    for chunk in s.audio.chunks(3000) {
        events.extend(e.push_samples(chunk));
    }
    events
        .into_iter()
        .filter_map(|ev| match ev {
            Event::Segment(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[test]
fn training_relearns_a_hymn_and_sets_its_old_references_aside() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Verse 2", 0.82, 0),
            ("Verse 3", 0.70, 0),
        ],
        0.4,
    );
    let dir = std::env::temp_dir().join(format!("oplisten-train-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // A first run learns it and saves it.
    let mut first = Engine::new(RATE, Refs::empty(true), Match::Notes);
    feed(&mut first, &s);
    assert_eq!(first.refs.save_new(&dir, RATE, "first", false).len(), 2);
    // Next time, with training on: nothing is followed or suggested, every verse is
    // learned again, and saving replaces the hymn's references.
    let (refs, _) = Refs::load(&dir, RATE, true);
    assert_eq!(refs.len(), 2);
    let mut e = Engine::new(RATE, refs, Match::Notes);
    e.set_training(true);
    let segs = feed(&mut e, &s);
    assert!(
        segs.iter()
            .all(|s| s.suggested.is_none() && s.reference.is_none())
    );
    assert!(segs[0].learned && segs[1].learned);
    assert_eq!(e.refs.retrained(), vec!["Test Hymn".to_string()]);
    assert_eq!(e.refs.len(), 2, "only this run's passes remain");
    let saved = e.refs.save_new(&dir, RATE, "second", true);
    assert_eq!(saved.len(), 2);
    let aside = dir.join("_replaced").join("Test Hymn second");
    assert!(
        aside.join("verse 1.json").is_file(),
        "old references kept aside"
    );
    let r: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("Test Hymn/verse 1.json")).unwrap())
            .unwrap();
    assert_eq!(r["source"], "second");
    // Training ends by itself when another hymn goes live.
    let t = e.now() + 0.1;
    e.push_live(
        t,
        Some(LiveSlide {
            id: "p2".into(),
            title: "Other Hymn".into(),
            group: "Verse 1".into(),
            position: 1,
            total: 2,
            next: None,
            next_known: true,
            held: false,
        }),
    );
    e.push_samples(&vec![0.0; 6000]);
    assert!(!e.training());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same recording played again (slide presses up to a second off) must score
/// near 100%: silence isn't scored, so only the music decides.
#[test]
fn the_same_recording_again_scores_near_perfect() {
    let s = song(
        &[
            ("Verse 1", 0.75, 0),
            ("Verse 2", 0.82, 0),
            ("Verse 3", 0.70, 0),
            ("Verse 4", 0.78, 0),
        ],
        0.4,
    );
    let dir = std::env::temp_dir().join(format!("oplisten-same-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut first = Engine::new(RATE, Refs::empty(true), Match::Notes);
    feed(&mut first, &s);
    first.refs.save_new(&dir, RATE, "first", false);
    for shift in [0.0, 0.02, 0.3, -0.5, 1.0] {
        let mut again = Song {
            audio: s.audio.clone(),
            changes: s.changes.clone(),
        };
        for (i, c) in again.changes.iter_mut().enumerate() {
            if i > 0 && c.1.is_some() {
                c.0 += shift;
            }
        }
        let (refs, _) = Refs::load(&dir, RATE, true);
        let mut e = Engine::new(RATE, refs, Match::Notes);
        let segs = feed(&mut e, &again);
        for seg in &segs[..3] {
            let c = seg
                .confidence
                .unwrap_or_else(|| panic!("{shift:+}: no suggestion for {}", seg.group));
            assert!(c > 0.98, "{shift:+}: {} scored {c}", seg.group);
            assert!(
                seg.delta.unwrap().abs() <= 1.0 + shift.abs(),
                "{shift:+}: {:?}",
                seg.delta
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn never_suggests_leaving_the_title() {
    let title = LiveSlide {
        id: "p1".into(),
        title: "Test Hymn".into(),
        group: "Title".into(),
        position: 1,
        total: 3,
        next: Some(listen::engine::NextSlide {
            position: 2,
            has_text: true,
        }),
        next_known: true,
        held: false,
    };
    assert_eq!(title.advance_target(), None);
    let verse = LiveSlide {
        group: "Verse 1".into(),
        ..title
    };
    assert_eq!(verse.advance_target(), Some(2));
}
