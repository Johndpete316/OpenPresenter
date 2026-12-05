//! `oplisten`: listen to the piano, record it, and log where the slides would have
//! been advanced. Read-only: it never controls OpenPresenter.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};

use listen::capture;
use listen::dsp::{Decimator, factor_for};
use listen::engine::{Engine, Event, LiveSlide, Refs};
use listen::output::{Output, clock};
use listen::remote::{self, Remote, RemoteError};

#[derive(Parser)]
#[command(
    name = "oplisten",
    version,
    about = "Listens to the piano feed during worship, records it, and logs where it would advance the slides. It never controls OpenPresenter."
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
    Devices,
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
}

#[derive(Args)]
struct ReplayArgs {
    /// A session folder (with audio.wav and events.jsonl).
    session: PathBuf,
    /// Start with the references in this folder instead of none.
    #[arg(long)]
    refs: Option<PathBuf>,
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.cmd {
        Some(Cmd::Devices) => devices(),
        Some(Cmd::Listen(a)) => listen(a),
        Some(Cmd::Replay(a)) => replay(&a),
        None => listen(cli.listen),
    };
    if let Err(e) = result {
        eprintln!("oplisten: {e}");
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
    let interactive = std::io::stdin().is_terminal();
    if a.device.is_none() && interactive {
        let list = capture::inputs()?;
        if list.len() > 1 {
            println!("Audio inputs:");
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
            println!("Connected to OpenPresenter at {} (read-only).", r.base());
            remote = Some(r);
        }
    }
    if remote.is_none() {
        println!("Not reading slide changes: the recording will have no suggestions.");
    }

    let mut cap = capture::open(a.device.as_deref(), a.channel)?;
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
    let (refs, notes) = Refs::load(&refs_dir, rate);
    let known = refs.len();
    let mut engine = Engine::new(rate, refs);
    let write = |out: &mut Output, e: &Event| {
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
            mode: "listen".into(),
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
    println!(
        "Listening to {} ({} Hz, recording at {rate} Hz).",
        cap.name, cap.rate
    );
    println!("Saving to {}", output.dir().display());
    println!("{known} reference(s) from earlier services. Press Ctrl+C to stop.\n");

    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        let _ = ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst));
    }

    // Slide changes from the remote, stamped with the audio clock.
    let (live_tx, live_rx) =
        crossbeam_channel::bounded::<Result<(f64, Option<LiveSlide>), String>>(256);
    let poller = remote.map(|mut r| {
        let stop = stop.clone();
        let captured = cap.captured.clone();
        let raw_rate = f64::from(cap.rate);
        std::thread::Builder::new()
            .name("remote-poll".into())
            .spawn(move || {
                let mut last: Option<Option<LiveSlide>> = None;
                let mut failing = false;
                while !stop.load(Ordering::SeqCst) {
                    match r.live() {
                        Ok(s) => {
                            if failing {
                                failing = false;
                                let _ = live_tx.try_send(Err("remote reachable again".into()));
                            }
                            if last.as_ref() != Some(&s) {
                                let t = captured.load(Ordering::Relaxed) as f64 / raw_rate;
                                let _ = live_tx.try_send(Ok((t, s.clone())));
                                last = Some(s);
                            }
                            std::thread::sleep(Duration::from_millis(150));
                        }
                        Err(RemoteError::Refused(m)) => {
                            let _ = live_tx.try_send(Err(format!(
                                "{m}; no more slide changes will be logged"
                            )));
                            return;
                        }
                        Err(RemoteError::Failed(m)) => {
                            if !failing {
                                failing = true;
                                let _ = live_tx.try_send(Err(m));
                            }
                            std::thread::sleep(Duration::from_secs(2));
                        }
                    }
                }
            })
    });

    let mut dec = Decimator::new(factor);
    let mut raw = Vec::new();
    let mut mono = Vec::new();
    let mut last_flush = Instant::now();
    let mut last_print = Instant::now();
    let mut last_audio = Instant::now();
    let mut warned_stall = false;
    let mut dropped_seen = 0;
    while !stop.load(Ordering::SeqCst) {
        while let Ok(m) = live_rx.try_recv() {
            match m {
                Ok((t, s)) => engine.push_live(t, s),
                Err(message) => {
                    eprintln!("\n{message}");
                    write(
                        &mut output,
                        &Event::Note {
                            t: engine.now(),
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
                group, confidence, ..
            } = &e
            {
                eprintln!(
                    "\n{}  SUGGEST next slide (end of {group}, confidence {:.0}%)",
                    clock(e.t()),
                    confidence * 100.0
                );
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
    let saved = engine.refs.save_new(&refs_dir, rate, &session);
    wav.finalize()
        .map_err(|e| format!("couldn't finish the recording: {e}"))?;
    let dir = output.dir().to_path_buf();
    let summary = output
        .finish()
        .map_err(|e| format!("couldn't write the summary: {e}"))?;
    println!("\n{summary}");
    println!(
        "Learned {} new reference(s) into {}",
        saved.len(),
        refs_dir.display()
    );
    println!("Saved: {}", dir.display());
    println!("Open audio.wav in Audacity, then File > Import > Labels... > labels.txt.");
    if interactive && std::env::args().len() <= 1 {
        prompt("Press Enter to close.");
    }
    Ok(())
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
        Some(d) => Refs::load(d, rate).0,
        None => Refs::default(),
    };
    let mut engine = Engine::new(rate, refs);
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
    let mut output = Output::create(&a.session.join(format!("replay {stamp}")))
        .map_err(|e| format!("couldn't create the replay folder: {e}"))?;
    let _ = output.write(&Event::Start {
        t: 0.0,
        wall: jiff::ZonedDateTime::now().to_string(),
        version: env!("CARGO_PKG_VERSION").into(),
        mode: "replay".into(),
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
    let dir = output.dir().to_path_buf();
    let summary = output
        .finish()
        .map_err(|e| format!("couldn't write the summary: {e}"))?;
    println!("\n{summary}");
    println!("Saved: {}", dir.display());
    Ok(())
}
