# Windows host: setup and acceptance checks

Everything below was built and checked on Linux. These are the steps that still need the Windows
show PC (M2, M3 and M5 acceptance).

## Build the installer

On the Linux dev machine (one-time: `wine`, `cargo-xwin`, and Inno Setup 6 installed into a
Wine prefix, e.g. `wine innosetup-6.7.2.exe /VERYSILENT /CURRENTUSER "/DIR=C:\inno"`;
put the shinchiro `libmpv-2.dll` in `packaging/vendor/`, which is gitignored):

```sh
packaging/build-installer.sh
# → target/installer/OpenPresenter-Setup-<version>-<commit>.exe  (≈40 MB, sha256 printed)
```

Commit first: a build with uncommitted changes is stamped `-dirty`. Bump `version` in the
root `Cargo.toml` for each release that goes to the church. The version and commit show in
**Settings → General**, at the top of the log, in crash reports and in `openpresenter.exe --version`.

For a quick test build without the installer:
`cargo xwin build --release --target x86_64-pc-windows-msvc -p app -p pp6tool`.

## Install on the show PC

**Moving from the old PP6 builds:** OpenPresenter is a new install (new name, folder and
installer ID), not an upgrade. Uninstall **PP6** first (Settings → Apps → Installed apps),
then run the OpenPresenter installer. It starts with fresh settings: the old
`%APPDATA%\PP6` and `%LOCALAPPDATA%\PP6` folders aren't read, and can be deleted. Set the
library folders again in **Settings → Folders**. Your `.pro6` files aren't touched.


1. Copy `OpenPresenter-Setup-….exe` over (Google Drive works; Gmail blocks `.exe` attachments) and run
   it. It installs `openpresenter.exe`, `pp6tool.exe`, `libmpv-2.dll`, `LICENSE.txt` and `THIRD-PARTY.txt` to
   `C:\Program Files\OpenPresenter`,
   adds an **OpenPresenter** Start-menu shortcut (a desktop one is optional), and registers in *Installed apps*.
   **Updating = running a newer installer**: it replaces the old version in place and offers
   to close OpenPresenter if it's running. Uninstalling or upgrading never touches settings, playlists
   or logs. Silent install: `OpenPresenter-Setup-….exe /VERYSILENT /SUPPRESSMSGBOXES`.
   **From 0.11.0 it updates itself**: when a newer release is on GitHub, an **Update** button
   appears in the toolbar at start-up. It downloads and checks the installer, closes
   OpenPresenter, installs, and opens it again (about a minute; the projector goes dark
   meanwhile, so not during a service). Windows asks for administrator approval; until
   signing is set up, that prompt says *Unknown publisher*. 0.10.0 and older don't have the
   button: install 0.11.0 by hand once.
2. The installer isn't code-signed yet. With SmartScreen: *More info → Run anyway*. With
   **Smart App Control on, unsigned apps can't run at all** (see Code signing in PLAN.md).
3. Install every font the slides use. Find them with:
   `pp6tool.exe report "D:\ProPresenter\Library"` (see the FONTS section).
4. GPU driver with OpenGL 3.3.
5. **Text looks narrow on the projector** (but right on a widescreen TV showing the same
   signal)? The projector is squeezing a 16:9 signal into 4:3. Choose **Settings → Output →
   Slides: Stretch**, which is what ProPresenter does; the TV will then look wide, as it did
   under ProPresenter.

Data locations: settings `%APPDATA%\OpenPresenter\config\settings.toml`; logs, crash reports and
playlists under `%LOCALAPPDATA%\OpenPresenter\data\`; caches under `%LOCALAPPDATA%\OpenPresenter\cache\`.
(Exact folders are printed on startup in the log.) `--data-dir DIR` puts everything in one
folder instead. In the app, messages and the recent log are under **Settings → Log**; new
problems show a toast in the bottom-right corner and a warning badge in the toolbar.

## M2: output on a second display

```bat
openpresenter.exe --open "C:\path\to\song.pro6" --monitor 1
```

- The output opens borderless fullscreen on display 1 (`--monitor` counts from 0 in Windows'
  list). The toolbar's **Display** shows the screens as Windows arranges them, with their numbers.
- Try the arrow keys and PageUp/PageDown in either window; toggle **Output** in the toolbar
  (off must release the display; on re-opens it). **Display** picks the screen: click one in the
  picture. It also turns the stage display on and picks its screen (layout in Settings → Stage).
- Timing: `openpresenter.exe --open song.pro6 --monitor 1 --bench 30` prints cold start and slide-change
  latency. Add the numbers to `docs/perf.md` (Windows row).
- Pixel check: `openpresenter.exe --open song.pro6 --monitor 1 --capture out.png`, then compare with
  `pp6tool.exe render song.pro6 --out pngs --size <display size>`. They should be identical.
- Side-by-side with ProPresenter 6: same slide, same display. Compare font, size and position. This answers
  the `\fs` → pixel and vertical-alignment unknowns.

## M3: run a service with a clicker

1. Settings → Folders → add the library folder. The library fills in the background.
2. Playlists: click **+** on the Playlists header (type a name, Enter). Make two (e.g. AM and
   PM). Drag songs from the library onto a playlist (or double-click / +: it goes into the
   playlist you last clicked). Drag items to reorder, or onto the other playlist to move them.
   Right-click a playlist to rename or delete it. Everything saves automatically (one file per
   playlist under the data folder's `playlists`; Settings → Folders shows where).
   Next past a song's last slide goes to the next song **in the same playlist**; Prev on the
   first slide goes to the previous song's last slide.
3. Close the operator window focus, click into the output (or leave the operator focused) and
   use the clicker: PageDown/PageUp (or arrows) step through slides, skipping disabled ones; the
   clicker's blank button (`.` or `b`) is Clear All. F1/F2/F3 = Clear All / Background / Text.
4. Switch arrangement mid-song from the grid's Arrangement list: the slide on screen must stay.
5. Relaunch: it starts blank (nothing live), by request.
6. Key bindings: Settings → Keys (click a key to remove it, **+ Add** then press the key).
   They're saved in `settings.toml` under `[keys]` and apply at once.

## M5: looping video under text, audio routing

1. Settings → Folders (or the folder button on the Video/Image panel) → add your media
   **root** folder. It's scanned with all its sub-folders; the left of the Video/Image panel
   shows the same folder tree (with file counts), and clicking a folder shows its files,
   grouped by sub-folder. Nothing is copied, moved or written. Hidden and system folders
   are skipped; an unreadable folder is reported.
2. Click a video with sound in the Video/Image panel: it plays looping under the slide text, inside the slide
   area (black bars outside).
3. Settings → Audio: pick the output device; the video's sound should move to it.
4. Clear Background (F2) removes the video; Clear Text (F3) leaves it playing.
5. Click another media file: the one after the current file is pre-loaded, so it switches instantly.

## M6: phone remote

1. Start `openpresenter.exe`. Click **Remote** in the toolbar: it shows the address
   (http://192.168.x.y:8686) and the PIN.
2. **Windows Firewall** asks on first start whether OpenPresenter may use the network. Allow it on
   **private** networks. If you missed the prompt: Windows Security → Firewall → Allow an app →
   OpenPresenter (private), or open TCP port 8686.
3. On a phone on the same Wi-Fi, open that address and enter the PIN. Next / Prev / Clear
   control the slides (Clear = Clear All). The page shows the current and next slide text and
   updates live.
4. Enter a wrong PIN: rejected. Five wrong PINs lock that phone out for 30 s, then longer.
5. **New PIN** (under Remote) logs every phone out.
6. Settings: `[web]` in `settings.toml` (`enabled`, `port`, `bind`, `pin_length` 4–6). The server
   listens on the PC's LAN address only (not all interfaces) unless `bind` says otherwise.

## M7: edited files open in ProPresenter 6

Work on **copies** of real presentations.

1. Open a song, click **Editor** in the toolbar.
2. Change a slide's text (Apply), add a slide, duplicate one, move one to another group,
   rename and recolour a group, add a group, and build a new arrangement.
3. **Save** (the previous version is kept as `<name>.pro6.bak`).
4. Open the saved file in **ProPresenter 6 on Windows** and check:
   - the new text shows (not the old text: this verifies dropping WinFlowData/WinFontData);
   - fonts and sizes match the neighbouring slides;
   - group names and colours are right, and the new arrangement appears and plays in order.
5. Also run `pp6tool roundtrip` on the folder: saved files must parse and be stable.

## M8: Welcome / announcements loop

1. Install **Bookman Old Style** (all three sample files use it).
2. Put `AA001 Welcome.pro6` live (click its first slide). The loop starts on its own, as in
   ProPresenter 6, and the Preview pane shows **LOOP RUNNING · next slide in N s**.
3. Check the timing against ProPresenter 6: 10 s per slide (one slide 7 s), the disabled slide skipped, and
   after the last slide it goes back to the first.
4. Next/Prev during the loop: step, and the countdown restarts for that slide.
5. Clear (any): the loop stops and stays stopped (Next won't restart it); **Start loop** resumes.
6. Select a song in the library: the loop keeps running. Put a song live: the loop stops.
7. Timers (toolbar): change one slide's time (it saves at once), then open the file in
   ProPresenter 6 and check it plays the new time (timers are written as PP6's own
   `RVSlideTimerCue`, not yet verified in PP6).

## Known issues on the Linux dev machine (not the app)

`mpv` and `ffmpeg` there currently fail to start (`libsndio.so.7` / `libjxl.so.0.12` missing
after a partial upgrade). `sudo pacman -Syu` should fix it. Media was tested with those two
libraries unpacked from the local pacman cache into a scratch folder via `LD_LIBRARY_PATH`.
Nothing on the system was changed.

## Audio follow keys and Stream Deck

Settings → Keys → Audio follow has six actions: Listen start/stop, Listen start, Listen stop, Auto on/off (F6 by default), Auto on (starts listening first if needed) and Auto off. They do nothing while audio follow is off in Settings → Audio follow.
1. On the Stream Deck, add a **Hotkey** action per button and give it an unusual key, e.g. `F13`–`F24` or `Ctrl+Alt+Shift+L`.
2. In OpenPresenter, Settings → Keys → **+ Add** on the action, then press the Stream Deck button.
3. To have the buttons work while another program is in front, tick **Audio follow keys work when OpenPresenter isn't in front**. Only keys with Ctrl, Alt or Win, or F13–F24, are taken system-wide; each key's line underneath says whether it worked (another program may already hold it).
4. Check: with PowerPoint or a browser in front, press the buttons; the Listen and Auto toolbar buttons change, and the log shows `audio follow key`.
