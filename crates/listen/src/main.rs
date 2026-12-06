//! `oplisten`: listen to the piano, record it, and log where the slides would have
//! been advanced (and advance them, with --auto). Standalone it uses the phone
//! remote; OpenPresenter runs it with --pipe.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};

use listen::capture;
use listen::dsp::{Decimator, factor_for};
use listen::engine::{Engine, Event, LiveSlide, Refs};
use listen::follow::Match;
use listen::output::{Output, clock};
use listen::remote::{self, AdvanceReq, Remote, RemoteError, advance};

#[derive(Parser)]
#[command(
    name = "oplisten",
    version,
    about = "Listens to the piano feed during worship, records it, and logs where it would advance the slides (or advances them, with --auto)."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    #[command(flatten)]
    listen: ListenArgs,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the audio inputs.
    Devices {
        /// One JSON array of {name, channels, rate, default} (for OpenPresenter).
        #[arg(long)]
        json: bool,
    },
    /// Listen, record and log suggestions (the default). Stop with Ctrl+C.
    Listen(ListenArgs),
    /// Run the listener again over a recorded session folder.
    Replay(ReplayArgs),
}

#[derive(Args, Clone, Default)]
struct ListenArgs {
    /// Audio input: its number from `oplisten devices`, or part of its name.
    #[arg(long, short)]
    device: Option<String>,
    /// Input channel to use (1, 2, ...); 0 mixes all channels.
    #[arg(long, short, default_value_t = 0)]
    channel: u16,
    /// OpenPresenter's phone remote address, e.g. http://192.168.1.20:8686.
    #[arg(long)]
    remote: Option<String>,
    /// The phone remote PIN shown in OpenPresenter.
    #[arg(long)]
    pin: Option<String>,
    /// Don't read slide changes from OpenPresenter (record and log levels only).
    #[arg(long)]
    no_remote: bool,
    /// Folder for session folders (default: Documents\OpenPresenter Listen).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Folder of learned references (default: <out>\references).
    #[arg(long)]
    refs: Option<PathBuf>,
    /// Advance the slides when a suggestion is at least --threshold confident.
    #[arg(long)]
    auto: bool,
    /// Compare passes by notes (pitch classes) or by chords (any key).
    #[arg(long = "match", value_enum, default_value_t = Match::Notes)]
    matching: Match,
    /// Keep one reference per slide name (verse: Verse 1, Verse 2, ...) or one per
    /// part (part: all verses share one).
    #[arg(long, value_enum, default_value_t = RefsPer::Verse)]
    refs_per: RefsPer,
    /// Confidence needed to auto-advance: 0.92 or 92 (percent). Lowest allowed 50.
    #[arg(long, default_value_t = 0.95)]
    threshold: f32,
    /// Don't save references learned in this run (no question at the end).
    #[arg(long)]
    discard_refs: bool,
    /// Delete this run's recording folder when it stops (no question at the end).
    #[arg(long)]
    discard_recording: bool,
    /// Run under OpenPresenter: slide changes come in on stdin and status goes out on
    /// stdout, as JSON lines; no questions; stops at the end of stdin. Implies
    /// --no-remote and no auto (OpenPresenter decides when to advance).
    #[arg(long, hide = true)]
    pipe: bool,
    /// Testing: play this WAV file in as if it were the input.
    #[arg(long, hide = true)]
    wav: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
enum RefsPer {
    #[default]
    Part,
    Verse,
}

#[derive(Args)]
struct ReplayArgs {
    /// A session folder (with audio.wav and events.jsonl).
    session: PathBuf,
    /// Start with the references in this folder instead of none.
    #[arg(long)]
    refs: Option<PathBuf>,
    /// Compare passes by notes (pitch classes) or by chords (any key).
    #[arg(long = "match", value_enum, default_value_t = Match::Notes)]
    matching: Match,
    /// Keep one reference per slide name (verse: Verse 1, Verse 2, ...) or one per
    /// part (part: all verses share one).
    #[arg(long, value_enum, default_value_t = RefsPer::Verse)]
    refs_per: RefsPer,
    /// Save the references this replay learns into this folder (to build them up
    /// over several recorded runs).
    #[arg(long)]
    save_refs: Option<PathBuf>,
}

fn main() {
    let cli = Cli::parse();
    let pipe = match &cli.cmd {
        Some(Cmd::Listen(a)) => a.pipe,
        None => cli.listen.pipe,
        _ => false,
    };
    let result = match cli.cmd {
        Some(Cmd::Devices { json: false }) => devices(),
        Some(Cmd::Devices { json: true }) => devices_json(),
        Some(Cmd::Listen(a)) => listen(a),
        Some(Cmd::Replay(a)) => replay(&a),
        None => listen(cli.listen),
    };
    if let Err(e) = result {
        eprintln!("oplisten: {e}");
        if pipe {
            emit(&serde_json::json!({ "type": "error", "message": e }));
        }
        if std::io::stdin().is_terminal() && std::env::args().len() <= 1 {
            // Started by double-click: keep the window open long enough to read it.
            prompt("Press Enter to close.");
        }
        std::process::exit(1);
    }
}

fn devices() -> Result<(), String> {
    let list = capture::inputs()?;
    if list.is_empty() {
        println!("No audio inputs found.");
    }
    for (i, d) in list.iter().enumerate() {
        println!(
            "{:>2}. {}  ({} ch, {} Hz){}",
            i + 1,
            d.name,
            d.channels,
            d.rate,
            if d.is_default { "  [default]" } else { "" }
        );
    }
    Ok(())
}

fn devices_json() -> Result<(), String> {
    let list: Vec<_> = capture::inputs()?
        .into_iter()
        .map(|d| {
            serde_json::json!({
                "name": d.name,
                "channels": d.channels,
                "rate": d.rate,
                "default": d.is_default,
            })
        })
        .collect();
    println!("{}", serde_json::Value::Array(list));
    Ok(())
}

fn prompt(q: &str) -> String {
    print!("{q} ");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    s.trim().to_owned()
}

fn default_out() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.document_dir().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("OpenPresenter Listen")
}

fn listen(mut a: ListenArgs) -> Result<(), String> {
    let pipe = a.pipe;
    if pipe {
        a.no_remote = true;
        a.auto = false;
    }
    let interactive = !pipe && std::io::stdin().is_terminal();
    if a.device.is_none() && a.wav.is_none() && interactive {
        let list = capture::inputs()?;
        if list.len() > 1 {
            eprintln!("Audio inputs:");
            devices()?;
            let pick = prompt("Which input is the piano? (number, Enter = default):");
            if !pick.is_empty() {
                a.device = Some(pick);
            }
        }
    }
    let mut remote = None;
    if !a.no_remote {
        let url = match a.remote.clone() {
            Some(u) => u,
            None if interactive => {
                let guess = remote::guess_url();
                let u = prompt(&format!(
                    "OpenPresenter remote address (Enter = {guess}, - = don't read slides):"
                ));
                if u == "-" {
                    String::new()
                } else if u.is_empty() {
                    guess
                } else {
                    u
                }
            }
            None => remote::guess_url(),
        };
        if !url.is_empty() {
            let pin = match a.pin.clone() {
                Some(p) => p,
                None if interactive => {
                    prompt("Phone remote PIN (shown in OpenPresenter's Remote window):")
                }
                None => return Err("--pin is needed with the remote (or use --no-remote)".into()),
            };
            let mut r = Remote::new(&url, &pin);
            r.login()
                .map_err(|e| format!("{e}. Check the address and PIN, or run with --no-remote."))?;
            eprintln!("Connected to OpenPresenter at {} (read-only).", r.base());
            remote = Some(r);
        }
    }
    if remote.is_none() {
        eprintln!("Not reading slide changes: the recording will have no suggestions.");
    }
    let can_auto = remote.is_some();
    let threshold = if a.threshold > 1.0 {
        a.threshold / 100.0
    } else {
        a.threshold
    }
    .clamp(0.5, 1.0);
    let mut auto = a.auto;
    if auto && !can_auto {
        return Err("--auto needs the remote (it advances through it)".into());
    }
    if can_auto && !auto && interactive && std::env::args().len() <= 1 {
        let ans = prompt(&format!(
            "Advance slides automatically above {:.0}% confidence? (y/N):",
            threshold * 100.0
        ));
        auto = ans.eq_ignore_ascii_case("y") || ans.eq_ignore_ascii_case("yes");
    }

    let mut cap = match &a.wav {
        Some(w) => capture::from_wav(w)?,
        None => capture::open(a.device.as_deref(), a.channel)?,
    };
    let factor = factor_for(cap.rate);
    let rate = cap.rate / factor;
    let out_root = a.out.clone().unwrap_or_else(default_out);
    let refs_dir = a
        .refs
        .clone()
        .unwrap_or_else(|| out_root.join("references"));
    let session = jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d %H%M%S")
        .to_string();
    let mut output = Output::create(&out_root.join(&session))
        .map_err(|e| format!("couldn't create the session folder: {e}"))?;
    let wav_path = output.dir().join("audio.wav");
    let mut wav = hound::WavWriter::create(
        &wav_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .map_err(|e| format!("couldn't create {}: {e}", wav_path.display()))?;
    let (refs, notes) = Refs::load(&refs_dir, rate, a.refs_per == RefsPer::Verse);
    let known = refs.len();
    let mut engine = Engine::new(rate, refs, a.matching);
    let pipe_gone = AtomicBool::new(false);
    let write = |out: &mut Output, e: &Event| {
        if pipe && !matches!(e, Event::Status { .. }) && !emit(e) {
            // OpenPresenter has gone: nobody is listening any more.
            pipe_gone.store(true, Ordering::SeqCst);
        }
        if let Err(err) = out.write(e) {
            eprintln!("\ncouldn't write the log: {err}");
        }
    };
    write(
        &mut output,
        &Event::Start {
            t: 0.0,
            wall: jiff::ZonedDateTime::now().to_string(),
            version: env!("CARGO_PKG_VERSION").into(),
            mode: format!("listen ({})", a.matching.name()),
            device: format!(
                "{} ({} ch, {} Hz, channel {})",
                cap.name,
                cap.channels,
                cap.rate,
                if a.channel == 0 {
                    "mix".to_string()
                } else {
                    a.channel.to_string()
                }
            ),
            sample_rate: rate,
        },
    );
    for n in notes {
        write(&mut output, &Event::Note { t: 0.0, message: n });
    }
    eprintln!(
        "Listening to {} ({} Hz, recording at {rate} Hz).",
        cap.name, cap.rate
    );
    eprintln!("Saving to {}", output.dir().display());
    eprintln!("{known} reference(s) from earlier services. Press Ctrl+C to stop.\n");

    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        let _ = ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst));
    }

    // Slide changes from the remote, stamped with the audio clock, and the results
    // of advance requests.
    let (live_tx, live_rx) = crossbeam_channel::bounded::<FromRemote>(256);
    let (adv_tx, adv_rx) = crossbeam_channel::bounded::<AdvanceReq>(4);
    let pipe_tx = live_tx.clone();
    let poller = remote.map(|mut r| {
        let stop = stop.clone();
        let captured = cap.captured.clone();
        let raw_rate = f64::from(cap.rate);
        std::thread::Builder::new()
            .name("remote-poll".into())
            .spawn(move || poll(&mut r, &stop, &captured, raw_rate, &live_tx, &adv_rx))
    });
    if pipe {
        pipe_in(
            stop.clone(),
            cap.captured.clone(),
            f64::from(cap.rate),
            pipe_tx,
        );
    } else {
        drop(pipe_tx);
    }
    let auto_on = Arc::new(AtomicBool::new(auto));
    if auto {
        let msg = format!(
            "Auto-advance is ON above {:.0}% confidence (type a + Enter to turn it off).",
            threshold * 100.0
        );
        eprintln!("{msg}");
        write(
            &mut output,
            &Event::Note {
                t: 0.0,
                message: msg,
            },
        );
    } else if can_auto {
        eprintln!("Auto-advance is off (type a + Enter to turn it on).");
    }
    // Typed lines (a = auto on/off, q = stop, answers at the end), read on their own
    // thread so the loop never waits for the keyboard.
    let lines = interactive.then(stdin_lines);
    if interactive {
        eprintln!("Type q + Enter (or press Ctrl+C) to stop, t + Enter to retrain the live hymn.");
    }
    let mut last_auto: Option<Instant> = None;

    let mut dec = Decimator::new(factor);
    let mut raw = Vec::new();
    let mut mono = Vec::new();
    let mut last_flush = Instant::now();
    let mut last_print = Instant::now();
    let mut last_audio = Instant::now();
    let mut warned_stall = false;
    let mut dropped_seen = 0;
    let mut last_state = Instant::now();
    while !stop.load(Ordering::SeqCst) && !pipe_gone.load(Ordering::SeqCst) {
        if pipe && last_state.elapsed() >= PIPE_STATE_EVERY {
            last_state = Instant::now();
            let mut v = serde_json::to_value(engine.state()).unwrap_or_default();
            v["type"] = "state".into();
            if !emit(&v) {
                break;
            }
        }
        while let Some(line) = lines.as_ref().and_then(|l| l.try_recv().ok()) {
            if line.eq_ignore_ascii_case("q") {
                stop.store(true, Ordering::SeqCst);
            } else if line.eq_ignore_ascii_case("a") && can_auto {
                let on = !auto_on.load(Ordering::SeqCst);
                auto_on.store(on, Ordering::SeqCst);
                let message = format!("auto-advance turned {}", if on { "ON" } else { "off" });
                eprintln!("\n{}  {message}", clock(engine.now()));
                write(
                    &mut output,
                    &Event::Note {
                        t: engine.now(),
                        message,
                    },
                );
            } else if line.eq_ignore_ascii_case("t") {
                let on = !engine.training();
                engine.set_training(on);
                let message = format!(
                    "training turned {} (relearns the live hymn, replacing its references)",
                    if on { "ON" } else { "off" }
                );
                eprintln!("\n{}  {message}", clock(engine.now()));
                write(
                    &mut output,
                    &Event::Note {
                        t: engine.now(),
                        message,
                    },
                );
            }
        }
        while let Ok(m) = live_rx.try_recv() {
            match m {
                FromRemote::Live(t, s) => engine.push_live(t, s),
                FromRemote::Stop => stop.store(true, Ordering::SeqCst),
                FromRemote::Training(on) => {
                    engine.set_training(on);
                    let message = format!("training turned {}", if on { "ON" } else { "off" });
                    eprintln!("\n{}  {message}", clock(engine.now()));
                    write(
                        &mut output,
                        &Event::Note {
                            t: engine.now(),
                            message,
                        },
                    );
                }
                FromRemote::Note(message) => {
                    eprintln!("\n{message}");
                    write(
                        &mut output,
                        &Event::Note {
                            t: engine.now(),
                            message,
                        },
                    );
                }
                FromRemote::Advanced(req, done, message) => {
                    eprintln!(
                        "\n{}  {} {} -> {}: {message}",
                        clock(engine.now()),
                        if done { "ADVANCED" } else { "NOT ADVANCED" },
                        req.from,
                        req.to
                    );
                    write(
                        &mut output,
                        &Event::Advance {
                            t: engine.now(),
                            title: req.title,
                            from: req.from,
                            to: req.to,
                            done,
                            message,
                        },
                    );
                }
            }
        }
        while let Ok(e) = cap.errors.try_recv() {
            eprintln!("\naudio: {e}");
            write(
                &mut output,
                &Event::Note {
                    t: engine.now(),
                    message: format!("audio: {e}"),
                },
            );
        }
        raw.clear();
        let n = cap.consumer.slots();
        if n > 0
            && let Ok(chunk) = cap.consumer.read_chunk(n)
        {
            let (x, y) = chunk.as_slices();
            raw.extend_from_slice(x);
            raw.extend_from_slice(y);
            chunk.commit_all();
        }
        if raw.is_empty() {
            if !warned_stall && last_audio.elapsed() > Duration::from_secs(3) {
                warned_stall = true;
                let message = "no audio from the input for 3 s (unplugged?)".to_string();
                eprintln!("\n{message}");
                write(
                    &mut output,
                    &Event::Note {
                        t: engine.now(),
                        message,
                    },
                );
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        last_audio = Instant::now();
        warned_stall = false;
        mono.clear();
        dec.push(&raw, &mut mono);
        for s in &mono {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            if let Err(e) = wav.write_sample(v) {
                return Err(format!("couldn't write the recording: {e}"));
            }
        }
        for e in engine.push_samples(&mono) {
            if let Event::Suggest {
                id,
                title,
                group,
                position,
                to,
                held,
                confidence,
                ..
            } = &e
            {
                eprintln!(
                    "\n{}  SUGGEST next slide (end of {group}, confidence {:.0}%)",
                    clock(e.t()),
                    confidence * 100.0
                );
                if auto_on.load(Ordering::SeqCst) {
                    let req = AdvanceReq {
                        id: id.clone(),
                        title: title.clone(),
                        from: *position,
                        to: *to,
                    };
                    let skip = if *confidence < threshold {
                        Some(format!(
                            "confidence {:.0}% is below {:.0}%",
                            confidence * 100.0,
                            threshold * 100.0
                        ))
                    } else if *held {
                        Some("the output is frozen or blanked".to_string())
                    } else if last_auto.is_some_and(|l| l.elapsed() < MIN_AUTO_GAP) {
                        Some("too soon after the last auto-advance".to_string())
                    } else {
                        None
                    };
                    match skip {
                        Some(message) => write(
                            &mut output,
                            &Event::Advance {
                                t: e.t(),
                                title: req.title,
                                from: req.from,
                                to: req.to,
                                done: false,
                                message,
                            },
                        ),
                        None => {
                            last_auto = Some(Instant::now());
                            let _ = adv_tx.try_send(req);
                        }
                    }
                }
            }
            if let Event::Live { slide, .. } = &e {
                let what = slide.as_ref().map_or_else(
                    || "nothing".to_string(),
                    |s| format!("{} ({}/{}) | {}", s.group, s.position, s.total, s.title),
                );
                eprintln!("\n{}  live: {what}", clock(e.t()));
            }
            write(&mut output, &e);
        }
        let dropped = cap.dropped.load(Ordering::Relaxed);
        if dropped > dropped_seen {
            dropped_seen = dropped;
            write(
                &mut output,
                &Event::Note {
                    t: engine.now(),
                    message: format!("{dropped} samples dropped so far (processing fell behind)"),
                },
            );
        }
        if last_flush.elapsed() > Duration::from_secs(10) {
            last_flush = Instant::now();
            let _ = wav.flush();
        }
        if last_print.elapsed() > Duration::from_secs(1) {
            last_print = Instant::now();
            eprint!(
                "\r{}  level {:>4.0} dB  {:<90}",
                clock(engine.now()),
                engine.level_db(),
                engine.describe()
            );
            let _ = std::io::stderr().flush();
        }
    }
    eprintln!("\nStopping...");
    drop(cap);
    if let Some(Ok(p)) = poller {
        let _ = p.join();
    }
    for e in engine.finish() {
        write(&mut output, &e);
    }
    write(&mut output, &Event::Stop { t: engine.now() });
    wav.finalize()
        .map_err(|e| format!("couldn't finish the recording: {e}"))?;
    let dir = output.dir().to_path_buf();
    let summary = output
        .finish()
        .map_err(|e| format!("couldn't write the summary: {e}"))?;
    eprintln!("\n{summary}");
    // Ask what to keep (testing runs often shouldn't teach it anything).
    let ask = |q: &str| -> Option<bool> {
        let l = lines.as_ref()?;
        print!("{q} ");
        let _ = std::io::stdout().flush();
        let ans = l.recv().ok()?;
        Some(!(ans.eq_ignore_ascii_case("n") || ans.eq_ignore_ascii_case("no")))
    };
    let new_refs = engine.refs.new_count();
    let retrained = engine.refs.retrained();
    let save_refs = if new_refs == 0 {
        false
    } else if a.discard_refs {
        // Training was asked for explicitly: keep what it relearned.
        !retrained.is_empty()
    } else {
        ask(&format!(
            "Save the {new_refs} reference(s) learned in this run for next time? (Y/n):"
        ))
        .unwrap_or(true)
    };
    if save_refs {
        let saved = engine
            .refs
            .save_new(&refs_dir, rate, &session, a.discard_refs);
        if !retrained.is_empty() {
            eprintln!(
                "Retrained: {} (earlier references moved to {})",
                retrained.join(", "),
                refs_dir.join("_replaced").display()
            );
        }
        eprintln!(
            "Saved {} reference(s) into {}",
            saved.len(),
            refs_dir.display()
        );
    } else if new_refs > 0 {
        eprintln!("References from this run were not saved.");
    }
    let keep = !a.discard_recording
        && ask(&format!("Keep this recording ({})? (Y/n):", dir.display())).unwrap_or(true);
    if keep {
        eprintln!("Saved: {}", dir.display());
        eprintln!("Open audio.wav in Audacity, then File > Import > Labels... > labels.txt.");
    } else {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => eprintln!("Recording deleted."),
            Err(e) => eprintln!("Couldn't delete {}: {e}", dir.display()),
        }
    }
    if std::env::args().len() <= 1 {
        let _ = ask("Press Enter to close.");
    }
    Ok(())
}

/// Lines typed in the console, trimmed. The reader thread ends at end of input.
fn stdin_lines() -> crossbeam_channel::Receiver<String> {
    let (tx, rx) = crossbeam_channel::bounded(32);
    let _ = std::thread::Builder::new()
        .name("keys".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut errors = 0;
            loop {
                let mut s = String::new();
                match stdin.lock().read_line(&mut s) {
                    Ok(0) => return,
                    Ok(_) => {
                        if tx.send(s.trim().to_owned()).is_err() {
                            return;
                        }
                    }
                    // Ctrl+C can interrupt a console read on Windows; keep listening.
                    Err(_) if errors < 50 => {
                        errors += 1;
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => return,
                }
            }
        });
    rx
}

/// How often pipe mode reports its state.
const PIPE_STATE_EVERY: Duration = Duration::from_millis(250);

/// One JSON line on stdout (pipe mode). False once stdout is gone.
fn emit(v: &impl serde::Serialize) -> bool {
    let Ok(mut line) = serde_json::to_string(v) else {
        return true;
    };
    line.push('\n');
    let mut out = std::io::stdout().lock();
    out.write_all(line.as_bytes())
        .and_then(|()| out.flush())
        .is_ok()
}

/// A line from OpenPresenter on stdin (pipe mode).
#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PipeIn {
    /// The live slide changed (or nothing is live).
    Live {
        slide: Option<LiveSlide>,
    },
    /// OpenPresenter advanced on a suggestion, or decided not to (logged).
    Advanced {
        title: String,
        from: usize,
        to: usize,
        done: bool,
        message: String,
    },
    Stop,
    /// Relearn the live hymn, replacing its references (see `Engine::set_training`).
    Training {
        on: bool,
    },
}

/// Read OpenPresenter's lines until `stop`, the end of stdin, or an error; then stop.
fn pipe_in(
    stop: Arc<AtomicBool>,
    captured: Arc<std::sync::atomic::AtomicU64>,
    raw_rate: f64,
    tx: crossbeam_channel::Sender<FromRemote>,
) {
    let _ = std::thread::Builder::new()
        .name("pipe-in".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                let m = match serde_json::from_str::<PipeIn>(&line) {
                    Ok(PipeIn::Stop) => break,
                    Ok(PipeIn::Training { on }) => FromRemote::Training(on),
                    Ok(PipeIn::Live { slide }) => {
                        let t = captured.load(Ordering::Relaxed) as f64 / raw_rate;
                        FromRemote::Live(t, slide)
                    }
                    Ok(PipeIn::Advanced {
                        title,
                        from,
                        to,
                        done,
                        message,
                    }) => FromRemote::Advanced(
                        AdvanceReq {
                            id: String::new(),
                            title,
                            from,
                            to,
                        },
                        done,
                        message,
                    ),
                    Err(e) => FromRemote::Note(format!("unreadable line from OpenPresenter: {e}")),
                };
                let _ = tx.try_send(m);
            }
            // In order, after everything sent before it (a blocking send: it must arrive).
            if tx.send(FromRemote::Stop).is_err() {
                stop.store(true, Ordering::SeqCst);
            }
        });
}

/// Never auto-advance twice within this long.
const MIN_AUTO_GAP: Duration = Duration::from_secs(3);

enum FromRemote {
    Live(f64, Option<LiveSlide>),
    Note(String),
    /// The request, whether the slide was changed, and why (not).
    Advanced(AdvanceReq, bool, String),
    /// OpenPresenter said stop, or closed the pipe (pipe mode).
    Stop,
    /// Training on/off (pipe mode, or t + Enter).
    Training(bool),
}

/// Poll the remote until `stop`; handle advance requests as they come.
fn poll(
    r: &mut Remote,
    stop: &AtomicBool,
    captured: &std::sync::atomic::AtomicU64,
    raw_rate: f64,
    tx: &crossbeam_channel::Sender<FromRemote>,
    adv: &crossbeam_channel::Receiver<AdvanceReq>,
) {
    let mut last: Option<Option<LiveSlide>> = None;
    let mut failing = false;
    while !stop.load(Ordering::SeqCst) {
        match r.live() {
            Ok(s) => {
                if failing {
                    failing = false;
                    let _ = tx.try_send(FromRemote::Note("remote reachable again".into()));
                }
                if last.as_ref() != Some(&s) {
                    let t = captured.load(Ordering::Relaxed) as f64 / raw_rate;
                    let _ = tx.try_send(FromRemote::Live(t, s.clone()));
                    last = Some(s);
                }
                if let Ok(req) = adv.recv_timeout(Duration::from_millis(150)) {
                    let (done, why) = advance(r, &req);
                    let _ = tx.try_send(FromRemote::Advanced(req, done, why));
                }
            }
            Err(RemoteError::Refused(m)) => {
                let _ = tx.try_send(FromRemote::Note(format!(
                    "{m}; no more slide changes will be logged"
                )));
                return;
            }
            Err(RemoteError::Failed(m)) => {
                if !failing {
                    failing = true;
                    let _ = tx.try_send(FromRemote::Note(m));
                }
                // Requests made while the remote is down are dropped, never queued.
                while adv.try_recv().is_ok() {}
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

fn replay(a: &ReplayArgs) -> Result<(), String> {
    let wav_path = a.session.join("audio.wav");
    let events_path = a.session.join("events.jsonl");
    let mut reader = hound::WavReader::open(&wav_path)
        .map_err(|e| format!("couldn't open {}: {e}", wav_path.display()))?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.bits_per_sample != 16 {
        return Err("audio.wav isn't an oplisten recording (mono 16-bit)".into());
    }
    let rate = spec.sample_rate;
    let text = std::fs::read_to_string(&events_path)
        .map_err(|e| format!("couldn't read {}: {e}", events_path.display()))?;
    let refs = match &a.refs {
        Some(d) => Refs::load(d, rate, a.refs_per == RefsPer::Verse).0,
        None => Refs::empty(a.refs_per == RefsPer::Verse),
    };
    let mut engine = Engine::new(rate, refs, a.matching);
    let mut lives = 0;
    for line in text.lines() {
        if let Ok(Event::Live { t, slide }) = serde_json::from_str::<Event>(line) {
            engine.push_live(t, slide);
            lives += 1;
        }
    }
    let stamp = jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d %H%M%S")
        .to_string();
    let mut output = Output::create(
        &a.session
            .join(format!("replay {stamp} {}", a.matching.name())),
    )
    .map_err(|e| format!("couldn't create the replay folder: {e}"))?;
    let _ = output.write(&Event::Start {
        t: 0.0,
        wall: jiff::ZonedDateTime::now().to_string(),
        version: env!("CARGO_PKG_VERSION").into(),
        mode: format!("replay ({})", a.matching.name()),
        device: wav_path.display().to_string(),
        sample_rate: rate,
    });
    println!(
        "Replaying {} ({lives} slide changes)...",
        a.session.display()
    );
    let mut buf = Vec::with_capacity(8192);
    let mut samples = reader.samples::<i16>();
    loop {
        buf.clear();
        for s in samples.by_ref().take(8192) {
            buf.push(f32::from(s.map_err(|e| format!("bad audio.wav: {e}"))?) / 32768.0);
        }
        if buf.is_empty() {
            break;
        }
        for e in engine.push_samples(&buf) {
            let _ = output.write(&e);
        }
    }
    for e in engine.finish() {
        let _ = output.write(&e);
    }
    let _ = output.write(&Event::Stop { t: engine.now() });
    if let Some(d) = &a.save_refs {
        let name = a
            .session
            .file_name()
            .map_or_else(|| "replay".into(), |n| n.to_string_lossy().into_owned());
        let saved = engine.refs.save_new(d, rate, &name, false);
        println!("Saved {} reference(s) into {}", saved.len(), d.display());
    }
    let dir = output.dir().to_path_buf();
    let summary = output
        .finish()
        .map_err(|e| format!("couldn't write the summary: {e}"))?;
    println!("\n{summary}");
    println!("Saved: {}", dir.display());
    Ok(())
}
