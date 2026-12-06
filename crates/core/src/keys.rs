//! Key chords for bindings: an optional set of modifiers and a key, written
//! `Ctrl+Alt+F13`, `Shift+PageDown` or just `F6` / `.`.
//!
//! Key names are winit's logical key names (`PageDown`, `ArrowRight`, `F1`, `Space`)
//! or the character itself. Modifiers are `Ctrl`, `Alt`, `Shift` and `Super` (also
//! accepted: `Control`, `Option`, `Win`, `Cmd`, `Meta`). Matching ignores case.

/// Modifier keys held with a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

impl Mods {
    fn any_but_shift(self) -> bool {
        self.ctrl || self.alt || self.logo
    }
}

/// A parsed chord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub mods: Mods,
    pub key: String,
}

/// A character key: Shift is part of the character it types (`!`, `A`), so it isn't
/// compared separately.
fn is_char(key: &str) -> bool {
    key.chars().count() == 1
}

impl Chord {
    pub fn parse(s: &str) -> Option<Chord> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        // The key itself may be `+` (`Ctrl++`, or a bare `+`).
        let (head, key) = if s == "+" {
            ("", "+")
        } else if let Some(h) = s.strip_suffix("++") {
            (h, "+")
        } else {
            match s.rsplit_once('+') {
                Some((h, k)) => (h, k.trim()),
                None => ("", s),
            }
        };
        if key.is_empty() {
            return None;
        }
        let mut mods = Mods::default();
        for m in head.split('+').map(str::trim).filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods.ctrl = true,
                "alt" | "option" => mods.alt = true,
                "shift" => mods.shift = true,
                "super" | "win" | "windows" | "cmd" | "command" | "meta" | "logo" => {
                    mods.logo = true
                }
                _ => return None,
            }
        }
        Some(Chord {
            mods,
            key: key.to_owned(),
        })
    }

    /// The chord for a key press, written the way it's saved.
    pub fn from_press(key: &str, mut mods: Mods) -> Chord {
        if is_char(key) && !mods.any_but_shift() {
            mods.shift = false;
        }
        Chord {
            mods,
            key: key.to_owned(),
        }
    }

    /// Does this binding fire for a press of `key` with `mods` held?
    /// A binding without modifiers fires when Ctrl, Alt and Super are up (Shift is
    /// ignored, as before modifiers could be written). One with modifiers needs exactly
    /// those (Shift is compared only for named keys).
    pub fn matches(&self, key: &str, mods: Mods) -> bool {
        if !self.key.eq_ignore_ascii_case(key) {
            return false;
        }
        let m = self.mods;
        if !m.any_but_shift() && !m.shift {
            return !mods.any_but_shift();
        }
        m.ctrl == mods.ctrl
            && m.alt == mods.alt
            && m.logo == mods.logo
            && (is_char(&self.key) || m.shift == mods.shift)
    }

    /// Has Ctrl, Alt or Super, or is F13–F24: safe to take over system-wide without
    /// stealing a key people type with.
    pub fn safe_globally(&self) -> bool {
        if self.mods.any_but_shift() {
            return true;
        }
        let k = self.key.to_ascii_uppercase();
        k.strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (13..=24).contains(&n))
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let m = self.mods;
        for (on, name) in [
            (m.ctrl, "Ctrl"),
            (m.alt, "Alt"),
            (m.shift, "Shift"),
            (m.logo, "Super"),
        ] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

/// Does a binding (as written in settings) fire for this press?
pub fn binding_matches(binding: &str, key: &str, mods: Mods) -> bool {
    Chord::parse(binding).is_some_and(|c| c.matches(key, mods))
}

/// Audio follow actions a key can trigger (handled by the app, not the core).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListenKey {
    /// Start listening if stopped, stop if listening.
    Toggle,
    Start,
    Stop,
    /// Auto-advance on/off (while listening).
    AutoToggle,
    /// Auto-advance on, starting to listen first if needed.
    AutoOn,
    AutoOff,
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        logo: false,
    };
    const CTRL_ALT: Mods = Mods {
        ctrl: true,
        alt: true,
        shift: false,
        logo: false,
    };

    #[test]
    fn parse_and_print() {
        let c = Chord::parse("ctrl + alt + f13").unwrap();
        assert_eq!(c.mods, CTRL_ALT);
        assert_eq!(c.key, "f13");
        assert_eq!(Chord::parse("Ctrl++").unwrap().key, "+");
        assert_eq!(Chord::parse("+").unwrap().key, "+");
        assert_eq!(Chord::parse("Hyper+A"), None);
        assert_eq!(Chord::parse(""), None);
        assert_eq!(Chord::parse("Ctrl+"), None);
        let shown = Chord::parse("Win+Shift+Ctrl+F9").unwrap().to_string();
        assert_eq!(shown, "Ctrl+Shift+Super+F9");
        assert_eq!(Chord::parse(&shown).unwrap().to_string(), shown);
    }

    #[test]
    fn matching() {
        let shift = Mods {
            shift: true,
            ..NONE
        };
        let ctrl = Mods { ctrl: true, ..NONE };
        // Plain bindings: as before, Shift doesn't matter, Ctrl/Alt do.
        assert!(binding_matches("PageDown", "pagedown", NONE));
        assert!(binding_matches("PageDown", "PageDown", shift));
        assert!(!binding_matches("PageDown", "PageDown", ctrl));
        // With modifiers: exactly those.
        assert!(binding_matches("Ctrl+Alt+F13", "F13", CTRL_ALT));
        assert!(!binding_matches("Ctrl+Alt+F13", "F13", ctrl));
        assert!(!binding_matches("Ctrl+F13", "F13", CTRL_ALT));
        assert!(!binding_matches("Ctrl+Shift+F9", "F9", ctrl));
        assert!(binding_matches(
            "Ctrl+Shift+F9",
            "F9",
            Mods {
                shift: true,
                ..ctrl
            }
        ));
        // A character's Shift is in the character.
        assert!(binding_matches(
            "Ctrl+A",
            "A",
            Mods {
                shift: true,
                ..ctrl
            }
        ));
        assert_eq!(Chord::from_press("!", shift).to_string(), "!");
        assert_eq!(Chord::from_press("F6", shift).to_string(), "Shift+F6");
    }

    #[test]
    fn global_safety() {
        assert!(Chord::parse("F13").unwrap().safe_globally());
        assert!(Chord::parse("f24").unwrap().safe_globally());
        assert!(!Chord::parse("F12").unwrap().safe_globally());
        assert!(!Chord::parse("Shift+F6").unwrap().safe_globally());
        assert!(Chord::parse("Ctrl+Alt+L").unwrap().safe_globally());
        assert!(!Chord::parse("Space").unwrap().safe_globally());
    }
}
