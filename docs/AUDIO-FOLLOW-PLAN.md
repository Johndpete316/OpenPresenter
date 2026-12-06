---
title: Audio follow (auto-advance from live piano)
status: phase 1 listen-only prototype built (crates/listen, docs/oplisten.md)
date: 2026-12-05
tags: [openpresenter, plan, audio]
---
# Audio follow: auto-advance hymn slides from the live piano
> [!important] Hard rule
> The main event loop, the core thread and the output must never be put at risk. Every design choice below is judged against that first. If a part can't be made safe, that part is dropped; if the whole idea can't, the idea is dropped.
## 1. The idea in one paragraph
A separate helper program listens to the piano feed from the mixer (USB audio interface or line-in on the show PC). It knows which hymn is live (from the playlist), compares what it hears against a reference for that tune, works out where in the tune the pianist is, and when the music crosses a slide boundary it *suggests* the next slide. The main program decides whether to act on the suggestion, using the same command path as the clicker. The operator always wins: any manual input takes over, and anything uncertain falls back to manual.
## Decisions from John (2026-12-05)
- Piano is acoustic; the digital mixer can send it direct to the PC, so a clean feed is available.
- The pianist always starts the hymn. Key change on the last verse happens sometimes, not always.
- One verse per slide. Goal: advance at the end of each verse or chorus, without needing to know which verse it is. This removes the verse-counting problem from §3.2: each slide is one pass of a part, and the slide's group name says which part.
- After the first recorded runs (2026-12-05): never suggest moving onto a blank slide (holds and repeats vary); add opt-in auto-advance above 95% confidence. Done in `oplisten` through the phone remote's existing `goto` endpoint, with a re-check of the live slide right before sending. The core compare-and-set `AutoAdvance` (§2.3) is still the right fix for the small remaining race if this moves into the app.
- First build: a stand-alone program that only listens, records and logs suggestions; John reviews the recordings after the service. Built as `oplisten` ([[oplisten]]): it reads slide changes from the phone remote (read-only), learns each part from its first pass, and follows later passes.
## 2. Isolation: the centerpiece
### 2.1 Why a separate process, not just a thread
- A thread is not enough. The app already survives a *panic* on a non-critical thread (`crash::CRITICAL_THREADS`), but an audio driver crash, a stack overflow, an abort, an out-of-memory or a bug in native code (audio drivers, ONNX Runtime) kills the **whole process**, output included.
- USB audio drivers are the least trustworthy code on a show PC. They must never be loaded into `openpresenter.exe`.
- So: a new executable, `oplisten.exe`, owns audio capture, DSP and alignment. `openpresenter.exe` only reads small text messages from it.
### 2.2 The pieces
```
 mixer ─USB─► oplisten.exe (separate process, below-normal priority, Job Object limits)
               ├─ capture callback (cpal/WASAPI) ──► lock-free SPSC ring (rtrb, fixed size)
               ├─ dsp thread: features (chroma / log-spectral energy) every 20-50 ms
               ├─ follower thread: online alignment + verse/slide tracking
               └─ stdout: one JSON line per event (Suggest / Status / Heartbeat)
                        │  pipe (bytes only)
 openpresenter.exe      ▼
   listen-bridge thread (non-critical, new)
     ├─ reads lines (length-capped), parses, drops anything malformed
     ├─ watchdog: heartbeat, restart with backoff, give up after N crashes
     ├─ gate: enabled? live hymn matches? confidence? rate limit? operator idle?
     ├─ Command::AutoAdvance { presentation, from, to }  ──► core (existing CoreHandle)
     └─ status into an atomic cell the UI reads when it redraws anyway
   core thread: applies AutoAdvance only if live position == from (compare-and-set)
   main / raster / output-render: unchanged
```
### 2.3 Isolation rules (each one is a go/no-go item)
- **No audio, DSP or ML code in `openpresenter.exe`.** It doesn't link cpal, rustfft, ONNX or any driver. The app builds and runs identically if `oplisten.exe` is missing.
- **The main (winit) thread never touches the helper.** No pipes, no process handles, no waits. The bridge thread does all of it.
- **The bridge is not show-critical.** If it panics, the existing hook writes a report, shows a toast, and the show carries on (it's not in `CRITICAL_THREADS`).
- **Nothing blocks.** The bridge reads stdout on its own thread; writes to the helper's stdin go through a bounded channel with `try_send` (drop if full). A hung helper can't stall anything.
- **Bounded everywhere.** Fixed-size audio ring; bounded channels; max line length (e.g. 4 KB) and max message rate on the bridge; anything over the limit is dropped and counted.
- **Commands only through the core.** The bridge sends one new command through the existing `CoreHandle::send`. No new access to `ShowState`, no shared mutable state.
- **Compare-and-set advance.** `Command::Next` is relative, so a late suggestion arriving after the operator already pressed Next would skip a slide. The new `Command::AutoAdvance { presentation, from, to }` only moves if the live slide is still `from` and `to == from + 1` in play order; otherwise it's ignored and logged. This check runs inside the core, so there is no race.
- **Rate limits.** At most one auto-advance per ~1.5 s and one step at a time; never a jump. This also protects the core channel (it's unbounded) and the snapshot fan-out to raster, UI and phones.
- **No UI wake-ups.** Listener status is *not* put into `ShowState` (that would cause extra publishes). The bridge writes it to an atomic/`arc-swap` cell; the operator UI reads it on redraws it already does, plus at most a 2 Hz repaint while the indicator is visible.
- **Resource caps on the helper.** Started inside a Windows Job Object: kill-on-close (dies with the app), memory limit (e.g. 300 MB), CPU rate cap (e.g. 15%), `BELOW_NORMAL_PRIORITY_CLASS`. It can never starve `output-render` or the UI.
- **Watchdog.** Heartbeat every 500 ms. No heartbeat for 2 s = "stale": suggestions are ignored, indicator turns grey, process is killed and restarted with backoff (1 s, 5 s, 30 s). After 3 failures in a service the feature switches itself off with one toast.
- **Off by default, two kill switches.** A setting (off by default) and a hotkey / toolbar toggle "Auto: on/off" that takes effect instantly. Optionally a cargo feature so a build without it has no bridge code at all.
- **Fail-safe is "do nothing".** Every failure mode (no audio, low confidence, wrong hymn, helper crash) ends in exactly today's behaviour: the operator advances by hand.
### 2.4 What touches the existing code (small, reviewable)
| Where | Change | Risk to the show path |
|---|---|---|
| `crates/core` | `Command::AutoAdvance { presentation, from, to }`, compare-and-set, unit tests in `tests/actor.rs` | Tiny, pure, tested like every other command |
| `crates/app` | `listen.rs`: spawn helper in a Job Object, bridge thread, gate, watchdog | Isolated thread, not show-critical |
| `crates/app` UI | Indicator + toggle in toolbar; settings page (device, threshold, on/off); per-presentation "tune" link | Draw-only, reads an atomic cell |
| new `crates/listen` | `oplisten.exe`: capture, features, alignment, protocol | Separate process |
| new `crates/listen-proto` | Shared message types (serde) so both sides agree | None |
| Storage | `%APPDATA%\OpenPresenter\listen\` tunes, slide maps, recordings | No `.pro6` changes; files stay byte-exact |
## 3. Feasibility: the honest version
### 3.1 What's solved
- **Following a known piece on piano is a mature research problem.** The ISMIR 2025 *Matchmaker* library compares online DTW (Dixon, Arzt) and HMM followers on real piano audio: the online DTW methods align about 87-93% of beats within 2 s, with mean errors around 90-150 ms, and run in about 1-3 ms per frame (feature + alignment) on ordinary PCs. Its log-spectral-energy feature did slightly better than chroma. ([paper](https://arxiv.org/html/2510.10087v1))
- **Hymns are easier than that test material**: homophonic four-part harmony, steady tempo, short and highly repetitive, played by the same pianist most weeks.
- **We don't need to recognise the hymn.** The playlist already says which hymn is live. The listener only has to answer "has the music reached the end of this slide's lines?" That's a much smaller problem than song identification.
- **CPU cost is trivial.** 12-24 numbers every 20-50 ms; a tune reference is a few thousand frames. No GPU, no ML needed for the first versions.
### 3.2 What's genuinely hard
| Problem | Why it hurts | Mitigation |
|---|---|---|
| **Verses repeat the same tune** | The music position says "line 3 of the tune", not "verse 2". Lose count once and every later slide is wrong | Count passes: a pass ends at the final cadence (tune end + pause/restart at the top). Arrangement gives the expected verse order. Re-anchor on every manual action (the listener sees the live slide in each snapshot). Never advance across a verse boundary below a high confidence; optionally require the operator to take each new verse by hand ("within-verse only" mode) |
| **Introductions** | Pianist may play the whole tune, the last line, or just a chord before verse 1 | Slide 1 is put live by the operator anyway. Model the intro as an extra pass that maps to "title/blank" slides; teach-mode learns this church's habit per tune |
| **Interludes, modulation up a key for the last verse, reharmonised last verse** | Alignment drifts or loses track | Transposition search (±1-2 semitones) on chroma; treat a long low-confidence stretch as "lost": stop suggesting and wait for the operator |
| **Rubato, fermatas, ritardando at the end** | Timing changes | Online DTW absorbs tempo changes; fermatas are where slide changes *don't* happen, which helps |
| **Congregation singing bleed** | If the feed is a room mic, voices dominate | Use a direct piano channel (aux send / direct out / digital piano line out), never a room mic. Voices on the same melody are mostly harmless for chroma |
| **Pianist improvises or plays a different arrangement** | Reference doesn't match | Use the church's own pianist as the reference (teach mode, §5). Detect mismatch → manual |
| **A visibly wrong lyric is worse than a late one** | Trust is lost after one bad jump | Suggest-only mode first; only one step at a time; compare-and-set; high thresholds; easy instant off |
| **Song identity** | The live presentation may not have a tune linked | Feature only works for presentations with a linked tune; others are manual as today |
### 3.3 Verdict
- **Within a verse:** likely to work well, especially with the church's own pianist as the reference.
- **Across verses:** the risky part. Plan for "suggest" first, then "auto within verse, operator confirms each new verse", and only then full auto if the logs show it never miscounts.
- **Fully automatic hymn identification from a library:** possible later, not needed, and not in scope until the rest works.
## 4. How it works (algorithm sketch)
1. **Capture**: cpal on WASAPI shared mode, the interface's input channel, mono, 22.05 or 44.1 kHz. The cpal callback only copies samples into the ring; no allocation, no locks.
2. **Features**: STFT (2048 window, ~20-50 ms hop) → chroma (12 bins) and/or log-spectral energy, normalised. Start with chroma (transposition search is easy); try LSE as Matchmaker suggests.
3. **Reference per tune**: one pass of the tune as a feature sequence, from (a) a recording of this pianist (best), or (b) MIDI/ABC rendered to "symbolic chroma" directly from notes (no synthesiser needed).
4. **Online alignment**: Dixon-style online time warping (OLTW) against the reference with a bounded search window; output position (0-1 through the tune) + a confidence (path cost vs. a running baseline).
5. **Verse tracker**: a tiny state machine on top: `Intro → Verse(n, pos) → Gap → Verse(n+1, 0) … → End`, using cadence + restart detection and the arrangement's expected verse count.
6. **Slide map**: per presentation, the tune position where each slide ends, e.g. `Verse 1: slide 1 ends at 0.25, slide 2 at 0.5…`. Learned in teach mode (median of where the operator actually pressed Next over a few services), or estimated from line counts as a fallback.
7. **Suggest**: when `pos` passes the current slide's end (minus a small lead, since operators change slightly early), emit `Suggest { presentation, from, to, confidence }`.
## 5. Hymn reference data (ingestion)
### 5.1 Sources, best first
- **Teach mode (recommended main source).** With the helper in record-only mode, the operator runs the service as normal. The helper records the piano feed and the bridge logs each manual slide change with a timestamp. After the service, a tool cuts one clean verse per hymn into a reference and learns the slide map. No copyright question (it's the church's own performance, kept on the church PC), and it matches the actual piano, pianist and arrangement.
- **MIDI / ABC of the tune (bootstrap).** Useful before a hymn has been recorded. Public-domain options: the Open Hymnal Project (ABC, ~290 hymns, mostly public domain, also mirrored as a [dataset](https://huggingface.co/datasets/noahtye/openhymnal)); CCEL/Cyber Hymnal MIDI ([CCEL](https://ccel.org/cceh/index.htm); check terms per file); hymnary.org to find tune names and which tunes are public domain.
- **The church's own hymnal.** Tunes from 1930 and earlier are public domain in the US, but a modern hymnal's *harmonisation or engraving* may still be copyrighted. Fine to use locally for feature extraction; don't ship that data in the installer or the repo.
### 5.2 Storage
- `%APPDATA%\OpenPresenter\listen\tunes\<TUNE-NAME>.toml` + `.feat` (binary features, a few hundred KB at most).
- `%APPDATA%\OpenPresenter\listen\maps.toml`: presentation (path + `.pro6` document UUID) → tune name, transposition, intro habit, slide map.
- Nothing written into `.pro6` files, so round-trips stay byte-exact.
- An ingestion CLI (`oplisten ingest file.mid --tune NICAEA`, `oplisten learn <recording> <slide-log>`) so none of this needs UI at first.
## 6. Libraries and licences (repo is GPL-3.0-only)
| Purpose | Candidate | Licence | GPL-3.0 OK? | Notes |
|---|---|---|---|---|
| Audio capture | `cpal` 0.18 | Apache-2.0 | Yes | WASAPI default on Windows; ASIO optional ([docs](https://docs.rs/crate/cpal/0.18.1)) |
| Lock-free ring buffer | `rtrb` | MIT / Apache-2.0 | Yes | SPSC, wait-free, for callback → DSP |
| FFT | `rustfft` / `realfft` | MIT / Apache-2.0 | Yes | Chroma / LSE features |
| MIDI files | `midly` | Unlicense | Yes | Read reference MIDI |
| WAV record / replay | `hound` | Apache-2.0 | Yes | Teach mode and offline tests |
| Shared state for UI indicator | `arc-swap` | MIT / Apache-2.0 | Yes | Or plain atomics |
| Job Object / process limits | `win32job` or `windows` | MIT / (MIT/Apache-2.0) | Yes | `windows` needs `unsafe`: keep it in one module like the GL/mpv FFI, or use `win32job` |
| ML transcription (later, optional) | Spotify Basic Pitch via `ort` (ONNX Runtime) | Apache-2.0 / MIT | Yes | Only if alignment alone isn't enough; in the helper process only ([repo](https://github.com/spotify/basic-pitch)) |
| ASIO | Steinberg ASIO SDK | Now dual-licensed incl. GPLv3 ([heise](https://heise.de/-10963451)) | Yes now | Avoid anyway at first: extra driver risk and build complexity; WASAPI is enough here |
| Python prototype only | librosa (ISC), Matchmaker (licence not stated on its docs, check before reusing code) | — | Lab only | Not shipped; we write our own OLTW from the papers |
| **Avoid** | Essentia (AGPL-3.0), madmom models (CC BY-NC-SA), Chromaprint (fingerprints exact recordings, wrong tool) | — | No / not useful | |
Every new dependency gets the licence check in `docs/LICENSING.md` and a line in `packaging/THIRD-PARTY.txt`.
## 7. Operator experience
- Toolbar indicator: **Off** / **Listening** (grey) / **Following v2, 60%** (green) / **Lost** (amber) / **Helper down** (red).
- Modes: `Off` → `Suggest` (Next button pulses, nothing moves) → `Auto within verse` → `Auto`.
- Any manual Next/Prev/GoTo/clicker press pauses auto for the current hymn for a few seconds and re-anchors the listener. A dedicated key turns auto off for the rest of the hymn.
- No auto-advance while frozen, blanked, editing the live presentation, or on a non-hymn item.
- Settings: input device and channel, input level meter, confidence threshold, lead time, mode.
## 8. Milestones
### Phase 0: offline lab (no app changes at all)
- Record the piano feed for 2-3 services (mixer USB → any laptop, Audacity). Mark slide changes as Audacity labels by hand, or capture them from the app log if it records them (check; if not, a one-line log on live slide change is a separate tiny PR).
- Python notebook (librosa + Matchmaker or a hand-written OLTW): reference from MIDI and from verse 1 of the recording; predict slide changes; compare with the real ones.
- **Exit criteria:** within-verse slide changes predicted within ±1 s for ≥95% of changes on hymns with a recorded reference; verse count never wrong on the test set. If this fails, stop here; nothing in the app changed.
### Phase 1: `oplisten.exe` standalone, read-only (built, see [[oplisten]])
- Rust helper with cpal capture, features, OLTW, verse tracker, JSON lines on stdout; CLI to replay WAV files for repeatable tests; ingestion CLI.
- Run it beside the app on the show PC during a service, writing suggestions to a log only. Compare with the operator's actual presses afterwards.
- **Exit:** same numbers as phase 0, live, with no glitches in the app (perf numbers in `docs/perf.md` unchanged), helper CPU <5%.
### Phase 2: bridge in suggest mode (built 2026-12-05, see [[oplisten#In OpenPresenter]])
- As built: Listen/Auto toolbar toggles, confidence on the Listen button, Settings → Audio follow, F6 for Auto. The Job Object was replaced by closing oplisten's stdin (it exits at end of input), so no `unsafe` was needed. Auto is available here already, behind its own toggle and threshold.
- `Command::AutoAdvance` (compare-and-set) with tests; bridge thread, watchdog, Job Object, indicator, toggle; the Next button pulses on a suggestion. **Nothing moves by itself.**
- Fault drills: kill the helper mid-hymn, pull the USB interface, flood stdout with junk, hang the helper, feed silence and noise. In every case the show is unaffected.
- **Exit:** a month of services with suggestions logged against manual presses; agreement ≥98% within a verse.
### Phase 3: auto within a verse
- Auto-advances inside a verse; the operator takes each new verse (or confirms with one press).
- **Exit:** no wrong advance over several services.
### Phase 4: full auto (only if phase 3 logs justify it)
- Verse boundaries automatic above a high threshold; teach mode refines slide maps each week.
### Phase 5: optional extras
- Identify the hymn from the library when nothing is linked; Basic Pitch transcription for messy feeds; other instruments.
## 9. Go / no-go checklist
### Must hold, or the idea is out
- [ ] `openpresenter.exe` contains no audio capture, DSP, ML or driver code.
- [ ] Helper crash, hang, junk output, or a missing helper never affects output, UI or core (fault drills pass).
- [ ] Main thread does no helper I/O; bridge thread is not show-critical.
- [ ] Core change is only `AutoAdvance` with compare-and-set, covered by tests.
- [ ] Rate limit and single-step rule enforced in the bridge *and* the core.
- [ ] Slide-change latency in `docs/perf.md` unchanged with the helper running.
- [ ] Feature off by default; one key turns it off instantly.
### Must hold to move past suggest mode
- [ ] Phase 0 accuracy targets met on real recordings from this church.
- [ ] A clean direct piano feed is available from the mixer.
- [ ] Verse count never wrong over the test services.
- [ ] Operator (and pianist) are comfortable with it.
### Reasons to stop
- Accuracy can't reach the targets with the church's real feed and pianist.
- The pianist's style varies too much week to week for references to hold.
- Any isolation item above turns out to need code in the main process.
## 10. Open questions for John
- Is there a direct piano channel on the mixer (aux, direct out, USB multitrack), and is the piano acoustic or digital?
- How does the pianist usually introduce a hymn (whole verse, last line, a chord)? Do they modulate up for the last verse?
- How many hymns are in regular rotation (to size the reference library)?
- Would "auto within a verse, operator takes each verse" already be worth having?
## Sources
- Matchmaker: real-time piano score following (ISMIR 2025): https://arxiv.org/html/2510.10087v1
- cpal 0.18 (Apache-2.0, WASAPI/ASIO): https://docs.rs/crate/cpal/0.18.1
- Spotify Basic Pitch (Apache-2.0, ONNX): https://github.com/spotify/basic-pitch
- Steinberg ASIO SDK goes GPLv3-compatible: https://heise.de/-10963451
- Open Hymnal Project ABC dataset: https://huggingface.co/datasets/noahtye/openhymnal
- Christian Classics Ethereal Hymnary: https://ccel.org/cceh/index.htm
