//! Pipe mode, as OpenPresenter runs it: slide changes in on stdin, JSON lines out on
//! stdout, and it stops (cleaning up as told) when stdin ends or says stop.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn tone_wav(path: &std::path::Path, secs: f32) {
    let rate = 24_000;
    let mut w = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..(secs * rate as f32) as usize {
        let t = i as f32 / rate as f32;
        let v = 0.3 * (t * 440.0 * std::f32::consts::TAU).sin();
        w.write_sample((v * 32767.0) as i16).unwrap();
    }
    w.finalize().unwrap();
}

/// Run oplisten in pipe mode; `finish` ends its input. Returns its stdout lines.
fn run(
    name: &str,
    finish: impl FnOnce(&mut std::process::ChildStdin),
) -> (Vec<Value>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("oplisten-pipe-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("in.wav");
    tone_wav(&wav, 30.0);
    let out = dir.join("out");
    let mut child = Command::new(env!("CARGO_BIN_EXE_oplisten"))
        .args(["--pipe", "--discard-recording", "--discard-refs", "--wav"])
        .arg(&wav)
        .arg("--out")
        .arg(&out)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded::<Value>();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let v: Value = serde_json::from_str(&line.unwrap()).expect("every stdout line is JSON");
            let _ = tx.send(v);
        }
    });
    let slide = r#"{"type":"live","slide":{"id":"C:/songs/a.pro6","title":"HG1 Test","group":"Verse 1","position":2,"total":5,"next":{"position":3,"has_text":true},"next_known":true,"held":false}}"#;
    writeln!(stdin, "{slide}").unwrap();
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let v = rx
            .recv_timeout(deadline - Instant::now())
            .expect("a learning state line");
        let learning = v["type"] == "state" && v["phase"] == "learning" && v["group"] == "Verse 1";
        lines.push(v);
        if learning {
            break;
        }
    }
    let stopped_at = Instant::now();
    finish(&mut stdin);
    drop(stdin);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(stopped_at.elapsed() < Duration::from_secs(5), "didn't stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
    lines.extend(rx.try_iter());
    (lines, out)
}

fn types(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .map(|v| v["type"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn stops_at_the_end_of_input_and_deletes_the_recording() {
    let (lines, out) = run("eof", |_| {});
    let t = types(&lines);
    assert_eq!(t.first().map(String::as_str), Some("start"), "{t:?}");
    assert!(t.contains(&"live".to_string()), "{t:?}");
    assert_eq!(t.last().map(String::as_str), Some("stop"), "{t:?}");
    assert!(!t.contains(&"status".to_string()), "state replaces status");
    let state = lines.iter().find(|v| v["type"] == "state").unwrap();
    assert!(state["level_db"].as_f64().unwrap() > -40.0, "{state}");
    // The session folder was discarded as asked.
    let left = std::fs::read_dir(&out).map(|d| d.count()).unwrap_or(0);
    assert_eq!(left, 0);
}

#[test]
fn stop_line_stops_and_advances_are_logged() {
    let (lines, _) = run("stop", |stdin| {
        writeln!(
            stdin,
            r#"{{"type":"advanced","title":"HG1 Test","from":2,"to":3,"done":false,"message":"turned off"}}"#
        )
        .unwrap();
        writeln!(stdin, "not json").unwrap();
        writeln!(stdin, r#"{{"type":"stop"}}"#).unwrap();
        // Keep stdin open: the stop line alone must end it.
        std::thread::sleep(Duration::from_secs(1));
    });
    let t = types(&lines);
    assert!(t.contains(&"advance".to_string()), "{t:?}");
    assert!(
        lines
            .iter()
            .any(|v| v["type"] == "note" && v["message"].as_str().unwrap().contains("unreadable")),
        "{lines:?}"
    );
    assert_eq!(t.last().map(String::as_str), Some("stop"));
}
