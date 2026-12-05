//! The connected screens, described for people ("Screen 2 · DELL U2415, right of the
//! main screen") rather than as `\\.\DISPLAY2`, and the rules for finding a saved
//! screen again after it is unplugged, renumbered or swapped.

#[cfg(windows)]
mod names;

use std::collections::HashMap;

use winit::event_loop::ActiveEventLoop;
use winit::monitor::MonitorHandle;

/// One connected screen, as the operator sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    /// Position in winit's list (what `MonitorHandle`s are looked up by).
    pub index: usize,
    /// The number people see ("Screen 2"): the number Windows gives the display
    /// (`\\.\DISPLAY2` → 2), else its place in the list.
    pub number: usize,
    /// The OS device name (`\\.\DISPLAY2` on Windows). Saved in settings.
    pub device: Option<String>,
    /// The monitor's model name from the OS ("DELL U2415"), when it reports one.
    pub model: Option<String>,
    /// Physical pixels.
    pub size: (u32, u32),
    /// Top-left corner on the desktop, physical pixels.
    pub pos: (i32, i32),
    pub scale: f64,
    pub refresh_mhz: Option<u32>,
    pub primary: bool,
}

impl Screen {
    /// "Screen 2".
    pub fn title(&self) -> String {
        format!("Screen {}", self.number)
    }

    /// The model name, else the size: what tells two screens apart at a glance.
    pub fn subtitle(&self) -> String {
        self.model
            .clone()
            .unwrap_or_else(|| format!("{} × {}", self.size.0, self.size.1))
    }

    /// "Screen 2 (DELL U2415)".
    pub fn name(&self) -> String {
        match &self.model {
            Some(m) => format!("{} ({m})", self.title()),
            None => self.title(),
        }
    }

    /// Everything known about it, one fact per line (shown on hover).
    pub fn details(&self, all: &[Screen]) -> String {
        let mut s = self.name();
        s.push('\n');
        s.push_str(&format!("{} × {} pixels", self.size.0, self.size.1));
        if let Some(r) = self.refresh_mhz {
            s.push_str(&format!(" at {} Hz", (r + 500) / 1000));
        }
        if (self.scale - 1.0).abs() > 0.01 {
            s.push_str(&format!(", scaled {:.0}%", self.scale * 100.0));
        }
        s.push('\n');
        s.push_str(&self.whereabouts(all));
        if let Some(d) = &self.device {
            s.push_str(&format!("\nWindows name: {d}"));
        }
        s
    }

    /// "The main screen", "Right of the main screen", ….
    pub fn whereabouts(&self, all: &[Screen]) -> String {
        if self.primary {
            return "The main screen (taskbar and desktop icons)".into();
        }
        let Some(main) = all.iter().find(|s| s.primary) else {
            return format!("At {}, {} on the desktop", self.pos.0, self.pos.1);
        };
        let centre = |s: &Screen| {
            (
                f64::from(s.pos.0) + f64::from(s.size.0) / 2.0,
                f64::from(s.pos.1) + f64::from(s.size.1) / 2.0,
            )
        };
        let (mx, my) = centre(main);
        let (x, y) = centre(self);
        let (dx, dy) = (x - mx, y - my);
        if self.pos == main.pos {
            "Mirrors the main screen".into()
        } else if dx.abs() >= dy.abs() {
            if dx > 0.0 {
                "Right of the main screen".into()
            } else {
                "Left of the main screen".into()
            }
        } else if dy > 0.0 {
            "Below the main screen".into()
        } else {
            "Above the main screen".into()
        }
    }

    pub fn same_screen(&self, other: &Screen) -> bool {
        self.device == other.device && self.pos == other.pos && self.size == other.size
    }
}

/// A screen remembered in settings: its device name and model name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedScreen<'a> {
    pub device: Option<&'a str>,
    pub model: Option<&'a str>,
}

/// Find a saved screen among the connected ones:
/// 1. same device name and same model (or no model saved),
/// 2. the only screen of that model (Windows renumbered it, e.g. another port),
/// 3. same device name, when the model can't be read now.
///
/// Never by position in the list: after a change that could be the operator's screen.
pub fn find(screens: &[Screen], saved: SavedScreen) -> Option<usize> {
    let device = |s: &Screen| saved.device.is_some() && s.device.as_deref() == saved.device;
    if let Some(s) = screens
        .iter()
        .find(|s| device(s) && (saved.model.is_none() || s.model.as_deref() == saved.model))
    {
        return Some(s.index);
    }
    if let Some(m) = saved.model {
        let mut same_model = screens.iter().filter(|s| s.model.as_deref() == Some(m));
        if let (Some(s), None) = (same_model.next(), same_model.next()) {
            return Some(s.index);
        }
    }
    screens
        .iter()
        .find(|s| device(s) && s.model.is_none())
        .map(|s| s.index)
}

/// The connected screens and their handles (same order).
pub fn list(el: &ActiveEventLoop) -> (Vec<Screen>, Vec<MonitorHandle>) {
    let handles: Vec<MonitorHandle> = el.available_monitors().collect();
    let primary = el.primary_monitor();
    let models = model_names();
    let screens = handles
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let device = m.name();
            let number = device
                .as_deref()
                .and_then(trailing_number)
                .unwrap_or(index + 1);
            Screen {
                index,
                number,
                model: device.as_ref().and_then(|d| models.get(d).cloned()),
                device,
                size: (m.size().width, m.size().height),
                pos: (m.position().x, m.position().y),
                scale: m.scale_factor(),
                refresh_mhz: m.refresh_rate_millihertz(),
                primary: primary.as_ref() == Some(m),
            }
        })
        .collect();
    (screens, handles)
}

/// Device name, position and size of each screen.
pub type Fingerprint = Vec<(Option<String>, (i32, i32), (u32, u32))>;

/// The cheap part of a screen list (no model names), to notice plugging and unplugging.
pub fn fingerprint(el: &ActiveEventLoop) -> Fingerprint {
    el.available_monitors()
        .map(|m| {
            (
                m.name(),
                (m.position().x, m.position().y),
                (m.size().width, m.size().height),
            )
        })
        .collect()
}

fn trailing_number(s: &str) -> Option<usize> {
    let digits: String = s
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok().filter(|n| *n > 0)
}

#[cfg(windows)]
fn model_names() -> HashMap<String, String> {
    names::model_names()
}

#[cfg(not(windows))]
fn model_names() -> HashMap<String, String> {
    HashMap::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(index: usize, device: &str, model: Option<&str>, x: i32, primary: bool) -> Screen {
        Screen {
            index,
            number: trailing_number(device).unwrap_or(index + 1),
            device: Some(device.into()),
            model: model.map(Into::into),
            size: (1920, 1080),
            pos: (x, 0),
            scale: 1.0,
            refresh_mhz: Some(60_000),
            primary,
        }
    }

    #[test]
    fn numbers_come_from_the_windows_name() {
        assert_eq!(trailing_number(r"\\.\DISPLAY12"), Some(12));
        assert_eq!(trailing_number("HDMI-1"), Some(1));
        assert_eq!(trailing_number("eDP"), None);
    }

    #[test]
    fn finds_a_saved_screen_by_name_then_model() {
        let screens = vec![
            screen(0, r"\\.\DISPLAY1", Some("Laptop"), 0, true),
            screen(1, r"\\.\DISPLAY3", Some("EPSON PJ"), 1920, false),
        ];
        let saved = |d, m| SavedScreen {
            device: Some(d),
            model: m,
        };
        // Same name and model.
        assert_eq!(
            find(&screens, saved(r"\\.\DISPLAY3", Some("EPSON PJ"))),
            Some(1)
        );
        // Renumbered (plugged into another port): found by its model.
        assert_eq!(
            find(&screens, saved(r"\\.\DISPLAY2", Some("EPSON PJ"))),
            Some(1)
        );
        // A different monitor now has the saved name: not mistaken for it.
        assert_eq!(
            find(&screens, saved(r"\\.\DISPLAY1", Some("EPSON PJ"))),
            Some(1)
        );
        assert_eq!(find(&screens, saved(r"\\.\DISPLAY1", Some("Old TV"))), None);
        // Settings from before model names were saved: by name.
        assert_eq!(find(&screens, saved(r"\\.\DISPLAY3", None)), Some(1));
        // Gone: never falls back to whatever is at the same place in the list.
        assert_eq!(find(&screens, saved(r"\\.\DISPLAY2", None)), None);
    }

    #[test]
    fn two_screens_of_one_model_need_the_name() {
        let screens = vec![
            screen(0, r"\\.\DISPLAY1", Some("Laptop"), 0, true),
            screen(1, r"\\.\DISPLAY2", Some("Samsung TV"), 1920, false),
            screen(2, r"\\.\DISPLAY3", Some("Samsung TV"), 3840, false),
        ];
        let saved = |d| SavedScreen {
            device: Some(d),
            model: Some("Samsung TV"),
        };
        assert_eq!(find(&screens, saved(r"\\.\DISPLAY3")), Some(2));
        assert_eq!(find(&screens, saved(r"\\.\DISPLAY4")), None);
    }

    #[test]
    fn describes_where_a_screen_is() {
        let screens = vec![
            screen(0, r"\\.\DISPLAY1", None, 0, true),
            screen(1, r"\\.\DISPLAY2", None, 1920, false),
            screen(2, r"\\.\DISPLAY3", None, -1920, false),
        ];
        assert!(
            screens[0]
                .whereabouts(&screens)
                .starts_with("The main screen")
        );
        assert_eq!(screens[1].whereabouts(&screens), "Right of the main screen");
        assert_eq!(screens[2].whereabouts(&screens), "Left of the main screen");
        assert_eq!(screens[1].subtitle(), "1920 × 1080");
        assert!(
            screens[1]
                .details(&screens)
                .contains(r"Windows name: \\.\DISPLAY2")
        );
    }
}
