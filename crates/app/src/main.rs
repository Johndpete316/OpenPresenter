//! `openpresenter` — the operator app: egui operator window + output window, both on one
//! winit event loop; the output's GL runs on its own thread, and the show state
//! lives in the core actor.
// No console window on Windows: this is a GUI app (see `console`).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod arrangements;
mod canvas;
mod console;
mod crash;
mod displays;
mod editor;
mod error;
mod esv;
mod file_menu;
mod gl;
mod grid_menu;
mod hotkeys;
mod keys;
mod library_menu;
mod listen;
mod listen_ui;
mod media_scan;
mod media_thumbs;
mod operator;
mod output;
mod raster;
mod screen_map;
mod stage;
mod theme;
mod thumbs;
mod timers;
mod ui;
mod update;
mod update_ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Parser;
use crossbeam_channel::{Receiver, Sender};
use opcore::library::LibraryIndex;
use opcore::{Command, CoreHandle, Settings, ShowState};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

use crate::crash::CrashContext;
use crate::operator::OperatorWindow;
use crate::output::{MonitorChoice, OutputWindow};
use crate::raster::{OutputLink, RasterCmd, RenderCmd, ms};
use crate::thumbs::{ThumbRequest, ThumbResult};
use crate::ui::{UiAction, UiState};

#[derive(Parser)]
#[command(name = "openpresenter", version = VERSION, about = "OpenPresenter: worship presentation software")]
struct Args {
    /// Put this presentation's first slide live at startup.
    #[arg(long)]
    open: Option<PathBuf>,
    /// Use this folder for settings, logs and caches (default: the per-user folders).
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Add a library folder (saved to settings).
    #[arg(long)]
    library: Vec<PathBuf>,
    /// Extra font directory (repeatable; not saved).
    #[arg(long = "fonts")]
    font_dirs: Vec<PathBuf>,
    /// Output display index for this run (see the toolbar list).
    #[arg(long)]
    monitor: Option<usize>,
    /// Output in a normal window instead of fullscreen (development).
    #[arg(long)]
    windowed_output: bool,
    /// Size of the --windowed-output window, WIDTHxHEIGHT.
    #[arg(long, value_parser = parse_size, default_value = "960x720")]
    output_size: (u32, u32),
    /// Ignore the crash-restore file.
    #[arg(long)]
    no_restore: bool,
    /// Send Next N times after the first slide is live, print timing statistics, and exit.
    #[arg(long)]
    bench: Option<usize>,
    #[arg(long, default_value_t = 250)]
    bench_interval_ms: u64,
    /// After the first slide is on screen, save the output's pixels to this PNG and exit.
    #[arg(long)]
    capture: Option<PathBuf>,
    /// Start with this background media (image or video) under the text.
    #[arg(long)]
    background: Option<PathBuf>,
    /// Pre-load this media as the next background (development / testing).
    #[arg(long)]
    background_next: Option<PathBuf>,
    /// Switch to --background-next this long after startup (development / testing).
    #[arg(long)]
    switch_background_ms: Option<u64>,
    /// With --capture: wait this long after the first slide before capturing.
    #[arg(long, default_value_t = 0)]
    capture_delay_ms: u64,
    /// Start the loop (auto-advance) after --open (development / testing).
    #[arg(long)]
    start_loop: bool,
    /// Start in the editor, optionally with slide GROUP:SLIDE[:ELEMENT] selected (0-based).
    #[arg(long)]
    edit_mode: bool,
    #[arg(long)]
    edit_slide: Option<String>,
    /// Open the Settings window at startup.
    #[arg(long)]
    open_settings: bool,
    /// Open the New presentation prompt at startup (development / screenshots).
    #[arg(long)]
    open_new: bool,
    /// Open the arrangement editor for --open's presentation (development / screenshots).
    #[arg(long)]
    open_arrangements: bool,
    /// Show the Timers panel instead of Video/Image (development / screenshots).
    #[arg(long)]
    open_timers: bool,
    /// Save the operator window as PNG 3 s after it opens, then exit.
    #[arg(long)]
    capture_ui: Option<PathBuf>,
    /// Debug logging on the console.
    #[arg(short, long)]
    verbose: bool,
}

#[derive(Debug)]
pub enum UserEvent {
    /// A core snapshot is waiting.
    Snapshot,
    Repaint(Duration),
    /// The stage display's egui wants a frame (now or after the delay).
    StageRepaint(Duration),
    ThumbReady,
    FontsReady {
        elapsed: Duration,
        faces: usize,
    },
    Presented {
        index: Option<usize>,
        latency: Option<Duration>,
        upload: Duration,
        at: Instant,
    },
    RenderFailed {
        index: usize,
        message: String,
    },
    OutputFailed(String),
    /// A system-wide key was pressed (its id from `hotkeys`).
    GlobalKey(u32),
    Captured {
        path: PathBuf,
        result: Result<(), String>,
    },
    Library(Box<LibraryIndex>, String),
    MediaFailed(String),
    Media(Box<media_scan::MediaScan>),
    AudioDevices(Result<Vec<media::AudioDevice>, String>),
    /// The output thread has loaded libmpv and set up its players (start-up, idle).
    MediaWarm,
    /// A slide's video played to its end (it doesn't loop).
    MediaEnded(PathBuf),
    /// Background video position and length in seconds (`None` = nothing playing).
    MediaProgress(Option<(f64, f64)>),
    Update(update::Msg),
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once(['x', 'X']).ok_or("expected WIDTHxHEIGHT")?;
    match (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
        (Ok(w), Ok(h)) if w > 0 && h > 0 => Ok((w, h)),
        _ => Err(format!("bad size {s:?}")),
    }
}

/// Version and the git commit it was built from, e.g. "0.9.0 (851e7e5)".
pub const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("OPENPRESENTER_BUILD"),
    ")"
);

/// Give a window the OpenPresenter icon (title bar, taskbar, Alt-Tab). A missing icon is cosmetic:
/// logged, never fatal.
pub fn with_icon(attrs: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    #[cfg(windows)]
    {
        use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
        use winit::window::Icon;
        // Resource 1 is the multi-size icon embedded by build.rs.
        let small = Icon::from_resource(1, None);
        let big = Icon::from_resource(1, Some(winit::dpi::PhysicalSize::new(64, 64)));
        match (small, big) {
            (Ok(small), Ok(big)) => attrs
                .with_window_icon(Some(small))
                .with_taskbar_icon(Some(big)),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!(error = %e, "program icon couldn't be loaded");
                attrs
            }
        }
    }
    #[cfg(not(windows))]
    {
        let icon = image::load_from_memory(include_bytes!("../assets/openpresenter-64.png"))
            .map_err(|e| e.to_string())
            .and_then(|img| {
                let img = img.into_rgba8();
                let (w, h) = img.dimensions();
                winit::window::Icon::from_rgba(img.into_raw(), w, h).map_err(|e| e.to_string())
            });
        match icon {
            Ok(icon) => attrs.with_window_icon(Some(icon)),
            Err(e) => {
                tracing::warn!(error = %e, "program icon couldn't be loaded");
                attrs
            }
        }
    }
}

struct Paths {
    settings: PathBuf,
    logs: PathBuf,
    library_cache: PathBuf,
    thumbs: PathBuf,
    playlists: PathBuf,
}

fn paths(data_dir: Option<PathBuf>) -> Paths {
    let (config, data, cache) = match data_dir {
        Some(d) => (d.clone(), d.clone(), d.join("cache")),
        None => match directories::ProjectDirs::from("", "", "OpenPresenter") {
            Some(p) => (
                p.config_dir().to_path_buf(),
                p.data_local_dir().to_path_buf(),
                p.cache_dir().to_path_buf(),
            ),
            None => {
                let d = PathBuf::from("openpresenter-data");
                (d.clone(), d.clone(), d.join("cache"))
            }
        },
    };
    Paths {
        settings: config.join("settings.toml"),
        logs: data.join("logs"),
        library_cache: cache.join("library.json"),
        playlists: data.join("playlists"),
        thumbs: cache.join("thumbnails"),
    }
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn main() -> ExitCode {
    let started = Instant::now();
    console::attach_parent();
    let args = match Args::try_parse() {
        Ok(a) => a,
        // A bad argument (e.g. in a shortcut) must be visible without a console;
        // --help and --version print to the launching terminal as usual.
        Err(e) if e.use_stderr() => {
            console::fatal(&e.to_string());
            return ExitCode::from(2);
        }
        Err(e) => e.exit(),
    };
    let paths = paths(args.data_dir.clone());
    let crash = crash::init_logging(paths.logs.clone(), args.verbose);
    crash::install_panic_hook(crash.clone());
    tracing::info!(version = VERSION, settings = %paths.settings.display(), logs = %paths.logs.display(), "starting");

    let mut app_notices = Vec::new();
    let mut settings = Settings::load(&paths.settings).unwrap_or_else(|e| {
        tracing::error!(error = %e, "settings");
        app_notices.push(e.user_message());
        // Keep the broken file: the next settings change would overwrite it with defaults.
        if matches!(e, opcore::SettingsError::Format { .. }) {
            let aside = paths
                .settings
                .with_extension(format!("toml.broken-{}", unix_secs()));
            match std::fs::copy(&paths.settings, &aside) {
                Ok(_) => app_notices.push(format!(
                    "The broken settings file was kept as {}.",
                    aside.display()
                )),
                Err(e) => tracing::warn!(error = %e, "couldn't keep a copy of the broken settings"),
            }
        }
        Settings::default()
    });
    let mut changed = false;
    for d in &args.library {
        if !settings.library_dirs.contains(d) {
            settings.library_dirs.push(d.clone());
            changed = true;
        }
    }
    if changed && let Err(e) = settings.save(&paths.settings) {
        app_notices.push(e.user_message());
    }

    // Start blank (John, 2026-11-20): nothing live, nothing on the output.
    let _ = args.no_restore;
    let (core, _core_thread) = match opcore::spawn(opcore::CoreConfig {
        playlists_dir: Some(paths.playlists.clone()),
        output_enabled: settings.output.enabled,
    }) {
        Ok(v) => v,
        Err(e) => {
            console::fatal(&format!("Couldn't start: {e}"));
            return ExitCode::FAILURE;
        }
    };

    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => {
            console::fatal(&format!("Couldn't connect to the display system: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let proxy = event_loop.create_proxy();
    let notify = proxy.clone();
    crash::set_notifier(move |msg| {
        let _ = notify.send_event(UserEvent::MediaFailed(msg));
    });
    let wake = proxy.clone();
    let snaps = core.subscribe(Some(Box::new(move || {
        let _ = wake.send_event(UserEvent::Snapshot);
    })));

    // Library: cached index now, background revalidation after.
    let cached = LibraryIndex::load_cache(&paths.library_cache).unwrap_or_default();
    let lib_proxy = proxy.clone();
    let _ = opcore::library::spawn_revalidate(
        cached.clone(),
        settings.library_folders(),
        Some(paths.library_cache.clone()),
        move |idx, s| {
            let status = format!(
                "{} presentations ({} re-read, {} unreadable)",
                idx.entries.len(),
                s.parsed,
                s.failed
            );
            let _ = lib_proxy.send_event(UserEvent::Library(Box::new(idx), status));
        },
    );

    let link: OutputLink = Arc::new(Mutex::new(None));
    let (fonts_tx, fonts_rx) = crossbeam_channel::bounded(1);
    let (web_fonts_tx, web_fonts_rx) = crossbeam_channel::bounded::<render::Fonts>(1);
    let (canvas_fonts_tx, canvas_fonts_rx) = crossbeam_channel::bounded::<render::Fonts>(1);
    let (ui_fonts_tx, ui_fonts_rx) = crossbeam_channel::bounded::<render::Fonts>(1);
    let mut font_dirs = settings.font_dirs.clone();
    font_dirs.extend(args.font_dirs.iter().cloned());
    let raster = match raster::spawn(
        core.subscribe(None),
        font_dirs,
        link.clone(),
        proxy.clone(),
        vec![fonts_tx, web_fonts_tx, canvas_fonts_tx, ui_fonts_tx],
    ) {
        Ok(r) => r,
        Err(e) => {
            console::fatal(&format!("Couldn't start the slide renderer: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let _ = raster.tx.send(RasterCmd::Stretch(
        settings.output.slide_scaling == opcore::SlideScaling::Stretch,
    ));
    let (thumbs_tx, thumbs_rx) =
        match thumbs::spawn(fonts_rx, Some(paths.thumbs.clone()), proxy.clone()) {
            Ok(v) => v,
            Err(e) => {
                console::fatal(&format!("Couldn't start the thumbnail renderer: {e}"));
                return ExitCode::FAILURE;
            }
        };

    let mpv_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let media_thumbs =
        match media_thumbs::spawn(paths.thumbs.join("media"), mpv_ready.clone(), proxy.clone()) {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::error!(error = %e, "couldn't start the media thumbnail worker");
                None
            }
        };

    if let Some(b) = &args.background {
        core.send(Command::SetBackground {
            media: Some(b.clone()),
            next: args.background_next.clone(),
        });
    }
    if let Some(p) = &args.open {
        // Absolute, like library and playlist paths, so they compare equal.
        let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
        core.send(Command::Open(p.clone()));
        core.send(Command::GoTo {
            presentation: p.clone(),
            position: 0,
        });
    }
    if args.start_loop {
        core.send(Command::StartLoop);
    }

    let remote_images = remote_images(web_fonts_rx, paths.thumbs.join("media"), &mpv_ready);
    let mut remote = None;
    if settings.web.enabled {
        match start_remote(&core, &settings, &remote_images) {
            Ok(r) => remote = Some(r),
            Err(msg) => app_notices.push(msg),
        }
    }
    scan_media(settings.media_dirs.clone(), proxy.clone());
    let mut ui_state_edit = editor::EditState::default();
    if args.edit_mode {
        ui_state_edit.on = true;
    }
    if let Some(v) = args.edit_slide.as_deref() {
        let n: Vec<usize> = v.split(':').filter_map(|x| x.parse().ok()).collect();
        if let [g, s, ref rest @ ..] = n[..] {
            ui_state_edit.select(g, s);
            for &e in rest {
                ui_state_edit.select_element(e);
            }
        }
    }
    let mut app = App {
        started,
        ui: UiState {
            library: cached,
            library_status: "Checking library…".into(),
            media_scanning: true,
            app_notices,
            settings_path: paths.settings.display().to_string(),
            playlists_path: paths.playlists.display().to_string(),
            settings_open: args.open_settings,
            open_new_at_start: args.open_new,
            open_arrangements_at_start: args.open_arrangements,
            bottom_timers: args.open_timers,
            tile_w: settings.view.tile_width,
            edit: ui_state_edit,
            media_thumbs,
            fonts_rx: Some(ui_fonts_rx),
            canvas: match canvas::CanvasRenderer::spawn(canvas_fonts_rx, proxy.clone()) {
                Ok(c) => Some(c),
                Err(e) => {
                    tracing::error!(error = %e, "editor canvas renderer didn't start");
                    None
                }
            },
            ..UiState::default()
        },
        show: Arc::new(ShowState::default()),
        snaps,
        core,
        crash,
        paths,
        settings,
        proxy,
        link,
        raster_tx: raster.tx,
        raster_thread: Some(raster.thread),
        thumbs_tx,
        thumbs_rx,
        mpv_ready,
        operator: None,
        output: None,
        stage: None,
        screen_handles: Vec::new(),
        screens: Vec::new(),
        screens_seen: Vec::new(),
        screens_due: started,
        stage_tick: started,
        remote,
        remote_images,
        listen: None,
        mods: opcore::keys::Mods::default(),
        global_keys: hotkeys::GlobalKeys::new(),
        sent_size: None,
        monitor_override: args.monitor,
        windowed_output: args.windowed_output,
        output_size: args.output_size,
        capture: args.capture,
        capture_delay: Duration::from_millis(args.capture_delay_ms),
        capture_due: None,
        switch_background: args
            .switch_background_ms
            .zip(args.background_next.clone())
            .map(|(ms, p)| (started + Duration::from_millis(ms), p)),
        capture_ui: args.capture_ui.map(|p| (p, None)),
        bench: args.bench.map(|n| Bench {
            remaining: n,
            interval: Duration::from_millis(args.bench_interval_ms),
            next_at: None,
        }),
        latencies: Vec::new(),
        // Cold start is measured only when a slide is put up at launch (--open); otherwise
        // the first click is an ordinary, measured slide change.
        cold_start_logged: args.open.is_none(),
        audio_listed: false,
        recreate_attempts: 0,
        started_once: false,
        quitting: false,
        exit_code: ExitCode::SUCCESS,
    };
    if app.settings.listen.enabled && app.settings.listen.listen_on_start {
        app.start_listening();
    }
    if let Err(e) = event_loop.run_app(&mut app) {
        console::fatal(&format!("The display event loop stopped unexpectedly: {e}"));
        return ExitCode::FAILURE;
    }
    app.exit_code
}

/// Scan the media folders on a background thread (they can be large or on a slow
/// drive); the result arrives as `UserEvent::Media`.
fn scan_media(dirs: Vec<PathBuf>, proxy: EventLoopProxy<UserEvent>) {
    let spawned = std::thread::Builder::new()
        .name("media-scan".into())
        .spawn(move || {
            let scan = media_scan::scan(&dirs);
            let _ = proxy.send_event(UserEvent::Media(Box::new(scan)));
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "couldn't start the media folder scan");
    }
}

/// The phone remote's own copy of the fonts (filled once the renderer has scanned
/// them) and poster frames of background media.
fn remote_images(
    fonts: crossbeam_channel::Receiver<render::Fonts>,
    media_cache: std::path::PathBuf,
    mpv_ready: &Arc<std::sync::atomic::AtomicBool>,
) -> web::Images {
    let images = web::Images::default();
    let slot = images.fonts.clone();
    let _ = std::thread::Builder::new()
        .name("remote-fonts".into())
        .spawn(move || {
            if let Ok(f) = fonts.recv() {
                let _ = slot.set(Mutex::new(f));
            }
        });
    let mpv_ready = mpv_ready.clone();
    let started = Instant::now();
    let poster: web::PosterFn = Arc::new(move |path, width| {
        media_thumbs::poster(&media_cache, path, width, &mpv_ready, started)
    });
    web::Images {
        poster: Some(poster),
        ..images
    }
}

fn start_remote(
    core: &CoreHandle,
    settings: &Settings,
    images: &web::Images,
) -> Result<web::WebRemote, String> {
    let bind = match settings
        .web
        .bind
        .as_deref()
        .map(str::parse::<std::net::IpAddr>)
    {
        Some(Ok(ip)) => Some(ip),
        Some(Err(_)) => {
            return Err(format!(
                "The phone remote address {:?} in settings isn't valid.",
                settings.web.bind
            ));
        }
        None => None,
    };
    let config = web::WebConfig {
        bind,
        port: settings.web.port,
        pin_length: settings.web.pin_length,
    };
    web::WebRemote::start(core.clone(), core.subscribe(None), &config, images.clone()).map_err(
        |e| {
            tracing::error!(error = %e, "phone remote");
            e.user_message()
        },
    )
}

struct Bench {
    remaining: usize,
    interval: Duration,
    next_at: Option<Instant>,
}

struct App {
    started: Instant,
    ui: UiState,
    show: Arc<ShowState>,
    snaps: Receiver<Arc<ShowState>>,
    core: CoreHandle,
    crash: CrashContext,
    paths: Paths,
    settings: Settings,
    proxy: EventLoopProxy<UserEvent>,
    link: OutputLink,
    raster_tx: Sender<RasterCmd>,
    raster_thread: Option<std::thread::JoinHandle<()>>,
    thumbs_tx: Sender<ThumbRequest>,
    thumbs_rx: Receiver<ThumbResult>,
    /// Set once the output has loaded libmpv (video thumbnails wait for it).
    mpv_ready: Arc<std::sync::atomic::AtomicBool>,
    operator: Option<OperatorWindow>,
    output: Option<OutputWindow>,
    stage: Option<stage::StageWindow>,
    /// Connected screens (same order as `screens`), read on start and when they change.
    screen_handles: Vec<winit::monitor::MonitorHandle>,
    screens: Vec<displays::Screen>,
    /// The cheap screen list last seen (to notice plugging and unplugging).
    screens_seen: displays::Fingerprint,
    /// When to look at the connected screens again.
    screens_due: Instant,
    /// When the stage display's clock next changes.
    stage_tick: Instant,
    remote: Option<web::WebRemote>,
    /// Fonts and poster frames for the phone remote (kept across restarts of it).
    remote_images: web::Images,
    /// Audio follow (oplisten), while listening.
    listen: Option<listen::Listener>,
    /// Modifier keys held now (for chords like Ctrl+Alt+F13).
    mods: opcore::keys::Mods,
    /// System-wide audio follow keys (Stream Deck).
    global_keys: hotkeys::GlobalKeys,
    sent_size: Option<(u32, u32)>,
    monitor_override: Option<usize>,
    windowed_output: bool,
    output_size: (u32, u32),
    capture: Option<PathBuf>,
    capture_delay: Duration,
    capture_due: Option<Instant>,
    /// (when, media) for --switch-background-ms.
    switch_background: Option<(Instant, PathBuf)>,
    /// Operator-window capture path and when to take it.
    capture_ui: Option<(PathBuf, Option<Instant>)>,
    bench: Option<Bench>,
    latencies: Vec<Duration>,
    cold_start_logged: bool,
    audio_listed: bool,
    recreate_attempts: u32,
    started_once: bool,
    quitting: bool,
    exit_code: ExitCode,
}

fn media_scaling(s: opcore::MediaScaling) -> media::Scaling {
    match s {
        opcore::MediaScaling::Fill => media::Scaling::Fill,
        opcore::MediaScaling::Fit => media::Scaling::Fit,
        opcore::MediaScaling::Stretch => media::Scaling::Stretch,
    }
}

impl App {
    /// Every command source goes through here (recorded for crash reports).
    fn send(&self, cmd: Command) {
        self.crash.recent_commands.push(format!(
            "{:>10.3}s {cmd:?}",
            self.started.elapsed().as_secs_f64()
        ));
        self.core.send(cmd);
    }

    fn monitor_choice(&self) -> MonitorChoice {
        if let Some(i) = self.monitor_override {
            return MonitorChoice::Index(i);
        }
        // Never the operator's screen or the stage display's (open or saved).
        let mut avoid: Vec<_> = self
            .operator
            .as_ref()
            .and_then(|o| o.window.current_monitor())
            .into_iter()
            .collect();
        if let Some(i) = self.stage_screen_index() {
            avoid.extend(self.screen_handles.get(i).cloned());
        }
        match &self.settings.output.monitor_name {
            Some(name) => MonitorChoice::Saved {
                device: Some(name.clone()),
                model: self.settings.output.monitor_model.clone(),
                avoid,
            },
            None => MonitorChoice::Auto { avoid },
        }
    }

    /// The screen the stage display is on, or would go on (its saved screen).
    fn stage_screen_index(&self) -> Option<usize> {
        if let Some(st) = &self.stage {
            return st.screen.as_ref().map(|s| s.index);
        }
        let stage = &self.settings.stage;
        if !stage.enabled || stage.windowed {
            return None;
        }
        displays::find(
            &self.screens,
            displays::SavedScreen {
                device: stage.monitor_name.as_deref(),
                model: stage.monitor_model.as_deref(),
            },
        )
    }

    /// Read the connected screens again.
    fn read_screens(&mut self, el: &ActiveEventLoop) {
        let (screens, handles) = displays::list(el);
        if screens != self.screens {
            tracing::info!(
                screens = ?screens.iter().map(|s| s.details(&screens).replace('\n', "; ")).collect::<Vec<_>>(),
                "screens"
            );
        }
        self.screens = screens;
        self.screen_handles = handles;
        self.screens_seen = displays::fingerprint(el);
    }

    /// What the screen pickers show: where each window is now.
    fn update_screen_state(&mut self) {
        let index_of = |s: &displays::Screen| {
            self.screens
                .iter()
                .find(|x| x.same_screen(s))
                .map(|x| x.index)
        };
        let operator = self
            .operator
            .as_ref()
            .and_then(|o| o.window.current_monitor())
            .and_then(|m| self.screen_handles.iter().position(|h| *h == m));
        let stage = &self.settings.stage;
        let stage_missing = stage.enabled
            && !stage.windowed
            && stage.monitor_name.is_some()
            && self.stage.is_none()
            && self.stage_screen_index().is_none();
        self.ui.screens = screen_map::ScreenState {
            screens: self.screens.clone(),
            operator,
            audience: self.output.as_ref().and_then(|o| index_of(&o.screen)),
            audience_fallback: self.output.as_ref().is_some_and(|o| o.fallback),
            stage: self
                .stage
                .as_ref()
                .and_then(|s| s.screen.as_ref())
                .and_then(index_of),
            stage_open: self.stage.is_some(),
            stage_missing,
        };
        self.request_redraw();
    }

    /// Look at the screens every couple of seconds. Plugging or unplugging one moves
    /// the windows: an output whose screen went away is closed (Windows would otherwise
    /// move it onto another screen, maybe the operator's), and an output or stage
    /// display waiting for its screen opens when it comes back.
    fn poll_screens(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        if now < self.screens_due {
            return;
        }
        self.screens_due = now + Duration::from_secs(2);
        if displays::fingerprint(el) == self.screens_seen {
            // Only the operator window may have moved to another screen.
            let operator = self
                .operator
                .as_ref()
                .and_then(|o| o.window.current_monitor())
                .and_then(|m| self.screen_handles.iter().position(|h| *h == m));
            if operator != self.ui.screens.operator {
                self.update_screen_state();
            }
            return;
        }
        self.read_screens(el);
        self.sync_windows(el);
    }

    /// Close windows whose screen is gone, move the output back to its own screen when
    /// that returns, and open what should be open. Quiet: the pickers show the state.
    fn sync_windows(&mut self, el: &ActiveEventLoop) {
        let present = |screens: &[displays::Screen], s: &displays::Screen| {
            screens.iter().any(|x| x.device == s.device)
        };
        if !self.windowed_output
            && let Some(o) = &self.output
        {
            let gone = !present(&self.screens, &o.screen);
            let back = o.fallback
                && self.settings.output.monitor_name.is_some()
                && displays::find(
                    &self.screens,
                    displays::SavedScreen {
                        device: self.settings.output.monitor_name.as_deref(),
                        model: self.settings.output.monitor_model.as_deref(),
                    },
                )
                .is_some();
            if gone {
                tracing::warn!(screen = %o.screen.name(), "the output's screen was unplugged");
                self.ui.app_notices.push(format!(
                    "The output's screen ({}) was unplugged, so the output was closed. It comes back when a screen for it is connected.",
                    o.screen.name()
                ));
                self.disable_output();
            } else if back {
                tracing::info!("the output's own screen is back");
                self.disable_output();
            }
        }
        if let Some(st) = &self.stage
            && let Some(s) = &st.screen
            && !present(&self.screens, s)
        {
            tracing::warn!(screen = %s.name(), "the stage display's screen was unplugged");
            self.disable_stage();
        }
        if self.started_once {
            self.sync_stage(el, true);
            if self.show.output_enabled && self.output.is_none() {
                self.enable_output_quiet(el, true);
            }
        }
        self.update_screen_state();
    }

    /// Open or close the stage display to match its settings. `quiet` = don't report a
    /// missing screen (the picker shows it).
    fn sync_stage(&mut self, el: &ActiveEventLoop, quiet: bool) {
        let want = self.settings.stage.enabled;
        if !want {
            self.disable_stage();
            return;
        }
        if self.stage.is_some() {
            return;
        }
        let on = if self.settings.stage.windowed {
            None
        } else {
            let Some(i) = self.stage_screen_index() else {
                if !quiet && self.settings.stage.monitor_name.is_some() {
                    self.ui.app_notices.push(
                        "The stage display's screen isn't connected. It comes back when that screen is plugged in."
                            .into(),
                    );
                }
                return;
            };
            if self.output.as_ref().is_some_and(|o| {
                self.screens
                    .get(i)
                    .is_some_and(|s| s.same_screen(&o.screen))
            }) {
                if !quiet {
                    self.ui.app_notices.push(
                        "The stage display's screen has the audience output on it. Choose another screen for one of them under Display."
                            .into(),
                    );
                }
                return;
            }
            match (self.screens.get(i), self.screen_handles.get(i)) {
                (Some(s), Some(h)) => Some((s.clone(), h.clone())),
                _ => return,
            }
        };
        match stage::StageWindow::create(el, on, self.proxy.clone()) {
            Ok(w) => {
                w.win.window.request_redraw();
                self.stage = Some(w);
            }
            Err(e) => {
                tracing::error!(error = %e, "stage display failed");
                self.ui
                    .app_notices
                    .push("The stage display couldn't be opened. The show isn't affected.".into());
            }
        }
    }

    fn disable_stage(&mut self) {
        if let Some(st) = self.stage.take() {
            st.destroy();
        }
    }

    fn enable_output(&mut self, el: &ActiveEventLoop) {
        self.enable_output_quiet(el, false);
    }

    /// `quiet` = don't report a missing screen (when retrying after screens change).
    fn enable_output_quiet(&mut self, el: &ActiveEventLoop, quiet: bool) {
        if self.output.is_some() {
            return;
        }
        let windowed = self.windowed_output.then_some(self.output_size);
        match OutputWindow::create(
            el,
            self.monitor_choice(),
            windowed,
            self.settings.audio_device.clone(),
            media_scaling(self.settings.output.media_scaling),
            self.settings.output.resolution.map(|r| (r.width, r.height)),
            self.proxy.clone(),
        ) {
            Ok(o) => {
                if let Ok(mut l) = self.link.lock() {
                    *l = Some(o.tx.clone());
                }
                let (width, height) = o.size();
                let _ = self.raster_tx.send(RasterCmd::Size { width, height });
                self.sent_size = Some((width, height));
                self.ui.output_resolutions = o.resolutions.clone();
                if o.fallback {
                    self.ui.app_notices.push(format!(
                        "The output's screen isn't connected, so the output is on {} for now. It moves back when its screen is plugged in.",
                        o.screen.name()
                    ));
                }
                self.output = Some(o);
                self.update_screen_state();
            }
            Err(e) => {
                let missing = matches!(
                    e,
                    error::OutputError::ScreenMissing { .. } | error::OutputError::NoSecondary
                );
                if quiet && missing {
                    tracing::info!(error = %e, "output still has no screen");
                } else {
                    tracing::error!(error = %e, "output window failed");
                    self.ui.app_notices.push(e.user_message());
                }
                self.update_screen_state();
            }
        }
    }

    fn disable_output(&mut self) {
        if let Ok(mut l) = self.link.lock() {
            *l = None;
        }
        if let Some(o) = self.output.take() {
            o.destroy();
            self.update_screen_state();
        }
    }

    /// List mpv's audio devices once, at launch, after the windows are up and the output
    /// has loaded libmpv (never on a slide click: starting mpv's audio loads Windows audio
    /// DLLs, which can stall other threads for a moment).
    fn list_audio_devices(&mut self) {
        if self.audio_listed {
            return;
        }
        self.audio_listed = true;
        // Also once at launch, now that start-up is done: the update check.
        if self.settings.updates.check_on_start {
            self.start_update_check(false);
        }
        let audio_proxy = self.proxy.clone();
        let started = Instant::now();
        let spawned = std::thread::Builder::new()
            .name("audio-devices".into())
            .spawn(move || {
                let r = media::audio_devices().map_err(|e| e.user_message());
                tracing::info!(elapsed_ms = ms(started.elapsed()), "audio devices listed");
                let _ = audio_proxy.send_event(UserEvent::AudioDevices(r));
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "couldn't start listing audio devices");
        }
    }

    /// Ask GitHub for a newer release on a worker thread (`manual`: the operator asked,
    /// so the answer is shown even when there's nothing new).
    fn start_update_check(&mut self, manual: bool) {
        use update_ui::Status;
        if matches!(
            self.ui.update.status,
            Status::Checking | Status::Downloading { .. }
        ) {
            return;
        }
        self.ui.update.status = Status::Checking;
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                let result = update::check();
                let _ =
                    proxy.send_event(UserEvent::Update(update::Msg::Checked { result, manual }));
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "couldn't start the update check");
            self.ui.update.status = Status::Idle;
        }
    }

    fn start_update_download(&mut self) {
        use update_ui::Status;
        if matches!(self.ui.update.status, Status::Downloading { .. }) {
            return;
        }
        let Some(release) = self.ui.update.release().cloned() else {
            return;
        };
        tracing::info!(version = %release.version, "downloading update");
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.ui.update.cancel = Some(cancel.clone());
        self.ui.update.dialog_open = true;
        self.ui.update.status = Status::Downloading {
            total: release.installer_size,
            release: release.clone(),
            done: 0,
        };
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("update-download".into())
            .spawn(move || {
                let mut last = 0u64;
                let r = update::download(&release, &cancel, |done, total| {
                    // About every 1 % (or 1 MB): enough for a smooth bar.
                    if done - last >= (total / 100).max(1 << 20) || done == total {
                        last = done;
                        let _ = proxy
                            .send_event(UserEvent::Update(update::Msg::Progress { done, total }));
                    }
                });
                let _ = proxy.send_event(UserEvent::Update(update::Msg::Downloaded(r)));
            });
        if let Err(e) = spawned {
            self.ui.update.status = Status::Failed {
                message: format!("Couldn't start the download ({e})."),
                release: self.ui.update.release().cloned(),
            };
        }
    }

    fn on_update(&mut self, el: &ActiveEventLoop, m: update::Msg) {
        use update_ui::Status;
        let st = &mut self.ui.update;
        match m {
            update::Msg::Checked { result, manual } => match result {
                Ok(Some(r)) => {
                    tracing::info!(version = %r.version, current = VERSION, "update available");
                    st.status = Status::Available(r);
                }
                Ok(None) => {
                    tracing::info!(current = VERSION, "up to date");
                    st.status = if manual {
                        Status::UpToDate
                    } else {
                        Status::Idle
                    };
                }
                Err(e) => {
                    tracing::warn!(error = %e, "update check failed");
                    // At start-up (maybe offline) it isn't worth interrupting anyone.
                    st.status = if manual {
                        Status::Failed {
                            message: e,
                            release: None,
                        }
                    } else {
                        Status::Idle
                    };
                }
            },
            update::Msg::Progress { done, total } => {
                if let Status::Downloading {
                    done: d, total: t, ..
                } = &mut st.status
                {
                    (*d, *t) = (done, total);
                }
            }
            update::Msg::Downloaded(r) => {
                st.cancel = None;
                let release = st.release().cloned();
                match r {
                    Ok(path) => {
                        // Unsaved edits get their chance before the program closes.
                        if !self.confirm_unsaved() {
                            self.ui.update.status = Status::Failed {
                                message: "The update is downloaded but wasn't installed.                                           Click Try again when you're ready."
                                    .into(),
                                release,
                            };
                        } else {
                            match update::launch(&path) {
                                Ok(()) => {
                                    tracing::info!(installer = %path.display(), "installer started; closing for the update");
                                    self.quit(el);
                                    return;
                                }
                                Err(e) => {
                                    tracing::error!(error = %e, "couldn't start the installer");
                                    self.ui.update.status = Status::Failed {
                                        message: e,
                                        release,
                                    };
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "update download failed");
                        st.status = Status::Failed {
                            message: e,
                            release,
                        };
                    }
                }
                self.ui.update.dialog_open = true;
            }
        }
        self.request_redraw();
    }

    fn request_redraw(&self) {
        if let Some(o) = &self.operator {
            o.window.request_redraw();
        }
    }

    fn quit(&mut self, el: &ActiveEventLoop) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        self.disable_stage();
        self.disable_output();
        let _ = self.raster_tx.send(RasterCmd::Stop);
        if let Some(t) = self.raster_thread.take()
            && let Err(panic) = t.join()
        {
            std::panic::resume_unwind(panic);
        }
        self.remote = None; // stop the phone remote
        self.core.shutdown();
        if let Some(mut o) = self.operator.take() {
            o.destroy();
        }
        el.exit();
    }

    fn on_snapshot(&mut self, el: &ActiveEventLoop) {
        let mut latest = None;
        while let Ok(s) = self.snaps.try_recv() {
            latest = Some(s);
        }
        let Some(s) = latest else { return };
        if s.output_enabled != self.show.output_enabled || self.show.seq == 0 {
            if s.output_enabled && self.started_once {
                self.enable_output(el);
            } else if !s.output_enabled {
                self.disable_output();
            }
        }
        if let Ok(mut summary) = self.crash.show_state.lock() {
            *summary = s.summary();
        }
        self.show = s;
        self.request_redraw();
        if let Some(st) = &self.stage {
            st.win.window.request_redraw();
        }
    }

    fn handle_key(&mut self, event: &winit::event::KeyEvent, from_operator: bool) -> bool {
        if event.state != ElementState::Pressed || event.repeat {
            return false;
        }
        // Typing in a text field (e.g. library search) must not trigger slides.
        if from_operator
            && self
                .operator
                .as_ref()
                .is_some_and(|o| o.egui.egui_ctx.egui_wants_keyboard_input())
        {
            return false;
        }
        // In the editor, arrow keys from the operator window nudge elements.
        if from_operator
            && self.ui.edit.on
            && matches!(
                event.logical_key,
                winit::keyboard::Key::Named(
                    winit::keyboard::NamedKey::ArrowLeft
                        | winit::keyboard::NamedKey::ArrowRight
                        | winit::keyboard::NamedKey::ArrowUp
                        | winit::keyboard::NamedKey::ArrowDown
                )
            )
        {
            return false;
        }
        let Some(name) = keys::key_name(&event.logical_key) else {
            return false;
        };
        let keys = &self.settings.keys;
        if let Some(l) = keys.listen_for(&name, self.mods) {
            self.listen_key(l);
            return true;
        }
        let Some(cmd) = keys.command_for_press(&name, self.mods) else {
            return false;
        };
        self.send(cmd);
        true
    }

    /// Settings → Keys is waiting for a key: this press is it. `true` = used.
    fn capture_key(&mut self, event: &winit::event::KeyEvent) -> bool {
        use winit::keyboard::{Key, NamedKey};
        let Some(target) = self.ui.key_capture else {
            return false;
        };
        if event.state != ElementState::Pressed || event.repeat {
            return true;
        }
        match &event.logical_key {
            Key::Named(
                NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Shift
                | NamedKey::Super
                | NamedKey::Meta,
            ) => return true, // wait for the key that goes with them
            Key::Named(NamedKey::Escape) => {
                self.ui.key_capture = None;
                self.request_redraw();
                return true;
            }
            _ => {}
        }
        let Some(name) = keys::key_name(&event.logical_key) else {
            return true;
        };
        let chord = opcore::keys::Chord::from_press(&name, self.mods).to_string();
        self.ui.key_capture = None;
        let list = self.settings.keys.list_mut(target);
        if !list.iter().any(|k| k.eq_ignore_ascii_case(&chord)) {
            list.push(chord.clone());
            tracing::info!(key = %chord, action = target.label(), "key bound");
            self.keys_changed();
        }
        self.request_redraw();
        true
    }

    fn keys_changed(&mut self) {
        self.save_settings();
        self.global_keys.sync(&self.settings.keys, &self.proxy);
        self.ui.global_keys = self.global_keys.status.clone();
    }

    /// An audio follow key (from the operator, output or stage window, or system-wide).
    fn listen_key(&mut self, l: opcore::keys::ListenKey) {
        use opcore::keys::ListenKey as L;
        if !self.settings.listen.enabled {
            tracing::info!(
                ?l,
                "audio follow key ignored: audio follow is off in Settings"
            );
            return;
        }
        match l {
            L::Toggle if self.listen.is_some() => self.act_listen(ui::ListenAction::Stop),
            L::Toggle | L::Start => self.act_listen(ui::ListenAction::Start),
            L::Stop => self.act_listen(ui::ListenAction::Stop),
            L::AutoToggle => {
                if let Some(l) = &self.listen {
                    let on = !l.auto();
                    self.act_listen(ui::ListenAction::Auto(on));
                }
            }
            L::AutoOn => {
                self.act_listen(ui::ListenAction::Start);
                self.act_listen(ui::ListenAction::Auto(true));
            }
            L::AutoOff => self.act_listen(ui::ListenAction::Auto(false)),
        }
        tracing::info!(?l, "audio follow key");
        self.request_redraw();
    }

    /// Ask what to do with unsaved edits before closing. `false` = don't close.
    fn confirm_unsaved(&mut self) -> bool {
        let unsaved: Vec<PathBuf> = self.show.unsaved.iter().cloned().collect();
        if unsaved.is_empty() {
            return true;
        }
        let names: Vec<String> = unsaved.iter().map(|p| ui::title(p)).collect();
        let answer = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Unsaved changes")
            .set_description(format!(
                "Save changes to {} before closing?",
                names.join(", ")
            ))
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                "Save".into(),
                "Don't save".into(),
                "Cancel".into(),
            ))
            .show();
        match answer {
            rfd::MessageDialogResult::Custom(s) if s == "Save" => {
                let mut ok = true;
                for p in &unsaved {
                    if let Some(d) = self.show.edited_doc(p)
                        && let Err(e) = doc::save(d).map_err(|e| e.user_message())
                    {
                        ok = false;
                        rfd::MessageDialog::new()
                            .set_level(rfd::MessageLevel::Error)
                            .set_title("Not saved")
                            .set_description(e)
                            .show();
                    }
                }
                ok
            }
            rfd::MessageDialogResult::Custom(s) if s == "Don't save" => true,
            _ => false,
        }
    }

    /// Re-read the library folders in the background (new files show up).
    fn revalidate_library(&mut self) {
        self.ui.library_status = "Checking library…".into();
        let proxy = self.proxy.clone();
        let _ = opcore::library::spawn_revalidate(
            self.ui.library.clone(),
            self.settings.library_folders(),
            Some(self.paths.library_cache.clone()),
            move |idx, s| {
                let status = format!(
                    "{} presentations ({} re-read, {} unreadable)",
                    idx.entries.len(),
                    s.parsed,
                    s.failed
                );
                let _ = proxy.send_event(UserEvent::Library(Box::new(idx), status));
            },
        );
    }

    /// Start oplisten (audio follow). Never blocks: it starts on its own thread.
    fn start_listening(&mut self) {
        let Some(exe) = listen::exe_path() else {
            self.ui
                .app_notices
                .push("Audio follow: couldn't find OpenPresenter's folder.".into());
            return;
        };
        let wake = self.proxy.clone();
        self.listen = Some(listen::Listener::start(
            exe,
            &self.settings.listen,
            self.core.clone(),
            self.core.subscribe(None),
            move || {
                let _ = wake.send_event(UserEvent::Repaint(Duration::ZERO));
            },
        ));
        tracing::info!("audio follow: listening");
    }

    fn act_listen(&mut self, a: ui::ListenAction) {
        match a {
            ui::ListenAction::Start => {
                if self.listen.is_none() {
                    self.start_listening();
                }
            }
            ui::ListenAction::Stop => {
                // Dropping it asks oplisten to finish; nothing waits for that here.
                self.listen = None;
                tracing::info!("audio follow: stopped");
            }
            ui::ListenAction::Auto(on) => {
                if let Some(l) = &self.listen {
                    l.set_auto(on);
                    tracing::info!(on, "audio follow: auto-advance");
                }
            }
            ui::ListenAction::Training(on) => {
                if let Some(l) = &self.listen {
                    l.set_training(on);
                    tracing::info!(on, "audio follow: training");
                }
            }
            ui::ListenAction::Settings(new) => {
                if let Some(l) = &self.listen {
                    l.set_threshold(new.threshold);
                }
                if !new.enabled {
                    self.listen = None;
                }
                self.settings.listen = *new;
                self.save_settings();
            }
            ui::ListenAction::ChooseFolder => {
                if let Some(d) = rfd::FileDialog::new()
                    .set_title("Choose a folder for audio follow's recordings")
                    .pick_folder()
                {
                    self.settings.listen.folder = Some(d);
                    self.save_settings();
                }
            }
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.paths.settings) {
            self.ui.app_notices.push(e.user_message());
        }
    }

    fn act(&mut self, el: &ActiveEventLoop, action: UiAction) {
        match action {
            UiAction::Core(c) => self.send(c),
            UiAction::SetKeys(k) => {
                self.settings.keys = *k;
                self.keys_changed();
            }
            UiAction::AddLibraryFolder => {
                if let Some(d) = rfd::FileDialog::new()
                    .set_title("Choose a library folder")
                    .pick_folder()
                {
                    if !self.settings.library_dirs.contains(&d) {
                        self.settings.library_dirs.push(d);
                        self.save_settings();
                    }
                    self.revalidate_library();
                }
            }
            UiAction::RefreshLibrary => self.revalidate_library(),
            UiAction::SetGroupColors(c) => {
                self.settings.editor.group_colors = c;
                self.save_settings();
            }
            UiAction::AddMediaFolder => {
                if let Some(d) = rfd::FileDialog::new()
                    .set_title("Choose a media folder")
                    .pick_folder()
                {
                    if !self.settings.media_dirs.contains(&d) {
                        self.settings.media_dirs.push(d);
                        self.save_settings();
                    }
                    self.ui.media_scanning = true;
                    scan_media(self.settings.media_dirs.clone(), self.proxy.clone());
                }
            }
            UiAction::ImportPlaylist => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Import a playlist")
                    .add_filter("Playlist", &["toml"])
                    .pick_file()
                {
                    self.send(Command::PlaylistImport(p));
                }
            }
            UiAction::DeletePlaylist(i) => {
                let name = self
                    .show
                    .playlists
                    .get(i)
                    .map(|p| p.playlist.name.clone())
                    .unwrap_or_default();
                let answer = rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Warning)
                    .set_title("Delete playlist")
                    .set_description(format!(
                        "Delete the playlist '{name}'? The presentations themselves aren't touched. (The playlist file is kept in the 'deleted' folder.)"
                    ))
                    .set_buttons(rfd::MessageButtons::OkCancelCustom(
                        "Delete".into(),
                        "Cancel".into(),
                    ))
                    .show();
                if matches!(answer, rfd::MessageDialogResult::Custom(ref b) if b == "Delete")
                    || matches!(answer, rfd::MessageDialogResult::Ok)
                {
                    self.send(Command::PlaylistDelete(i));
                }
            }
            UiAction::NewPin => {
                if let Some(r) = &self.remote {
                    r.regenerate_pin();
                }
            }
            UiAction::Listen(a) => self.act_listen(a),
            UiAction::RemoteEnabled(on) => {
                self.settings.web.enabled = on;
                self.save_settings();
                self.remote = None; // stops a running server
                if on {
                    match start_remote(&self.core, &self.settings, &self.remote_images) {
                        Ok(r) => self.remote = Some(r),
                        Err(msg) => self.ui.app_notices.push(msg),
                    }
                }
            }
            UiAction::SetAudioDevice(d) => {
                self.settings.audio_device = d.clone();
                self.save_settings();
                if let Some(o) = &self.output {
                    let _ = o.tx.send(RenderCmd::AudioDevice(d));
                }
            }
            UiAction::RemoveLibraryFolder(i) => {
                if i < self.settings.library_dirs.len() {
                    self.settings.library_dirs.remove(i);
                    self.save_settings();
                }
            }
            UiAction::ChooseNewPresentationsFolder => {
                if let Some(d) = rfd::FileDialog::new()
                    .set_title("Folder for new presentations (.opres)")
                    .pick_folder()
                {
                    self.settings.new_presentations_dir = Some(d);
                    self.save_settings();
                    self.revalidate_library();
                }
            }
            UiAction::ResetNewPresentationsFolder => {
                self.settings.new_presentations_dir = None;
                self.save_settings();
                self.revalidate_library();
            }
            UiAction::RemoveMediaFolder(i) => {
                if i < self.settings.media_dirs.len() {
                    self.settings.media_dirs.remove(i);
                    self.save_settings();
                    self.ui.media_scanning = true;
                    scan_media(self.settings.media_dirs.clone(), self.proxy.clone());
                }
            }
            UiAction::SetMediaScaling(sc) => {
                self.settings.output.media_scaling = sc;
                self.save_settings();
                if let Some(o) = &self.output {
                    let _ = o.tx.send(RenderCmd::MediaScaling(media_scaling(sc)));
                }
            }
            UiAction::SetSlideScaling(sc) => {
                self.settings.output.slide_scaling = sc;
                self.save_settings();
                let _ = self
                    .raster_tx
                    .send(RasterCmd::Stretch(sc == opcore::SlideScaling::Stretch));
            }
            UiAction::SetTileWidth(w) => {
                if self.settings.view.tile_width != w {
                    self.settings.view.tile_width = w;
                    self.save_settings();
                }
            }
            UiAction::CheckForUpdates => {
                self.ui.update.dialog_open = true;
                self.start_update_check(true);
            }
            UiAction::DownloadUpdate => self.start_update_download(),
            UiAction::CancelUpdate => {
                if let Some(c) = &self.ui.update.cancel {
                    c.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            UiAction::SetCheckUpdates(on) => {
                self.settings.updates.check_on_start = on;
                self.save_settings();
            }
            UiAction::SetEsvEnabled(on) => {
                self.settings.integrations.esv.enabled = on;
                self.save_settings();
            }
            UiAction::SetEsvTheme(t) => {
                self.settings.integrations.esv.theme = t;
                self.save_settings();
            }
            UiAction::SetDefaultFont(f) => {
                self.settings.editor.default_font = f;
                self.save_settings();
            }
            UiAction::SetDefaultFontSize(v) => {
                self.settings.editor.default_font_size = v;
                self.save_settings();
            }
            UiAction::SetFitMinSize(v) => {
                self.settings.editor.fit_min_size = v;
                self.save_settings();
            }
            UiAction::SetResolution(r) => {
                self.settings.output.resolution = r;
                self.save_settings();
                self.disable_output();
                if self.show.output_enabled {
                    self.enable_output(el);
                }
            }
            UiAction::ChooseMonitor(i) => {
                let screen = i.and_then(|i| self.screens.iter().find(|s| s.index == i));
                let unchanged = self.output.as_ref().is_some_and(|o| {
                    !o.fallback && screen.is_some_and(|s| s.same_screen(&o.screen))
                });
                if unchanged {
                    return;
                }
                self.settings.output.monitor_name = screen.and_then(|s| s.device.clone());
                self.settings.output.monitor_model = screen.and_then(|s| s.model.clone());
                self.settings.output.monitor_index = None;
                self.monitor_override = None;
                self.save_settings();
                self.disable_output();
                if self.show.output_enabled {
                    self.enable_output(el);
                }
            }
            UiAction::StageEnable(on) => {
                self.settings.stage.enabled = on;
                self.save_settings();
                self.sync_stage(el, false);
                self.update_screen_state();
            }
            UiAction::StageScreen(i) => {
                let screen = self.screens.iter().find(|s| s.index == i);
                let unchanged = self.stage.as_ref().is_some_and(|st| {
                    st.screen
                        .as_ref()
                        .zip(screen)
                        .is_some_and(|(a, b)| a.same_screen(b))
                });
                if unchanged {
                    return;
                }
                self.settings.stage.monitor_name = screen.and_then(|s| s.device.clone());
                self.settings.stage.monitor_model = screen.and_then(|s| s.model.clone());
                // Choosing a screen means: show it there.
                self.settings.stage.enabled = true;
                self.settings.stage.windowed = false;
                self.save_settings();
                self.disable_stage();
                self.sync_stage(el, false);
                self.update_screen_state();
            }
            UiAction::StageWindowed(w) => {
                self.settings.stage.windowed = w;
                self.save_settings();
                self.disable_stage();
                self.sync_stage(el, false);
                self.update_screen_state();
            }
            UiAction::StageLayout(l) => {
                self.settings.stage.layout = l;
                self.save_settings();
                if let Some(st) = &self.stage {
                    st.win.window.request_redraw();
                }
            }
        }
    }

    fn print_bench_summary(&self) {
        let mut l: Vec<f64> = self.latencies.iter().map(|d| ms(*d)).collect();
        l.sort_by(f64::total_cmp);
        if l.is_empty() {
            return;
        }
        let pct = |p: f64| l[((l.len() - 1) as f64 * p).round() as usize];
        println!(
            "slide change latency (command → buffer swap), n={}: min {:.2} ms, median {:.2} ms, p95 {:.2} ms, max {:.2} ms",
            l.len(),
            l[0],
            pct(0.5),
            pct(0.95),
            l[l.len() - 1]
        );
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.started_once {
            return;
        }
        self.started_once = true;
        if let Some((_, due)) = &mut self.capture_ui {
            *due = Some(Instant::now() + Duration::from_secs(3));
        }
        match OperatorWindow::create(el, self.proxy.clone()) {
            Ok(o) => self.operator = Some(o),
            Err(e) => panic!("the operator window couldn't be created: {e}"),
        }
        self.read_screens(el);
        self.update_screen_state();
        self.sync_stage(el, false);
        self.global_keys.sync(&self.settings.keys, &self.proxy);
        self.ui.global_keys = self.global_keys.status.clone();
        if self.show.output_enabled {
            self.enable_output(el);
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.quitting {
            return;
        }
        let is_output = self.output.as_ref().is_some_and(|o| o.id() == id);
        let is_operator = self.operator.as_ref().is_some_and(|o| o.window.id() == id);
        let is_stage = self.stage.as_ref().is_some_and(|s| s.id() == id);
        if let WindowEvent::ModifiersChanged(m) = &event {
            let st = m.state();
            self.mods = opcore::keys::Mods {
                ctrl: st.control_key(),
                alt: st.alt_key(),
                shift: st.shift_key(),
                logo: st.super_key(),
            };
        }
        if let WindowEvent::Focused(false) = &event {
            // Releases while another window is in front never arrive.
            self.mods = opcore::keys::Mods::default();
        }
        if let WindowEvent::KeyboardInput { event: k, .. } = &event
            && is_operator
            && self.capture_key(k)
        {
            return;
        }
        if let WindowEvent::KeyboardInput { event: k, .. } = &event
            && (is_output || is_operator || is_stage)
            && self.handle_key(k, is_operator)
        {
            return; // bound key: don't also hand it to egui
        }
        if is_stage {
            self.stage_event(event);
            return;
        }
        if is_output {
            match event {
                WindowEvent::Resized(s) => {
                    let (width, height) = (s.width.max(1), s.height.max(1));
                    if let Some(o) = &self.output {
                        let _ = o.tx.send(RenderCmd::Resize { width, height });
                    }
                    if self.sent_size != Some((width, height)) {
                        self.sent_size = Some((width, height));
                        let _ = self.raster_tx.send(RasterCmd::Size { width, height });
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Some(o) = &self.output {
                        let _ = o.tx.send(RenderCmd::Redraw);
                    }
                }
                WindowEvent::CloseRequested => self.send(Command::OutputEnable(false)),
                _ => {}
            }
            return;
        }
        if !is_operator {
            return;
        }
        let Some(op) = self.operator.as_mut() else {
            return;
        };
        let response = op.egui.on_window_event(&op.window, &event);
        match event {
            WindowEvent::CloseRequested => {
                if self.confirm_unsaved() {
                    self.quit(el);
                }
            }
            WindowEvent::Resized(s) => {
                op.resize(s.width, s.height);
                op.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                let mut actions = Vec::new();
                let log = self.crash.ui_log.snapshot();
                self.ui.receive_thumbs(&op.egui.egui_ctx, &self.thumbs_rx);
                if let Some(m) = &mut self.ui.media_thumbs {
                    m.receive(&op.egui.egui_ctx);
                }
                if let Some(c) = &mut self.ui.canvas {
                    c.receive(&op.egui.egui_ctx);
                }
                self.ui.remote = match &self.remote {
                    Some(r) => {
                        let join = r.join_url();
                        // Re-encode the QR code only when its link changes (a new PIN).
                        let qr = match &self.ui.remote {
                            ui::RemoteStatus {
                                join_url: Some(j),
                                qr: Some(q),
                                ..
                            } if *j == join => Some(q.clone()),
                            _ => ui::Qr::new(&join).map(Arc::new),
                        };
                        ui::RemoteStatus {
                            url: Some(r.url().to_owned()),
                            pin: r.pin(),
                            clients: r.clients(),
                            join_url: Some(join),
                            qr,
                        }
                    }
                    None => ui::RemoteStatus::default(),
                };
                self.ui.listen = self.listen.as_mut().map(|l| l.status().clone());
                let (show, settings, ui_state, thumbs) =
                    (&self.show, &self.settings, &mut self.ui, &self.thumbs_tx);
                let capture = self
                    .capture_ui
                    .as_ref()
                    .filter(|(_, due)| due.is_some_and(|d| Instant::now() >= d))
                    .map(|(p, _)| p.clone());
                op.frame(
                    // egui may run a frame twice (a discarded first pass when the layout
                    // changes); keep what both passes asked for.
                    |ui| actions.extend(ui::draw(ui, ui_state, show, settings, thumbs, &log)),
                    capture.as_deref(),
                );
                if capture.is_some() {
                    self.capture_ui = None;
                    self.quit(el);
                    return;
                }
                for a in actions {
                    self.act(el, a);
                }
            }
            _ => {
                if response.repaint {
                    op.window.request_redraw();
                }
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        if self.quitting {
            return;
        }
        match event {
            UserEvent::Snapshot => self.on_snapshot(el),
            UserEvent::Repaint(delay) => {
                if delay.is_zero() {
                    self.request_redraw();
                } else {
                    el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + delay));
                }
            }
            UserEvent::StageRepaint(delay) => {
                if let Some(st) = &self.stage {
                    if delay.is_zero() {
                        st.win.window.request_redraw();
                    } else {
                        self.stage_tick = self.stage_tick.min(Instant::now() + delay);
                    }
                }
            }
            UserEvent::ThumbReady => self.request_redraw(),
            UserEvent::GlobalKey(id) => {
                let Some((l, chord)) = self.global_keys.action(id) else {
                    return;
                };
                // A taken key never reaches the window, so Settings → Keys gets it here.
                if let Some(target) = self.ui.key_capture.take() {
                    let chord = chord.to_owned();
                    let list = self.settings.keys.list_mut(target);
                    if !list.iter().any(|k| k.eq_ignore_ascii_case(&chord)) {
                        list.push(chord);
                        self.keys_changed();
                    }
                    self.request_redraw();
                } else {
                    self.listen_key(l);
                }
            }
            UserEvent::Library(idx, status) => {
                self.ui.library = *idx;
                self.ui.library_status = status;
                self.request_redraw();
            }
            UserEvent::Media(scan) => {
                if !scan.unreadable.is_empty() {
                    let names: Vec<String> = scan
                        .unreadable
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect();
                    self.ui.app_notices.push(format!(
                        "Some media folders couldn't be read: {}. Their files aren't listed; check the drive is connected and you have access.",
                        names.join(", ")
                    ));
                }
                if scan.truncated {
                    self.ui.app_notices.push(
                        "The media folders hold more than 50,000 files; only the first 50,000 are listed. Choose smaller folders."
                            .into(),
                    );
                }
                self.ui.media = *scan;
                self.ui.media_scanning = false;
                self.request_redraw();
            }
            UserEvent::MediaFailed(msg) => {
                self.ui.app_notices.push(msg);
                if self.ui.app_notices.len() > 20 {
                    self.ui.app_notices.remove(0);
                }
                self.request_redraw();
            }
            UserEvent::AudioDevices(r) => {
                match r {
                    Ok(d) => self.ui.audio_devices = d,
                    Err(e) => self.ui.app_notices.push(e),
                }
                self.request_redraw();
            }
            UserEvent::FontsReady { elapsed, faces } => {
                tracing::info!(faces, elapsed_ms = ms(elapsed), "fonts ready");
                // With no output window there's no media warm-up to wait for.
                if self.output.is_none() {
                    self.list_audio_devices();
                }
            }
            UserEvent::MediaEnded(p) => self.send(Command::MediaEnded(p)),
            UserEvent::Update(m) => self.on_update(el, m),
            UserEvent::MediaProgress(p) => {
                if self.ui.media_progress != p {
                    self.ui.media_progress = p;
                    self.request_redraw();
                }
            }
            UserEvent::MediaWarm => {
                self.mpv_ready
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                self.list_audio_devices();
            }
            UserEvent::RenderFailed { index, message } => {
                tracing::warn!(slide = index + 1, %message, "slide not shown");
                self.ui
                    .app_notices
                    .push(format!("Slide {}: {message}", index + 1));
                if self.ui.app_notices.len() > 20 {
                    self.ui.app_notices.remove(0);
                }
                self.request_redraw();
            }
            UserEvent::Presented {
                index,
                latency,
                upload,
                at,
            } => {
                if !self.cold_start_logged && index.is_some() {
                    self.cold_start_logged = true;
                    let cold = at.duration_since(self.started);
                    tracing::info!(cold_start_ms = ms(cold), "first slide on screen");
                    println!(
                        "cold start (process start → first slide presented): {:.1} ms",
                        ms(cold)
                    );
                    if self.capture.is_some() {
                        self.capture_due = Some(Instant::now() + self.capture_delay);
                    }
                    if let Some(b) = &mut self.bench {
                        b.next_at = Some(Instant::now() + b.interval);
                    }
                    return;
                }
                // Only after the first slide is up: earlier events include startup time.
                if let Some(l) = latency.filter(|_| self.cold_start_logged) {
                    tracing::info!(
                        slide = index.map(|i| i + 1),
                        latency_ms = ms(l),
                        upload_ms = ms(upload),
                        "slide change presented"
                    );
                    if let Some(b) = &mut self.bench {
                        self.latencies.push(l);
                        b.remaining = b.remaining.saturating_sub(1);
                        if b.remaining == 0 {
                            self.print_bench_summary();
                            self.quit(el);
                            return;
                        }
                        b.next_at = Some(Instant::now() + b.interval);
                    }
                }
            }
            UserEvent::Captured { path, result } => {
                match result {
                    Ok(()) => println!("captured output to {}", path.display()),
                    Err(e) => {
                        eprintln!("capture failed: {e}");
                        self.exit_code = ExitCode::FAILURE;
                    }
                }
                if self.bench.is_none() {
                    self.quit(el);
                }
            }
            UserEvent::OutputFailed(msg) => {
                let e = error::OutputError::Lost(msg);
                self.ui.app_notices.push(e.user_message());
                self.recreate_attempts += 1;
                self.disable_output();
                self.enable_output(el);
                if self.recreate_attempts > 1 || self.output.is_none() {
                    // Unrecoverable per the error-handling rules: the output can't be restored.
                    panic!("output GL context lost and could not be recreated: {e}");
                }
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.poll_screens(el);
        self.tick_stage();
        self.about_to_wait_inner(el);
        // Wake for the next screen check and stage clock tick, unless something else
        // wakes us sooner.
        let mut due = self.screens_due;
        if self.stage.is_some() {
            due = due.min(self.stage_tick);
        }
        match el.control_flow() {
            ControlFlow::Poll => {}
            ControlFlow::WaitUntil(t) if t > Instant::now() && t <= due => {}
            _ => el.set_control_flow(ControlFlow::WaitUntil(due)),
        }
    }
}

impl App {
    fn stage_event(&mut self, event: WindowEvent) {
        let Some(st) = self.stage.as_mut() else {
            return;
        };
        let response = st.win.egui.on_window_event(&st.win.window, &event);
        match event {
            WindowEvent::CloseRequested => {
                // Closing the (windowed) stage display turns it off.
                self.settings.stage.enabled = false;
                self.save_settings();
                self.disable_stage();
                self.update_screen_state();
            }
            WindowEvent::Resized(s) => {
                st.win.resize(s.width, s.height);
                st.win.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                let view = stage::StageView::from_show(&self.show, Instant::now());
                let layout = &self.settings.stage.layout;
                st.win.frame(
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
                            .show(ui, |ui| stage::draw(ui, &view, layout));
                    },
                    None,
                );
            }
            _ => {
                if response.repaint {
                    st.win.window.request_redraw();
                }
            }
        }
    }

    /// Redraw the stage display when its clock or slide timer changes (once a second).
    fn tick_stage(&mut self) {
        let Some(st) = &self.stage else { return };
        let now = Instant::now();
        if now >= self.stage_tick {
            st.win.window.request_redraw();
            self.stage_tick = now + Duration::from_secs(1);
        }
    }
    fn about_to_wait_inner(&mut self, el: &ActiveEventLoop) {
        if let Some((due, media)) = self.switch_background.clone() {
            if Instant::now() >= due {
                self.switch_background = None;
                self.send(Command::SetBackground {
                    media: Some(media),
                    next: None,
                });
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(due));
            }
        }
        if let Some(due) = self.capture_due {
            if Instant::now() >= due {
                self.capture_due = None;
                if let (Some(path), Some(out)) = (self.capture.take(), self.output.as_ref()) {
                    let _ = out.tx.send(RenderCmd::Capture(path));
                }
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(due));
                return;
            }
        }
        if let Some((_, Some(due))) = &self.capture_ui {
            if Instant::now() >= *due {
                self.request_redraw();
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(*due));
            }
        }
        let Some(due) = self.bench.as_ref().and_then(|b| b.next_at) else {
            return;
        };
        if Instant::now() >= due {
            if let Some(b) = &mut self.bench {
                b.next_at = None;
            }
            // Wrap to the start so long benches keep going.
            let at_end = self
                .show
                .live
                .as_ref()
                .is_some_and(|l| opcore::next_enabled(&l.order, l.position).is_none());
            if at_end && let Some(l) = &self.show.live {
                let first = opcore::next_enabled(&l.order, None).unwrap_or(0);
                self.send(Command::GoTo {
                    presentation: l.path.clone(),
                    position: first,
                });
            } else {
                self.send(Command::Next);
            }
        } else {
            el.set_control_flow(ControlFlow::WaitUntil(due));
        }
    }
}
