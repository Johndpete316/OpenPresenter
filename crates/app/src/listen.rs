//! Audio follow: runs `oplisten` (next to this program) in pipe mode and connects it to
//! the show. Nothing here is show-critical, and nothing here can stall the show:
//! - `oplisten` is its own process (below-normal priority, no window). If it crashes
//!   or hangs, only listening stops; it's restarted a few times, then given up on.
//! - One bridge thread talks to it. It reads core snapshots from its own
//!   subscription, writes slide changes through a writer thread with a small bounded
//!   queue (dropped when full, never waited for), and reads oplisten's lines from a
//!   reader thread.
//! - Advancing goes through [`Command::AutoAdvance`], which the core ignores unless
//!   the live slide is still the one the suggestion was made on, and the bridge sends
//!   at most one every few seconds.
//! - The UI reads [`Status`] with `try_lock` and never waits for it.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use opcore::{Command, CoreHandle, ListenSettings, ShowState};
use serde_json::{Value, json};

/// No line from oplisten for this long (it reports 4 times a second): restart it.
const WATCHDOG: Duration = Duration::from_secs(5);
/// Never auto-advance twice within this long.
const MIN_GAP: Duration = Duration::from_secs(3);
/// Give up after this many failed starts in a row.
const MAX_FAILURES: u32 = 3;
/// A run this long counts as working (resets the failure count).
const GOOD_RUN: Duration = Duration::from_secs(60);
/// How long a stopping oplisten gets to save its recording before it's killed.
const STOP_GRACE: Duration = Duration::from_secs(15);

/// The program's file name next to openpresenter.exe.
pub fn exe_path() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    Some(me.with_file_name(format!("oplisten{}", std::env::consts::EXE_SUFFIX)))
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunState {
    Starting,
    Running,
    /// It stopped unexpectedly; trying again.
    Restarting(String),
    /// Gave up (or couldn't start at all).
    Failed(String),
}

/// What the toolbar shows (refreshed by the app each frame).
#[derive(Debug, Clone)]
pub struct Status {
    pub run: RunState,
    /// idle, learning, waiting, following (from oplisten).
    pub phase: String,
    pub group: String,
    pub confidence: Option<f32>,
    pub level_db: f32,
    pub auto: bool,
    pub threshold: f32,
    /// Relearning the live hymn (its saved references get replaced).
    pub training: bool,
    /// The last suggestion: when, its confidence, and what became of it.
    pub suggested: Option<(Instant, f32, String)>,
}

impl Status {
    fn new(auto: bool, threshold: f32) -> Status {
        Status {
            run: RunState::Starting,
            phase: "idle".into(),
            group: String::new(),
            confidence: None,
            level_db: -120.0,
            auto,
            threshold,
            training: false,
            suggested: None,
        }
    }
}

/// A running listener. Dropping it stops oplisten (without waiting for it).
pub struct Listener {
    status: Arc<Mutex<Status>>,
    last: Status,
    auto: Arc<AtomicBool>,
    threshold: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    /// Lines for oplisten from the UI (training on/off).
    commands: Sender<Value>,
}

impl Listener {
    pub fn start(
        exe: PathBuf,
        settings: &ListenSettings,
        core: CoreHandle,
        snaps: Receiver<Arc<ShowState>>,
        wake: impl Fn() + Send + 'static,
    ) -> Listener {
        Listener::start_with(
            exe,
            args(settings),
            settings.auto_on_start,
            settings.threshold,
            core,
            snaps,
            wake,
        )
    }

    fn start_with(
        exe: PathBuf,
        args: Vec<String>,
        auto_v: bool,
        threshold: f32,
        core: CoreHandle,
        snaps: Receiver<Arc<ShowState>>,
        wake: impl Fn() + Send + 'static,
    ) -> Listener {
        let threshold_v = clamp_threshold(threshold);
        let status = Arc::new(Mutex::new(Status::new(auto_v, threshold_v)));
        let auto = Arc::new(AtomicBool::new(auto_v));
        let threshold = Arc::new(AtomicU32::new(threshold_v.to_bits()));
        let stop = Arc::new(AtomicBool::new(false));
        let (commands, commands_rx) = crossbeam_channel::bounded(8);
        let bridge = Bridge {
            commands: commands_rx,
            exe,
            args,
            core,
            snaps,
            status: status.clone(),
            auto: auto.clone(),
            threshold: threshold.clone(),
            stop: stop.clone(),
            wake: Box::new(wake),
            show: None,
            last_auto: None,
        };
        let spawned = std::thread::Builder::new()
            .name("listen-bridge".into())
            .spawn(move || bridge.run());
        if let Err(e) = spawned {
            set(&status, |s| {
                s.run = RunState::Failed(format!("couldn't start the listener thread: {e}"));
            });
        }
        Listener {
            last: Status::new(auto_v, threshold_v),
            status,
            auto,
            threshold,
            stop,
            commands,
        }
    }

    /// Relearn the live hymn (or the next one): it isn't followed meanwhile, and its
    /// saved references are replaced when listening stops. Ends by itself when
    /// another hymn goes live.
    pub fn set_training(&self, on: bool) {
        let _ = self
            .commands
            .try_send(json!({ "type": "training", "on": on }));
        set(&self.status, |s| s.training = on);
    }

    /// The latest status; the previous one if the bridge holds the lock right now.
    pub fn status(&mut self) -> &Status {
        if let Ok(s) = self.status.try_lock() {
            self.last = s.clone();
        }
        &self.last
    }

    pub fn auto(&self) -> bool {
        self.auto.load(Ordering::Relaxed)
    }

    pub fn set_auto(&self, on: bool) {
        self.auto.store(on, Ordering::Relaxed);
        set(&self.status, |s| s.auto = on);
    }

    pub fn set_threshold(&self, t: f32) {
        let t = clamp_threshold(t);
        self.threshold.store(t.to_bits(), Ordering::Relaxed);
        set(&self.status, |s| s.threshold = t);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn clamp_threshold(t: f32) -> f32 {
    if t.is_finite() {
        t.clamp(0.5, 1.0)
    } else {
        0.95
    }
}

/// Lock briefly to change the status (the bridge's side; it may wait for the UI's
/// `try_lock` to finish, the UI never waits for it).
fn set(status: &Mutex<Status>, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
    }
}

fn args(s: &ListenSettings) -> Vec<String> {
    let mut a = vec!["listen".to_string(), "--pipe".to_string()];
    if let Some(d) = &s.device {
        a.push("--device".into());
        a.push(d.clone());
    }
    a.push("--channel".into());
    a.push(s.channel.to_string());
    if let Some(f) = &s.folder {
        a.push("--out".into());
        a.push(f.display().to_string());
    }
    if !s.keep_recordings {
        a.push("--discard-recording".into());
    }
    if !s.learn {
        a.push("--discard-refs".into());
    }
    a
}

struct Bridge {
    commands: Receiver<Value>,
    exe: PathBuf,
    args: Vec<String>,
    core: CoreHandle,
    snaps: Receiver<Arc<ShowState>>,
    status: Arc<Mutex<Status>>,
    auto: Arc<AtomicBool>,
    threshold: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send>,
    /// The latest snapshot.
    show: Option<Arc<ShowState>>,
    last_auto: Option<Instant>,
}

/// How one run of oplisten ended.
enum Ended {
    /// We were told to stop.
    Stopped,
    Failed(String),
}

impl Bridge {
    fn run(mut self) {
        let mut failures = 0;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            let started = Instant::now();
            match self.run_once() {
                Ended::Stopped => return,
                Ended::Failed(why) => {
                    tracing::warn!(%why, "audio follow: oplisten stopped");
                    if started.elapsed() >= GOOD_RUN {
                        failures = 0;
                    }
                    failures += 1;
                    if failures >= MAX_FAILURES {
                        set(&self.status, |s| s.run = RunState::Failed(why));
                        (self.wake)();
                        return;
                    }
                    set(&self.status, |s| s.run = RunState::Restarting(why));
                    (self.wake)();
                    // Back off 1 s, 2 s, ... while still noticing a stop.
                    let until = Instant::now() + Duration::from_secs(1 << (failures - 1));
                    while Instant::now() < until {
                        if self.stop.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
    }

    fn run_once(&mut self) -> Ended {
        if !self.exe.is_file() {
            // Not a crash: nothing to retry.
            let why = format!("{} isn't installed", self.exe.display());
            self.stop.store(true, Ordering::SeqCst);
            set(&self.status, |s| s.run = RunState::Failed(why));
            (self.wake)();
            return Ended::Stopped;
        }
        set(&self.status, |s| s.run = RunState::Starting);
        let mut child = match spawn(&self.exe, &self.args) {
            Ok(c) => c,
            Err(e) => return Ended::Failed(format!("couldn't start oplisten: {e}")),
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            kill(&mut child);
            return Ended::Failed("couldn't connect to oplisten".into());
        };
        let to_child = writer(stdin);
        let from_child = reader(stdout);
        let started = Instant::now();
        let mut last_line: Option<Instant> = None;
        let mut sent: Option<Value> = None;
        let result = loop {
            if self.stop.load(Ordering::SeqCst) {
                break Ended::Stopped;
            }
            for c in self.commands.try_iter() {
                let _ = to_child.try_send(c);
            }
            // Only the newest snapshot matters.
            if let Some(s) = self.snaps.try_iter().last() {
                self.show = Some(s);
            }
            if let Some(show) = &self.show {
                let slide = live_slide(show);
                if sent.as_ref() != Some(&slide) {
                    // Dropped if the queue is full; the next change resends.
                    if to_child
                        .try_send(json!({ "type": "live", "slide": slide }))
                        .is_ok()
                    {
                        sent = Some(slide);
                    }
                }
            }
            match from_child.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    last_line = Some(Instant::now());
                    if let Some(why) = self.handle(&line, &to_child) {
                        break Ended::Failed(why);
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    let code = wait_briefly(&mut child);
                    break Ended::Failed(match code {
                        Some(c) => format!("oplisten exited (code {c})"),
                        None => "oplisten exited".into(),
                    });
                }
            }
            let silent_for = last_line.map_or(started.elapsed(), |t| t.elapsed());
            // The first line can take longer (opening the audio input).
            let limit = if last_line.is_some() {
                WATCHDOG
            } else {
                WATCHDOG * 2
            };
            if silent_for > limit {
                break Ended::Failed("oplisten stopped responding".into());
            }
        };
        // Ask it to finish (it saves the recording), then make sure it's gone.
        let _ = to_child.try_send(json!({ "type": "stop" }));
        drop(to_child);
        let deadline = Instant::now() + STOP_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                _ => {
                    kill(&mut child);
                    break;
                }
            }
        }
        set(&self.status, |s| {
            s.phase = "idle".into();
            s.confidence = None;
        });
        result
    }

    /// One line from oplisten. Returns why to restart it, if it reported a failure.
    fn handle(&mut self, line: &Value, to_child: &Sender<Value>) -> Option<String> {
        match line["type"].as_str().unwrap_or_default() {
            "state" => {
                let mut changed = false;
                set(&self.status, |s| {
                    // Wake the UI only when the toolbar would change (whole percent).
                    let before = (
                        s.training,
                        s.run.clone(),
                        s.phase.clone(),
                        s.group.clone(),
                        pct(s.confidence),
                    );
                    s.run = RunState::Running;
                    s.phase = line["phase"].as_str().unwrap_or("idle").to_owned();
                    s.group = line["group"].as_str().unwrap_or_default().to_owned();
                    s.confidence = line["confidence"].as_f64().map(|v| v as f32);
                    s.level_db = line["level_db"].as_f64().unwrap_or(-120.0) as f32;
                    s.training = line["training"].as_bool().unwrap_or(false);
                    changed = before
                        != (
                            s.training,
                            s.run.clone(),
                            s.phase.clone(),
                            s.group.clone(),
                            pct(s.confidence),
                        );
                });
                if changed {
                    (self.wake)();
                }
            }
            "suggest" => {
                let outcome = self.suggested(line);
                if let Some((done, message)) = &outcome {
                    let _ = to_child.try_send(json!({
                        "type": "advanced",
                        "title": line["title"],
                        "from": line["position"],
                        "to": line["to"],
                        "done": done,
                        "message": message,
                    }));
                }
                let conf = line["confidence"].as_f64().unwrap_or(0.0) as f32;
                let what = match outcome {
                    Some((true, _)) => "advanced".to_owned(),
                    Some((false, why)) => format!("not advanced: {why}"),
                    None => "suggested (auto is off)".to_owned(),
                };
                tracing::info!(confidence = conf, %what, "audio follow suggestion");
                set(&self.status, |s| {
                    s.suggested = Some((Instant::now(), conf, what))
                });
                (self.wake)();
            }
            "error" => {
                return Some(line["message"].as_str().unwrap_or("failed").to_owned());
            }
            "note" => {
                if let Some(m) = line["message"].as_str() {
                    tracing::info!(message = m, "oplisten");
                }
            }
            _ => {}
        }
        None
    }

    /// Decide on a suggestion. `None` when auto is off (nothing to decide), else
    /// whether it advanced and why (not).
    fn suggested(&mut self, line: &Value) -> Option<(bool, String)> {
        if !self.auto.load(Ordering::Relaxed) {
            return None;
        }
        let threshold = f32::from_bits(self.threshold.load(Ordering::Relaxed));
        let conf = line["confidence"].as_f64().unwrap_or(0.0) as f32;
        let n = |k: &str| line[k].as_u64().and_then(|v| usize::try_from(v).ok());
        let (Some(from), Some(to)) = (n("position"), n("to")) else {
            return Some((false, "unreadable suggestion".into()));
        };
        let id = line["id"].as_str().unwrap_or_default();
        let live = self.show.as_ref().and_then(|s| {
            let l = s.live.as_ref()?;
            Some((l.path.clone(), l.position, s.frozen || s.blanked))
        });
        let why = if conf < threshold {
            format!(
                "confidence {:.0}% is below {:.0}%",
                conf * 100.0,
                threshold * 100.0
            )
        } else if line["held"].as_bool() == Some(true) || live.as_ref().is_some_and(|l| l.2) {
            "the output is frozen or blanked".into()
        } else if from == 0 || to == 0 {
            "no slide to move from".into()
        } else if !live
            .as_ref()
            .is_some_and(|(p, pos, _)| p.display().to_string() == id && *pos == Some(from - 1))
        {
            "the live slide has changed".into()
        } else if self.last_auto.is_some_and(|t| t.elapsed() < MIN_GAP) {
            "too soon after the last auto-advance".into()
        } else {
            String::new()
        };
        if !why.is_empty() {
            return Some((false, why));
        }
        let Some((path, ..)) = live else {
            return Some((false, "nothing is live".into()));
        };
        self.last_auto = Some(Instant::now());
        // The core checks again and does nothing if the operator has moved since.
        self.core.send(Command::AutoAdvance {
            presentation: path,
            from: from - 1,
            to: to - 1,
        });
        Some((true, format!("advanced at {:.0}%", conf * 100.0)))
    }
}

fn pct(c: Option<f32>) -> Option<i32> {
    c.map(|c| (c * 100.0).round() as i32)
}

/// The live slide as oplisten expects it: the same fields the phone remote reports
/// (so references learned through the remote still match), with the path as id.
pub fn live_slide(s: &ShowState) -> Value {
    let Some(l) = s.live.as_ref() else {
        return Value::Null;
    };
    let group = l
        .doc
        .groups()
        .get(l.slide.group)
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let next = s
        .next_slide()
        .filter(|(p, ..)| *p == l.path)
        .map(|(_, doc, pos, flat)| {
            json!({
                "position": pos + 1,
                "has_text": !web::slide_text(&doc, flat).trim().is_empty(),
            })
        });
    json!({
        "id": l.path.display().to_string(),
        "title": title(&l.path),
        "group": group,
        "position": l.position.map_or(0, |p| p + 1),
        "total": l.order.len(),
        "next": next,
        "next_known": true,
        "held": s.frozen || s.blanked,
    })
}

fn title(path: &Path) -> String {
    path.file_stem().map_or_else(
        || path.display().to_string(),
        |s| s.to_string_lossy().into_owned(),
    )
}

fn spawn(exe: &Path, args: &[String]) -> std::io::Result<Child> {
    let mut cmd = Process::new(exe);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window, and below-normal priority so it never competes with
        // the show's threads.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    cmd.spawn()
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Its exit code, if it has exited within a moment (its stdout just closed).
fn wait_briefly(child: &mut Child) -> Option<i32> {
    for _ in 0..20 {
        if let Ok(Some(s)) = child.try_wait() {
            return s.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Lines to oplisten, written on their own thread so a stuck pipe can't hold up the
/// bridge. The queue is small and senders use `try_send`.
fn writer(mut stdin: ChildStdin) -> Sender<Value> {
    let (tx, rx) = crossbeam_channel::bounded::<Value>(16);
    let _ = std::thread::Builder::new()
        .name("listen-write".into())
        .spawn(move || {
            for v in rx {
                let line = format!("{v}\n");
                if stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    return;
                }
            }
            // Dropping stdin ends oplisten's input: it stops.
        });
    tx
}

/// oplisten's JSON lines. Ends when it closes stdout.
fn reader(stdout: std::process::ChildStdout) -> Receiver<Value> {
    let (tx, rx) = crossbeam_channel::bounded::<Value>(256);
    let _ = std::thread::Builder::new()
        .name("listen-read".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
        });
    rx
}

/// Audio inputs, from `oplisten devices --json` (run on a background thread).
#[derive(Default)]
pub struct Devices {
    pub list: Option<Result<Vec<String>, String>>,
    pub busy: bool,
}

pub type SharedDevices = Arc<Mutex<Devices>>;

pub fn refresh_devices(devices: &SharedDevices, ctx: &egui::Context) {
    if let Ok(mut d) = devices.try_lock() {
        if d.busy {
            return;
        }
        d.busy = true;
    } else {
        return;
    }
    let devices = devices.clone();
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name("listen-devices".into())
        .spawn(move || {
            let result = list_devices();
            if let Ok(mut d) = devices.lock() {
                d.list = Some(result);
                d.busy = false;
            }
            ctx.request_repaint();
        });
}

fn list_devices() -> Result<Vec<String>, String> {
    let exe = exe_path().ok_or("couldn't find this program's folder")?;
    if !exe.is_file() {
        return Err(format!("{} isn't installed", exe.display()));
    }
    let mut cmd = Process::new(&exe);
    cmd.args(["devices", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("couldn't run oplisten: {e}"))?;
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| "oplisten couldn't list the audio inputs".to_string())?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| d["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn song() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/song_1024x768.pro6")
    }

    fn wait(rx: &Receiver<Arc<ShowState>>, f: impl Fn(&ShowState) -> bool) -> Arc<ShowState> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let s = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("timed out");
            if f(&s) {
                return s;
            }
        }
    }

    fn pos(s: &ShowState) -> Option<usize> {
        s.live.as_ref().and_then(|l| l.position)
    }

    fn live_core() -> (CoreHandle, Receiver<Arc<ShowState>>, Arc<ShowState>) {
        let (core, _join) = opcore::spawn(opcore::CoreConfig::default()).unwrap();
        let rx = core.subscribe(None);
        core.send(Command::GoTo {
            presentation: song(),
            position: 0,
        });
        let s = wait(&rx, |s| pos(s) == Some(0) && s.next_slide().is_some());
        (core, rx, s)
    }

    fn bridge(core: CoreHandle, show: Arc<ShowState>, auto: bool) -> Bridge {
        Bridge {
            commands: crossbeam_channel::never(),
            exe: PathBuf::new(),
            args: Vec::new(),
            snaps: core.subscribe(None),
            core,
            status: Arc::new(Mutex::new(Status::new(auto, 0.9))),
            auto: Arc::new(AtomicBool::new(auto)),
            threshold: Arc::new(AtomicU32::new(0.9f32.to_bits())),
            stop: Arc::new(AtomicBool::new(false)),
            wake: Box::new(|| {}),
            show: Some(show),
            last_auto: None,
        }
    }

    fn suggestion(show: &ShowState, confidence: f64) -> Value {
        let slide = live_slide(show);
        json!({
            "type": "suggest",
            "id": slide["id"],
            "title": slide["title"],
            "position": slide["position"],
            "to": slide["next"]["position"],
            "held": false,
            "confidence": confidence,
        })
    }

    #[test]
    fn live_slide_matches_what_the_phone_remote_reports() {
        let (_core, _rx, s) = live_core();
        let v = live_slide(&s);
        let remote = web::RemoteState::from_show(&s);
        let live = remote.live.unwrap();
        assert_eq!(v["title"], live.title);
        assert_eq!(v["group"], live.group);
        assert_eq!(v["position"], live.position);
        assert_eq!(v["total"], live.total);
        assert_eq!(v["next"]["position"], remote.next.unwrap().position);
        assert_eq!(v["id"], song().display().to_string());
        assert_eq!(v["held"], false);
    }

    #[test]
    fn auto_advances_only_when_on_sure_enough_and_not_too_soon() {
        let (core, rx, s) = live_core();
        let mut b = bridge(core.clone(), s.clone(), false);
        // Auto off: nothing decided, nothing sent.
        assert_eq!(b.suggested(&suggestion(&s, 0.99)), None);
        b.auto.store(true, Ordering::Relaxed);
        let (done, why) = b.suggested(&suggestion(&s, 0.5)).unwrap();
        assert!(!done && why.contains("below 90%"), "{why}");
        let (done, _) = b.suggested(&suggestion(&s, 0.97)).unwrap();
        assert!(done);
        let to = s.next_slide().unwrap().2;
        let s2 = wait(&rx, |s| pos(s) == Some(to));
        // The bridge hasn't seen the new snapshot: its suggestion is now stale anyway,
        // and a second one within the gap is refused.
        b.show = Some(s2.clone());
        let (done, why) = b.suggested(&suggestion(&s2, 0.99)).unwrap();
        assert!(!done && why.contains("too soon"), "{why}");
        // A suggestion for a slide that's no longer live is refused.
        let (done, why) = b.suggested(&suggestion(&s, 0.99)).unwrap();
        assert!(!done && why.contains("changed"), "{why}");
        // Frozen output: held.
        core.send(Command::Freeze(true));
        let s3 = wait(&rx, |s| s.frozen);
        b.show = Some(s3.clone());
        b.last_auto = None;
        let (done, why) = b.suggested(&suggestion(&s3, 0.99)).unwrap();
        assert!(!done && why.contains("frozen"), "{why}");
    }

    /// oplisten in target/<profile> (built by `cargo test --workspace`).
    fn oplisten() -> Option<PathBuf> {
        let me = std::env::current_exe().ok()?;
        let name = format!("oplisten{}", std::env::consts::EXE_SUFFIX);
        // Test binaries sit a few folders below target/<profile>.
        me.ancestors()
            .skip(1)
            .take(6)
            .map(|a| a.join(&name))
            .find(|p| p.is_file())
    }

    #[test]
    fn runs_oplisten_shows_its_state_and_stops_it() {
        let Some(exe) = oplisten() else {
            eprintln!("oplisten isn't built; skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("op-listen-bridge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("in.wav");
        tone_wav(&wav);
        let out = dir.join("out");
        let (core, _rx, _s) = live_core();
        let mut l = Listener::start_with(
            exe,
            vec![
                "listen".into(),
                "--pipe".into(),
                "--wav".into(),
                wav.display().to_string(),
                "--out".into(),
                out.display().to_string(),
                "--discard-recording".into(),
                "--discard-refs".into(),
            ],
            false,
            0.95,
            core.clone(),
            core.subscribe(None),
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let s = l.status().clone();
            if s.run == RunState::Running && s.phase == "learning" && !s.group.is_empty() {
                assert!(s.level_db > -40.0, "{s:?}");
                break;
            }
            assert!(Instant::now() < deadline, "never followed: {s:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(l);
        // It finishes and deletes its recording as told.
        let deadline = Instant::now() + Duration::from_secs(15);
        while std::fs::read_dir(&out).map(|d| d.count()).unwrap_or(0) > 0 {
            assert!(Instant::now() < deadline, "oplisten didn't stop");
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A 20 s, 440 Hz mono 16-bit WAV, written by hand (no WAV crate in the app).
    fn tone_wav(path: &Path) {
        let rate: u32 = 24_000;
        let n = rate * 20;
        let mut b = Vec::with_capacity(44 + n as usize * 2);
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 2).to_le_bytes());
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let v = (0.3 * (t * 440.0 * std::f32::consts::TAU).sin() * 32767.0) as i16;
            b.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }
}
