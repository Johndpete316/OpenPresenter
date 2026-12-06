//! User settings (TOML). Missing fields take defaults, so older files keep working.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Command;
use crate::keys::{Chord, ListenKey, Mods, binding_matches};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Folders scanned for presentations (`.pro6` and `.opres`).
    pub library_dirs: Vec<PathBuf>,
    /// Where new presentations (`.opres`) are saved; `None` = the first library folder.
    /// Also scanned as part of the library. Keeps OpenPresenter's own files apart from
    /// the `.pro6` library while both are in use.
    pub new_presentations_dir: Option<PathBuf>,
    /// Folders listed in the media bin.
    pub media_dirs: Vec<PathBuf>,
    /// Extra font folders (in addition to installed fonts).
    pub font_dirs: Vec<PathBuf>,
    pub output: OutputSettings,
    pub keys: KeyBindings,
    /// mpv audio device name (`None` = system default). Used from M5.
    pub audio_device: Option<String>,
    pub web: WebSettings,
    pub stage: StageSettings,
    pub editor: EditorSettings,
    pub view: ViewSettings,
    pub integrations: IntegrationSettings,
    pub updates: UpdateSettings,
    pub listen: ListenSettings,
}

/// Audio follow (Settings → Audio follow): oplisten listens to the piano and can
/// advance hymn slides at the end of each verse. Off unless turned on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListenSettings {
    /// Show the Listen and Auto buttons on the toolbar.
    pub enabled: bool,
    /// Audio input name (`None` = the system's default input).
    pub device: Option<String>,
    /// Input channel, 1-based; 0 mixes all channels.
    pub channel: u16,
    /// Start listening when OpenPresenter starts.
    pub listen_on_start: bool,
    /// Auto-advance is on when listening starts.
    pub auto_on_start: bool,
    /// Confidence (0.5–1.0) a suggestion needs for an auto-advance.
    pub threshold: f32,
    /// Show the confidence percentage on the toolbar.
    pub show_confidence: bool,
    /// Keep each run's recording and logs.
    pub keep_recordings: bool,
    /// Save what was learned (references) for next time.
    pub learn: bool,
    /// Where recordings and references go (`None` = Documents\OpenPresenter Listen).
    pub folder: Option<PathBuf>,
}

impl Default for ListenSettings {
    fn default() -> Self {
        ListenSettings {
            enabled: false,
            device: None,
            channel: 0,
            listen_on_start: false,
            auto_on_start: false,
            threshold: 0.95,
            show_confidence: true,
            keep_recordings: true,
            learn: true,
            folder: None,
        }
    }
}

/// Updates from GitHub Releases (Settings → General).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Ask GitHub for a newer release once each time the program starts.
    pub check_on_start: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        UpdateSettings {
            check_on_start: true,
        }
    }
}

/// Optional connections to outside services (Settings → Integrations).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationSettings {
    pub esv: EsvSettings,
}

/// ESV Bible API (api.esv.org): scripture presentations from a reference. The API
/// token isn't kept here but in the system's credential store.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EsvSettings {
    pub enabled: bool,
    /// Theme (UUID) for scripture slides; `None` = the plain look.
    pub theme: Option<String>,
}

/// How the operator window looks (remembered between runs).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    /// Slide tile width in the presentation grid, in points (0 = the default size).
    pub tile_width: f32,
}

/// Slide editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorSettings {
    /// Fit Text never shrinks the main text size below this (canvas pixels).
    pub fit_min_size: f64,
    /// Colours for groups made by Paste Lyrics, by name ("Verse" also matches
    /// "Verse 2").
    pub group_colors: Vec<GroupColor>,
    /// Font of the plain look for new presentations (scripture too).
    pub default_font: String,
    /// Text size of the plain look, canvas pixels; 0 = sized for the canvas.
    pub default_font_size: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupColor {
    pub name: String,
    pub color: [u8; 3],
}

impl Default for EditorSettings {
    fn default() -> Self {
        let c = |name: &str, color: [u8; 3]| GroupColor {
            name: name.into(),
            color,
        };
        EditorSettings {
            fit_min_size: 24.0,
            group_colors: vec![
                c("Verse", [40, 110, 230]),
                c("Pre-Chorus", [240, 140, 30]),
                c("Chorus", [220, 40, 50]),
                c("Bridge", [150, 60, 200]),
                c("Tag", [20, 160, 140]),
                c("Intro", [120, 120, 120]),
                c("Outro", [120, 120, 120]),
                c("Ending", [120, 120, 120]),
            ],
            default_font: "Arial".into(),
            default_font_size: 0.0,
        }
    }
}

/// Phone remote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSettings {
    pub enabled: bool,
    pub port: u16,
    /// Listen address; `None` = this PC's LAN address.
    pub bind: Option<String>,
    /// PIN digits, 4–6.
    pub pin_length: u8,
}

impl Default for WebSettings {
    fn default() -> Self {
        WebSettings {
            enabled: true,
            port: 8686,
            bind: None,
            pin_length: 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSettings {
    pub enabled: bool,
    /// Display name as reported by the OS (preferred, survives re-plugging).
    pub monitor_name: Option<String>,
    /// Fallback display index when the name isn't found. Only read from older
    /// settings files: a position in the list can be the operator's screen after a
    /// change, so it is no longer used to find the output's screen.
    pub monitor_index: Option<usize>,
    /// The display's model name as the OS reports it ("DELL U2415"), so a display
    /// Windows renumbers (another port, re-plugged) is still found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_model: Option<String>,
    /// Switch the output display to this mode while the output is open
    /// (`None` = leave the display as Windows has it).
    pub resolution: Option<Resolution>,
    /// How background images and videos fill the output.
    pub media_scaling: MediaScaling,
    /// How the slide itself (text, its colour) fills an output of another shape.
    pub slide_scaling: SlideScaling,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlideScaling {
    /// Keep the slide's shape: centred, black bars on the sides that don't fit.
    #[default]
    Fit,
    /// Stretch the slide to the output's shape, as ProPresenter does. For a 16:9
    /// signal shown by a 4:3 projector (which squeezes it back), this is the one that
    /// looks right on the projector.
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaScaling {
    /// Cover the whole output, cropping edges that don't fit (no black bars).
    #[default]
    Fill,
    /// Show the whole picture, black bars where the shapes differ.
    Fit,
    /// Stretch to the output's shape.
    Stretch,
}

impl Default for OutputSettings {
    fn default() -> Self {
        OutputSettings {
            enabled: true,
            monitor_name: None,
            monitor_index: None,
            monitor_model: None,
            resolution: None,
            media_scaling: MediaScaling::Fill,
            slide_scaling: SlideScaling::Fit,
        }
    }
}

/// Stage display: a confidence monitor for the people on stage, on its own screen,
/// showing the live slide's text, the next slide, a clock and the slide notes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StageSettings {
    pub enabled: bool,
    /// The screen it goes on (OS device name and model name, as for the output).
    /// There is no automatic choice: with none chosen it stays off.
    pub monitor_name: Option<String>,
    pub monitor_model: Option<String>,
    /// Show it in an ordinary window instead of full screen on `monitor_name`
    /// (to try it with one screen, or to put it on a screen by hand).
    pub windowed: bool,
    pub layout: StageLayout,
}

/// What the stage display shows and how big.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StageLayout {
    pub current: bool,
    pub next: bool,
    pub clock: bool,
    pub notes: bool,
    /// Count down to the next automatic slide change while slides advance on a timer.
    pub slide_timer: bool,
    /// A line saying when the audience sees no text (cleared, blanked, frozen).
    pub status: bool,
    /// 24-hour clock instead of 12-hour with AM/PM.
    pub clock_24h: bool,
    /// Largest text size, points (text shrinks to fit its area).
    pub text_size: f32,
    /// Share of the slide area the next slide gets (0.2–0.6).
    pub next_share: f32,
}

impl Default for StageLayout {
    fn default() -> Self {
        StageLayout {
            current: true,
            next: true,
            clock: true,
            notes: true,
            slide_timer: true,
            status: true,
            clock_24h: false,
            text_size: 72.0,
            next_share: 0.35,
        }
    }
}

/// Key names follow winit's logical key names (`PageDown`, `ArrowRight`, `F1`,
/// `Space`) or a single character (`.`, `b`), optionally with modifiers
/// (`Ctrl+Alt+F13`; see [`crate::keys`]). Matching is case-insensitive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyBindings {
    pub next: Vec<String>,
    pub prev: Vec<String>,
    pub clear_text: Vec<String>,
    pub clear_background: Vec<String>,
    pub clear_all: Vec<String>,
    /// Toggles Freeze / Blank.
    pub freeze: Vec<String>,
    pub blank: Vec<String>,
    /// Turns audio follow's auto-advance on and off (while listening).
    pub listen_auto: Vec<String>,
    /// Audio follow: auto-advance on (starts listening if needed) / off.
    pub listen_auto_on: Vec<String>,
    pub listen_auto_off: Vec<String>,
    /// Audio follow: start / stop listening, or one key for both.
    pub listen_toggle: Vec<String>,
    pub listen_start: Vec<String>,
    pub listen_stop: Vec<String>,
    /// The audio follow keys also work while another program is in front (for a
    /// Stream Deck or a macro pad). Only keys with Ctrl, Alt or Super, or F13–F24,
    /// are taken system-wide, so typing elsewhere is never affected.
    pub listen_global: bool,
}

impl Default for KeyBindings {
    fn default() -> Self {
        let v = |keys: &[&str]| keys.iter().map(|k| (*k).to_owned()).collect();
        KeyBindings {
            // Clickers send PageDown/PageUp (some send arrows); their "blank" button sends `.` or `b`.
            next: v(&["PageDown", "ArrowRight", "ArrowDown", "Space"]),
            prev: v(&["PageUp", "ArrowLeft", "ArrowUp"]),
            clear_text: v(&["F3"]),
            clear_background: v(&["F2"]),
            clear_all: v(&["F1", ".", "b", "Clear"]),
            freeze: v(&["F4"]),
            blank: v(&["F5"]),
            listen_auto: v(&["F6"]),
            listen_auto_on: Vec::new(),
            listen_auto_off: Vec::new(),
            listen_toggle: Vec::new(),
            listen_start: Vec::new(),
            listen_stop: Vec::new(),
            listen_global: false,
        }
    }
}

/// Which list of [`KeyBindings`] (for the settings page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAction {
    Next,
    Prev,
    ClearText,
    ClearBackground,
    ClearAll,
    Freeze,
    Blank,
    Listen(ListenKey),
}

impl KeyAction {
    /// In the order they're checked (and shown).
    pub const ALL: [KeyAction; 13] = [
        KeyAction::Next,
        KeyAction::Prev,
        KeyAction::ClearText,
        KeyAction::ClearBackground,
        KeyAction::ClearAll,
        KeyAction::Freeze,
        KeyAction::Blank,
        KeyAction::Listen(ListenKey::Toggle),
        KeyAction::Listen(ListenKey::Start),
        KeyAction::Listen(ListenKey::Stop),
        KeyAction::Listen(ListenKey::AutoToggle),
        KeyAction::Listen(ListenKey::AutoOn),
        KeyAction::Listen(ListenKey::AutoOff),
    ];

    pub fn label(self) -> &'static str {
        match self {
            KeyAction::Next => "Next",
            KeyAction::Prev => "Previous",
            KeyAction::ClearText => "Clear Text",
            KeyAction::ClearBackground => "Clear Background",
            KeyAction::ClearAll => "Clear All",
            KeyAction::Freeze => "Freeze",
            KeyAction::Blank => "Blank",
            KeyAction::Listen(ListenKey::Toggle) => "Listen: start/stop",
            KeyAction::Listen(ListenKey::Start) => "Listen: start",
            KeyAction::Listen(ListenKey::Stop) => "Listen: stop",
            KeyAction::Listen(ListenKey::AutoToggle) => "Auto: on/off",
            KeyAction::Listen(ListenKey::AutoOn) => "Auto: on",
            KeyAction::Listen(ListenKey::AutoOff) => "Auto: off",
        }
    }
}

impl KeyBindings {
    pub fn list(&self, a: KeyAction) -> &Vec<String> {
        match a {
            KeyAction::Next => &self.next,
            KeyAction::Prev => &self.prev,
            KeyAction::ClearText => &self.clear_text,
            KeyAction::ClearBackground => &self.clear_background,
            KeyAction::ClearAll => &self.clear_all,
            KeyAction::Freeze => &self.freeze,
            KeyAction::Blank => &self.blank,
            KeyAction::Listen(ListenKey::Toggle) => &self.listen_toggle,
            KeyAction::Listen(ListenKey::Start) => &self.listen_start,
            KeyAction::Listen(ListenKey::Stop) => &self.listen_stop,
            KeyAction::Listen(ListenKey::AutoToggle) => &self.listen_auto,
            KeyAction::Listen(ListenKey::AutoOn) => &self.listen_auto_on,
            KeyAction::Listen(ListenKey::AutoOff) => &self.listen_auto_off,
        }
    }

    pub fn list_mut(&mut self, a: KeyAction) -> &mut Vec<String> {
        match a {
            KeyAction::Next => &mut self.next,
            KeyAction::Prev => &mut self.prev,
            KeyAction::ClearText => &mut self.clear_text,
            KeyAction::ClearBackground => &mut self.clear_background,
            KeyAction::ClearAll => &mut self.clear_all,
            KeyAction::Freeze => &mut self.freeze,
            KeyAction::Blank => &mut self.blank,
            KeyAction::Listen(ListenKey::Toggle) => &mut self.listen_toggle,
            KeyAction::Listen(ListenKey::Start) => &mut self.listen_start,
            KeyAction::Listen(ListenKey::Stop) => &mut self.listen_stop,
            KeyAction::Listen(ListenKey::AutoToggle) => &mut self.listen_auto,
            KeyAction::Listen(ListenKey::AutoOn) => &mut self.listen_auto_on,
            KeyAction::Listen(ListenKey::AutoOff) => &mut self.listen_auto_off,
        }
    }

    /// What a key press does: audio follow lists first, then the core's commands.
    pub fn action_for(&self, key: &str, mods: Mods) -> Option<KeyAction> {
        let hit = |list: &[String]| list.iter().any(|b| binding_matches(b, key, mods));
        let mut order = KeyAction::ALL;
        order.rotate_left(7); // audio follow first: its keys are deliberate choices
        order.into_iter().find(|a| hit(self.list(*a)))
    }

    /// The audio follow action for a key press, if any.
    pub fn listen_for(&self, key: &str, mods: Mods) -> Option<ListenKey> {
        match self.action_for(key, mods)? {
            KeyAction::Listen(l) => Some(l),
            _ => None,
        }
    }

    /// The command bound to a key name (no modifiers held), if any.
    pub fn command_for(&self, key: &str) -> Option<Command> {
        self.command_for_press(key, Mods::default())
    }

    /// The core command for a key press, if any.
    pub fn command_for_press(&self, key: &str, mods: Mods) -> Option<Command> {
        Some(match self.action_for(key, mods)? {
            KeyAction::Next => Command::Next,
            KeyAction::Prev => Command::Prev,
            KeyAction::ClearAll => Command::ClearAll,
            KeyAction::ClearText => Command::ClearText,
            KeyAction::ClearBackground => Command::ClearBackground,
            KeyAction::Freeze => Command::FreezeToggle,
            KeyAction::Blank => Command::BlankToggle,
            KeyAction::Listen(_) => return None,
        })
    }

    /// Other actions already using this chord (to warn on the settings page).
    pub fn conflicts(&self, chord: &str, except: KeyAction) -> Vec<KeyAction> {
        let Some(c) = Chord::parse(chord) else {
            return Vec::new();
        };
        KeyAction::ALL
            .into_iter()
            .filter(|a| *a != except)
            .filter(|a| {
                self.list(*a)
                    .iter()
                    .filter_map(|b| Chord::parse(b))
                    .any(|b| b.matches(&c.key, c.mods) || c.matches(&b.key, b.mods))
            })
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("{path}: {source}", path = .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {message}", path = .path.display())]
    Format { path: PathBuf, message: String },
}

impl SettingsError {
    pub fn user_message(&self) -> String {
        match self {
            SettingsError::Io { source, .. } => {
                format!("Settings couldn't be read or saved ({source}). Defaults are used for now.")
            }
            SettingsError::Format { message, .. } => {
                format!(
                    "The settings file has a mistake ({message}). Defaults are used until it's fixed."
                )
            }
        }
    }
}

impl Settings {
    /// Every folder the library reads: the library folders, then the new-presentations
    /// folder if it isn't one of them (or inside one).
    pub fn library_folders(&self) -> Vec<PathBuf> {
        let mut v = self.library_dirs.clone();
        if let Some(d) = &self.new_presentations_dir
            && !v.iter().any(|l| d.starts_with(l))
        {
            v.push(d.clone());
        }
        v
    }

    /// The folder new presentations are saved in.
    pub fn new_presentations_folder(&self) -> Option<PathBuf> {
        self.new_presentations_dir
            .clone()
            .or_else(|| self.library_dirs.first().cloned())
    }

    /// Load settings; a missing file gives defaults.
    pub fn load(path: &Path) -> Result<Settings, SettingsError> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| SettingsError::Format {
                path: path.into(),
                message: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(source) => Err(SettingsError::Io {
                path: path.into(),
                source,
            }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let text = toml::to_string_pretty(self).map_err(|e| SettingsError::Format {
            path: path.into(),
            message: e.to_string(),
        })?;
        crate::write_atomic(path, text.as_bytes()).map_err(|source| SettingsError::Io {
            path: path.into(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_partial_files() {
        let k = KeyBindings::default();
        assert_eq!(k.command_for("pagedown"), Some(Command::Next));
        assert_eq!(k.command_for("PageUp"), Some(Command::Prev));
        assert_eq!(k.command_for("F1"), Some(Command::ClearAll));
        assert_eq!(k.command_for("B"), Some(Command::ClearAll));
        assert_eq!(k.command_for("F3"), Some(Command::ClearText));
        assert_eq!(k.command_for("x"), None);
        let s: Settings =
            toml::from_str("library_dirs = [\"/lib\"]\n[keys]\nnext = [\"Enter\"]\n").unwrap();
        assert_eq!(s.library_dirs, [PathBuf::from("/lib")]);
        assert_eq!(s.keys.command_for("Enter"), Some(Command::Next));
        assert_eq!(
            s.keys.command_for("PageDown"),
            None,
            "a configured list replaces the default"
        );
        assert_eq!(s.keys.prev, KeyBindings::default().prev);
        assert!(s.output.enabled);
        assert_eq!(s.output.media_scaling, MediaScaling::Fill);
        let o: Settings = toml::from_str(
            "[output]\nmedia_scaling = \"fit\"\nresolution = { width = 1920, height = 1200 }\n",
        )
        .unwrap();
        assert_eq!(o.output.media_scaling, MediaScaling::Fit);
        assert_eq!(
            o.output.resolution,
            Some(Resolution {
                width: 1920,
                height: 1200
            })
        );
        assert!(toml::to_string_pretty(&o).is_ok());
        let mut f = Settings {
            library_dirs: vec![PathBuf::from("/lib")],
            ..Settings::default()
        };
        assert_eq!(f.new_presentations_folder(), Some(PathBuf::from("/lib")));
        assert_eq!(f.library_folders(), [PathBuf::from("/lib")]);
        f.new_presentations_dir = Some(PathBuf::from("/lib/OpenPresenter"));
        assert_eq!(
            f.library_folders(),
            [PathBuf::from("/lib")],
            "already scanned"
        );
        f.new_presentations_dir = Some(PathBuf::from("/opres"));
        assert_eq!(
            f.library_folders(),
            [PathBuf::from("/lib"), PathBuf::from("/opres")]
        );
        assert_eq!(f.new_presentations_folder(), Some(PathBuf::from("/opres")));
        let missing = Settings::load(Path::new("/definitely/not/here.toml")).unwrap();
        assert_eq!(missing, Settings::default());
    }

    #[test]
    fn listen_keys() {
        let mut k = KeyBindings::default();
        let none = Mods::default();
        let ca = Mods {
            ctrl: true,
            alt: true,
            ..Mods::default()
        };
        assert_eq!(k.listen_for("F6", none), Some(ListenKey::AutoToggle));
        assert_eq!(k.command_for("F6"), None);
        k.listen_toggle = vec!["Ctrl+Alt+L".into()];
        k.listen_auto_on = vec!["F13".into()];
        assert_eq!(k.listen_for("l", ca), Some(ListenKey::Toggle));
        assert_eq!(k.listen_for("l", none), None);
        assert_eq!(k.listen_for("F13", none), Some(ListenKey::AutoOn));
        // Plain F1 doesn't fire with Ctrl+Alt held.
        assert_eq!(k.command_for_press("F1", ca), None);
        assert_eq!(k.command_for_press("F1", none), Some(Command::ClearAll));
        assert_eq!(
            k.conflicts("F1", KeyAction::Listen(ListenKey::Start)),
            [KeyAction::ClearAll]
        );
        assert!(
            k.conflicts("F13", KeyAction::Listen(ListenKey::AutoOn))
                .is_empty()
        );
        let s: Settings =
            toml::from_str("[keys]\nlisten_stop = [\"Ctrl+Alt+F14\"]\nlisten_global = true\n")
                .unwrap();
        assert!(s.keys.listen_global);
        assert_eq!(s.keys.listen_for("F14", ca), Some(ListenKey::Stop));
        assert_eq!(s.keys.listen_auto, ["F6"]);
    }
}
