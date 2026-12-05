//! Output window lifecycle. The window lives on the event-loop thread (winit
//! requires it); its GL context and surface are handed to a dedicated render
//! thread. Disabling the output destroys the window and releases the monitor.
#![allow(unsafe_code)] // glutin context/surface creation is unsafe; confined to `create`.

use std::thread::JoinHandle;

use crossbeam_channel::Sender;
use glutin::config::{ConfigTemplateBuilder, GlConfig as _};
use glutin::context::{ContextApi, ContextAttributesBuilder, GlProfile, Version};
use glutin::display::{GetGlDisplay as _, GlDisplay as _};
use glutin_winit::{DisplayBuilder, GlWindow as _};
use raw_window_handle::HasWindowHandle as _;
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::monitor::MonitorHandle;
use winit::window::{Fullscreen, Window, WindowId};

use crate::UserEvent;
use crate::displays::{self, Screen};
use crate::error::OutputError;
use crate::gl::{self, GlParts};
use crate::raster::RenderCmd;

/// Which screen to put the output on.
#[derive(Debug, Clone)]
pub enum MonitorChoice {
    /// The screen saved in settings (see [`displays::find`]). If it isn't connected,
    /// another screen is chosen as for `Auto`, and the output says so.
    Saved {
        device: Option<String>,
        model: Option<String>,
        avoid: Vec<MonitorHandle>,
    },
    /// Index into the list of connected displays (`--monitor`).
    Index(usize),
    /// A screen that is neither one of `avoid` (the operator window's and the stage
    /// display's) nor the main one. Never covers the operator's screen by surprise:
    /// if there is no such screen, the output stays off with an error.
    Auto { avoid: Vec<MonitorHandle> },
}

pub struct OutputWindow {
    pub window: Window,
    pub tx: Sender<RenderCmd>,
    thread: Option<JoinHandle<()>>,
    /// The screen it is on.
    pub screen: Screen,
    /// The saved screen wasn't connected, so this one was chosen instead.
    pub fallback: bool,
    /// Resolutions the output's display offers (for the settings list).
    pub resolutions: Vec<(u32, u32)>,
}

/// The screen for `choice`, and whether it stands in for a saved screen that isn't
/// connected.
pub fn pick_monitor(
    event_loop: &ActiveEventLoop,
    choice: &MonitorChoice,
) -> Result<(Screen, MonitorHandle, bool), OutputError> {
    let (screens, handles) = displays::list(event_loop);
    if screens.is_empty() {
        return Err(OutputError::NoMonitors);
    }
    let auto = |avoid: &[MonitorHandle]| {
        let primary = event_loop.primary_monitor();
        handles
            .iter()
            .position(|m| !avoid.contains(m) && Some(m) != primary.as_ref())
    };
    let found = |i: usize, fallback: bool| (screens[i].clone(), handles[i].clone(), fallback);
    match choice {
        MonitorChoice::Index(i) => {
            if *i < screens.len() {
                Ok(found(*i, false))
            } else {
                Err(OutputError::MonitorNotFound {
                    requested: *i,
                    available: screens.iter().map(|s| s.details(&screens)).collect(),
                })
            }
        }
        MonitorChoice::Saved {
            device,
            model,
            avoid,
        } => {
            let saved = displays::SavedScreen {
                device: device.as_deref(),
                model: model.as_deref(),
            };
            if let Some(i) = displays::find(&screens, saved) {
                return Ok(found(i, false));
            }
            let name = model.clone().or_else(|| device.clone()).unwrap_or_default();
            auto(avoid)
                .map(|i| found(i, true))
                .ok_or(OutputError::ScreenMissing { name })
        }
        MonitorChoice::Auto { avoid } => auto(avoid)
            .map(|i| found(i, false))
            .ok_or(OutputError::NoSecondary),
    }
}

/// Distinct resolutions the display offers, largest first.
pub fn resolutions(m: &MonitorHandle) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = m
        .video_modes()
        .map(|vm| (vm.size().width, vm.size().height))
        .collect();
    v.sort_by_key(|&(w, h)| std::cmp::Reverse((w * h, w)));
    v.dedup();
    v
}

/// Borderless at the display's current mode, or exclusive at `resolution` (the
/// display's highest refresh rate for it) when one is asked for. A resolution the
/// display doesn't offer falls back to borderless, logged.
fn fullscreen_for(monitor: &MonitorHandle, resolution: Option<(u32, u32)>) -> Fullscreen {
    let Some((w, h)) = resolution else {
        return Fullscreen::Borderless(Some(monitor.clone()));
    };
    if (monitor.size().width, monitor.size().height) == (w, h) {
        // Already in that mode: borderless avoids a needless mode switch.
        return Fullscreen::Borderless(Some(monitor.clone()));
    }
    match monitor
        .video_modes()
        .filter(|vm| (vm.size().width, vm.size().height) == (w, h))
        .max_by_key(|vm| (vm.refresh_rate_millihertz(), vm.bit_depth()))
    {
        Some(vm) => {
            tracing::info!(
                width = w,
                height = h,
                refresh_mhz = vm.refresh_rate_millihertz(),
                "output switches display mode"
            );
            Fullscreen::Exclusive(vm)
        }
        None => {
            tracing::warn!(
                width = w,
                height = h,
                offered = ?resolutions(monitor),
                "the output display doesn't offer that resolution; using its current one"
            );
            Fullscreen::Borderless(Some(monitor.clone()))
        }
    }
}

impl OutputWindow {
    /// Open a borderless fullscreen output on the chosen display (or a plain window
    /// when `windowed`, for development), set up GL, and start its render thread.
    pub fn create(
        event_loop: &ActiveEventLoop,
        choice: MonitorChoice,
        windowed: Option<(u32, u32)>,
        audio_device: Option<String>,
        scaling: media::Scaling,
        resolution: Option<(u32, u32)>,
        events: EventLoopProxy<UserEvent>,
    ) -> Result<OutputWindow, OutputError> {
        let (screen, monitor, fallback) = pick_monitor(event_loop, &choice)?;
        let monitor_name = screen.name();
        let mut attrs = crate::with_icon(Window::default_attributes())
            .with_title("OpenPresenter Output")
            .with_decorations(windowed.is_some());
        attrs = if let Some((w, h)) = windowed {
            attrs
                .with_inner_size(winit::dpi::PhysicalSize::new(w, h))
                .with_position(monitor.position())
        } else {
            attrs.with_fullscreen(Some(fullscreen_for(&monitor, resolution)))
        };
        // The fullscreen output is part of the app, not a second program: keep it off
        // the Windows taskbar so operators only see one OpenPresenter button. The
        // --windowed-output development window stays on it so it can be found.
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows as _;
            attrs = attrs.with_skip_taskbar(windowed.is_none());
        }

        let resolutions = resolutions(&monitor);
        let (window, config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs.clone()))
            .build(event_loop, ConfigTemplateBuilder::new(), |configs| {
                // No multisampling: frames are drawn 1:1 from pre-rendered pixels.
                #[allow(clippy::expect_used)]
                // glutin only calls the picker with at least one config
                configs
                    .min_by_key(|c| c.num_samples())
                    .expect("glutin offered no GL configs")
            })
            .map_err(|e| OutputError::Window(e.to_string()))?;
        let window = match window {
            Some(w) => w,
            None => glutin_winit::finalize_window(event_loop, attrs, &config)
                .map_err(|e| OutputError::Window(e.to_string()))?,
        };
        window.set_cursor_visible(false);

        let display = config.display();
        let raw = window
            .window_handle()
            .map_err(|e| OutputError::Window(e.to_string()))?
            .as_raw();
        let ctx_attrs = ContextAttributesBuilder::new()
            .with_profile(GlProfile::Core)
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .build(Some(raw));
        let context = unsafe { display.create_context(&config, &ctx_attrs) }
            .map_err(|e| OutputError::Gl(e.to_string()))?;
        let surface_attrs = window
            .build_surface_attributes(Default::default())
            .map_err(|e| OutputError::Gl(e.to_string()))?;
        let surface = unsafe { display.create_window_surface(&config, &surface_attrs) }
            .map_err(|e| OutputError::Gl(e.to_string()))?;

        let size = window.inner_size();
        let (tx, rx) = crossbeam_channel::unbounded();
        let parts = GlParts {
            context,
            surface,
            display,
            width: size.width.max(1),
            height: size.height.max(1),
            self_tx: tx.clone(),
            audio_device,
            scaling,
        };
        let thread = std::thread::Builder::new()
            .name("output-render".into())
            .spawn(move || gl::run(parts, &rx, &events))
            .map_err(|e| OutputError::Window(format!("couldn't start render thread: {e}")))?;
        tracing::info!(monitor = %monitor_name, width = size.width, height = size.height, windowed = windowed.is_some(), "output window open");
        Ok(OutputWindow {
            window,
            tx,
            thread: Some(thread),
            screen,
            fallback,
            resolutions,
        })
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    pub fn size(&self) -> (u32, u32) {
        let s = self.window.inner_size();
        (s.width.max(1), s.height.max(1))
    }

    /// Stop the render thread (which releases GL), then drop the window so the
    /// display is released.
    pub fn destroy(mut self) {
        let _ = self.tx.send(RenderCmd::Stop);
        if let Some(t) = self.thread.take()
            && let Err(panic) = t.join()
        {
            // The render thread panicked: an unrecoverable fault. Re-raise it here.
            std::panic::resume_unwind(panic);
        }
        // A changed display mode isn't undone by closing the window: leave fullscreen
        // first so Windows puts the display back the way it was.
        if matches!(self.window.fullscreen(), Some(Fullscreen::Exclusive(_))) {
            self.window.set_fullscreen(None);
        }
        tracing::info!(monitor = %self.screen.name(), "output window closed");
    }
}
