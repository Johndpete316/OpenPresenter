---
title: oplisten (listen-only prototype)
tags: [openpresenter, audio, prototype]
---
# oplisten: listen, record, log suggestions
A separate program that listens to the piano feed during worship, records it, and logs where it *would* have advanced the slides. It never controls OpenPresenter: it only reads what's live through the phone remote, the same way a phone does. Plan and background: [[AUDIO-FOLLOW-PLAN]].
## Why it can't affect the show
- Its own process (`oplisten.exe`). OpenPresenter doesn't load it, link it or know about it. If it crashes, hangs or is closed, nothing in OpenPresenter changes.
- It talks to OpenPresenter in only two ways: one PIN login and `GET /api/state` about 6 times a second, both served by the phone remote's own thread. It never calls a command endpoint.
- The audio driver callback only copies samples into a fixed-size lock-free ring. Analysis, the WAV file and the log run on oplisten's own main thread.
## Build (Windows)
```
cargo build --release -p listen
```
Gives `target\release\oplisten.exe`. It isn't part of the installer.
## Use on Sunday
1. In the digital mixer, send the piano (direct, no vocals) to the USB input the PC sees.
2. Start OpenPresenter as usual and open its **Remote** window to see the address and PIN.
3. Start `oplisten.exe` (double-click or from a terminal). It asks for:
	- the input (it lists them; pick the mixer's USB input),
	- the remote address (Enter accepts its guess, `http://<this PC>:8686`),
	- the PIN.
4. Run the service as normal. The console shows the level, what's live, and `SUGGEST` lines when it would have advanced.
5. After the service press **Ctrl+C** in its window. It writes a summary and closes the files.
For a mixer channel other than a mono mix, add `--channel 1` (or 2, ...). `oplisten devices` lists inputs. Below-normal priority, if wanted: `start /belownormal oplisten.exe`.
## What it does
- Each live slide is one pass of a verse or chorus (one verse per slide).
- The first time a part of a hymn ends with the operator going to the next slide, that pass is learned as the reference for that part ("verse", "chorus", by the slide's group name).
- Later passes of the same part are followed against the reference (chroma features and online time warping, also trying one and two semitones up), and when the music reaches the end it logs **SUGGEST**. It doesn't need to know which verse it is.
- References are saved after the service, so next time a hymn is sung its first verse can be followed too.
## What it leaves behind
In `Documents\OpenPresenter Listen\<date time>\`:
| File | What |
|---|---|
| `audio.wav` | The piano feed, mono 16-bit, 22-24 kHz (about 170 MB an hour) |
| `labels.txt` | Audacity labels: every slide change (`LIVE ...`) and every suggestion (`SUGGEST ...`) |
| `summary.txt` | One row per slide: when it changed, when it was suggested, the difference, confidence |
| `events.jsonl` | Everything, one JSON object per line (for replay and analysis) |
References go to `Documents\OpenPresenter Listen\references\<hymn>\<part>.json`.
## Reviewing a service
1. Open `audio.wav` in Audacity.
2. **File → Import → Labels...** and pick `labels.txt`.
3. Listen around each `SUGGEST` label. In the summary, *Difference* is suggestion minus the operator's change: negative means the suggestion came first.
4. Useful feedback: which suggestions were right, which were early or late and why (intro, interlude, held note, key change, the pianist doing something different).
## Replay
```
oplisten replay "Documents\OpenPresenter Listen\2026-12-06 103000"
```
Runs the listener again over a recorded session (same audio, same slide changes) and writes a new `replay <time>` folder inside it. That's how the algorithm gets tuned on real services without another Sunday.
## Limits of this version
- Hymns are matched to references by presentation title, and parts by group name ("Verse 1" and "Verse 3" are the same part).
- A part sung for the first time in a service, with no saved reference, only gets learned, not followed.
- Tested on synthetic piano audio and against OpenPresenter's real remote server. Not yet tested on a real piano feed.
