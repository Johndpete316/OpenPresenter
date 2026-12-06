---
title: oplisten (listen-only prototype)
tags: [openpresenter, audio, prototype]
---
# oplisten: listen, record, log suggestions
A separate program that listens to the piano feed during worship, records it, and logs where it would advance the slides. By default it only reads what's live through the phone remote, the same way a phone does. With auto-advance turned on it also taps the next slide through the remote when it's at least 95% confident (see [Auto-advance](#auto-advance)). Plan and background: [[AUDIO-FOLLOW-PLAN]]. It can also run from inside OpenPresenter, with Listen and Auto buttons on the toolbar (see [In OpenPresenter](#in-openpresenter)).
## Why it can't affect the show
- Its own process (`oplisten.exe`). OpenPresenter doesn't load it, link it or know about it. If it crashes, hangs or is closed, nothing in OpenPresenter changes.
- It talks to OpenPresenter only through the phone remote: one PIN login and `GET /api/state` about 6 times a second, served by the remote's own thread. With auto-advance on, it also sends `POST /api/goto/<presentation>/<slide>`, exactly what a phone sends when a slide is tapped, and that reaches the core through the same command path as the clicker.
- The audio driver callback only copies samples into a fixed-size lock-free ring. Analysis, the WAV file and the log run on oplisten's own main thread.
## In OpenPresenter
- **Settings → Audio follow → Enabled** puts **Listen** and **Auto** on the toolbar. Off by default. The same tab picks the input and channel, the recordings folder, the confidence needed (default 95%), and whether to start listening with the program, start with Auto on, show the confidence, keep recordings and remember what it learns.
- **Listen** starts and stops oplisten. Its caption shows what it's doing: *Starting*, *Learning* (first time it hears this part), *Listening*, or the confidence (e.g. *87%*) while it follows a verse. It lights up orange for a moment at each suggestion. Click it for the details, an input level meter, the last suggestion and what became of it, Auto, the threshold, and Stop.
- **Retrain this song** (in the Listen popup) is for a song it follows badly. It stops following that song and learns its verses again from scratch, then replaces what was saved for it when listening stops. The old references move to `references\_replaced\<song> <time>`, so nothing is lost. Listen shows *Training* meanwhile, there are no suggestions or auto-advances, and it turns itself off when the next song goes live. It saves the retrained song even if Remember what it learns is off. From the console it's **t** + Enter.
- **Auto** (or **F6**, `[keys] listen_auto` in settings.toml) turns auto-advance on and off while listening.
- Each run still leaves its recording, labels and summary in the recordings folder (unless Keep recordings is off), so a Sunday can be replayed and reviewed the same way.
- How it stays out of the show's way:
	- oplisten is still its own process, started without a window at below-normal priority. If it exits or stops answering for 5 s it's restarted (after 1 s, then 2 s), and after 3 failures in a row Listen shows the reason and stops trying.
	- One bridge thread connects it to the show. It reads the show state from its own subscription and writes slide changes through a writer thread with a small queue that drops rather than waits. Nothing in the operator window, the output or the core ever waits for it.
	- It advances through a new core command, `AutoAdvance`, which moves only if the live slide is still the one the suggestion was made on, the next slide is still the suggested one, and the output isn't frozen or blanked. The bridge sends at most one every 3 s, and only above the threshold.
	- Closing OpenPresenter closes oplisten's input; it saves its recording and exits by itself.
- Pipe mode (`oplisten --pipe`, hidden) is how OpenPresenter runs it: slide changes come in on stdin and status goes out on stdout, both as JSON lines, and it stops when stdin ends or sends `{"type":"stop"}`. In: `live` (the live slide, the same fields as the phone remote), `advanced` (logged), `training` (`on`), `stop`. Out: `state` four times a second (phase, part, confidence, progress, level), plus `start`, `live`, `suggest`, `segment`, `note`, `advance`, `stop` and `error`. `oplisten devices --json` lists inputs for the settings tab.
## Build (Windows)
```
cargo build --release -p listen
```
Gives `target\release\oplisten.exe`. The installer puts it next to `openpresenter.exe`.
## Use on Sunday
1. In the digital mixer, send the piano (direct, no vocals) to the USB input the PC sees.
2. Start OpenPresenter as usual and open its **Remote** window to see the address and PIN.
3. Start `oplisten.exe` (double-click or from a terminal). It asks for:
	- the input (it lists them; pick the mixer's USB input),
	- the remote address (Enter accepts its guess, `http://<this PC>:8686`),
	- the PIN,
	- whether to auto-advance above 95% confidence (Enter = no).
4. Run the service as normal. The console shows the level, what's live, and `SUGGEST` lines when it would have advanced.
5. Type **a** and Enter at any time to turn auto-advance on or off.
6. After the service type **q** and Enter (or press **Ctrl+C**). It writes the summary, then asks:
	- whether to save the references learned in this run (say **n** for test runs you don't want it to learn from),
	- whether to keep the recording (**n** deletes that run's folder).
	Enter means yes to both. `--discard-refs` and `--discard-recording` answer no without asking.
For a mixer channel other than a mono mix, add `--channel 1` (or 2, ...). `oplisten devices` lists inputs. Below-normal priority, if wanted: `start /belownormal oplisten.exe`.
## What it does
- Each live slide is one pass of a verse or chorus (one verse per slide).
- The first time a part of a hymn ends with the operator going to the next slide, that pass is learned as the reference for that part ("verse", "chorus", by the slide's group name).
- Later passes of the same part are followed against the reference (chroma features and online time warping, also trying one and two semitones up), and when the music reaches the end it logs **SUGGEST**. It doesn't need to know which verse it is.
- Every pass is kept under its slide name (Verse 1, Verse 2, Refrain 1...), and a pass is followed against all passes of its part; the best match wins. So verse 3 can be compared with verse 2 from today and verse 3 from last week (same words). `--refs-per part` goes back to one shared reference per part.
- References are saved after the service (if you say yes), so next time a hymn is sung its first verse can be followed too.
- Silence isn't scored at all (John, 2026-12-05). Quiet frames (below -55 dB) are skipped: a pause neither moves the follower nor counts for or against the match, and learned passes are stored without their silence (older saved references have it stripped on load). The pause between the last note and the operator's press is remembered, so suggestions still come 0.5 s before where the press was. If the music stops within about a second of the end, a 0.3 s pause counts as the end. The same recording played again scores about 100%.
- A suggestion still needs real sound in this pass (at least half as much as in the reference) and some sound in the last 3 s. Passes that are mostly silence aren't learned.
- It never suggests leaving a Title slide: going from the title into Verse 1 depends on when the speaking ends, not on the music, so that stays with the operator.
- It never suggests moving onto a blank slide or out of the song (into the next item). Holds, repeats and endings vary week to week, so those stay with the operator. Older recordings without next-slide information assume the usual "last verse, then blank" ending.
## Auto-advance
Off unless asked for (`--auto`, the start-up question, or **a** + Enter while running). When a suggestion comes in, it advances only if all of these hold:
- confidence is at least the threshold (default 95%; `--threshold 92` or `--threshold 0.92` lowers it, 50 at the lowest),
- the output isn't frozen or blanked,
- at least 3 s since its last auto-advance,
- right before sending, it reads the live slide again: still the slide it was following, and the next slide is still the suggested one (if the operator already moved, it does nothing).
It only ever moves one slide forward inside the same song, never onto a blank slide, never back, never into the next item. Any operator press simply wins: the listener follows whatever is live. Each attempt is logged as `ADVANCED` or `NOT ADVANCED (reason)` in the labels, and the summary marks slides it advanced and leaves them out of the timing figures.
## What it leaves behind
In `Documents\OpenPresenter Listen\<date time>\` (Windows' Documents folder, which may be under OneDrive):
| File | What |
|---|---|
| `audio.wav` | The piano feed, mono 16-bit, 22-24 kHz (about 170 MB an hour) |
| `labels.txt` | Audacity labels: every slide change (`LIVE ...`), suggestion (`SUGGEST ...`) and auto-advance (`ADVANCED` / `NOT ADVANCED`) |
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
- Hymns are matched to references by presentation title, and parts by group name ("Verse 1" and "Verse 3" are the same part, each with its own pass).
- Replays on 7 runs of And Can It Be (2026-12-05): per-verse references raised late-verse confidence from about 72-80% to 84-89% within a run; building them up across runs raised it to 86-95%. Those runs replayed the same home recording, so the across-run gain is optimistic. `--match chords` was tried and was worse on both timing and confidence.
- A part sung for the first time in a service, with no saved reference, only gets learned, not followed.
- Suggestions are logged from 0.5 s before the end of the learned pass (the operator's change point). On the first recordings some passes ended up to 0.8 s short of it and got no suggestion.
- First real test (2026-12-05, three recorded services with singing in the feed): 10 suggestions, 6 within 1.2 s of the operator. Of the 4 that came 4-15 s early, 3 were on the last part before the blank slide, which is no longer suggested; the fourth (a refrain sung twice, 92%) is below the 95% auto threshold. Auto-advance itself is tested against OpenPresenter's real remote server, not yet on a Sunday.
