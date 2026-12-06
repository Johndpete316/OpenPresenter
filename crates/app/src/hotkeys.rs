//! System-wide audio follow keys, so a Stream Deck (or any macro pad) can start and
//! stop listening and auto-advance while another program is in front.
//!
//! Off unless `[keys] listen_global` is on. Only chords that can't collide with typing
//! are taken (Ctrl/Alt/Super combinations, or F13–F24). The OS delivers presses to a
//! hidden window on the UI thread; the handler only forwards an id to the event loop,
//! so nothing here can hold it up. A chord another program already holds is reported
//! and skipped.

use std::collections::HashMap;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use opcore::keys::{Chord, ListenKey};
use opcore::{KeyAction, KeyBindings};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

pub struct GlobalKeys {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<HotKey>,
    actions: HashMap<u32, (ListenKey, String)>,
    /// For Settings → Keys: one line per audio follow key.
    pub status: Vec<String>,
}

const LISTEN: [ListenKey; 6] = [
    ListenKey::Toggle,
    ListenKey::Start,
    ListenKey::Stop,
    ListenKey::AutoToggle,
    ListenKey::AutoOn,
    ListenKey::AutoOff,
];

impl GlobalKeys {
    pub fn new() -> GlobalKeys {
        GlobalKeys {
            manager: None,
            registered: Vec::new(),
            actions: HashMap::new(),
            status: Vec::new(),
        }
    }

    /// Take the chords `keys` asks for (releasing any taken before). Call from the
    /// event loop's thread.
    pub fn sync(&mut self, keys: &KeyBindings, proxy: &EventLoopProxy<UserEvent>) {
        if let Some(m) = &self.manager {
            let _ = m.unregister_all(&self.registered);
        }
        self.registered.clear();
        self.actions.clear();
        self.status.clear();
        if !keys.listen_global {
            return;
        }
        if self.manager.is_none() {
            match GlobalHotKeyManager::new() {
                Ok(m) => {
                    let proxy = proxy.clone();
                    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
                        if e.state() == HotKeyState::Pressed {
                            let _ = proxy.send_event(UserEvent::GlobalKey(e.id()));
                        }
                    }));
                    self.manager = Some(m);
                }
                Err(e) => {
                    tracing::warn!("global keys unavailable: {e}");
                    self.status
                        .push(format!("System-wide keys aren't available here ({e})."));
                    return;
                }
            }
        }
        let Some(m) = &self.manager else { return };
        for l in LISTEN {
            for b in keys.list(KeyAction::Listen(l)) {
                let line = match Chord::parse(b) {
                    None => format!("{b}: not a key name."),
                    Some(c) if !c.safe_globally() => format!(
                        "{b}: only while OpenPresenter is in front (system-wide keys need Ctrl, Alt or Win, or F13–F24)."
                    ),
                    Some(c) => match to_hotkey(&c) {
                        None => format!("{b}: this key can't be taken system-wide."),
                        Some(h) => match m.register(h) {
                            Ok(()) => {
                                self.registered.push(h);
                                self.actions.insert(h.id(), (l, c.to_string()));
                                format!("{b}: works system-wide.")
                            }
                            Err(e) => {
                                tracing::warn!(key = %b, "global key not registered: {e}");
                                format!(
                                    "{b}: another program already uses it; only while OpenPresenter is in front."
                                )
                            }
                        },
                    },
                };
                self.status.push(line);
            }
        }
        tracing::info!(keys = self.registered.len(), "global keys registered");
    }

    /// The action and the chord (as saved) for a pressed id.
    pub fn action(&self, id: u32) -> Option<(ListenKey, &str)> {
        self.actions.get(&id).map(|(l, c)| (*l, c.as_str()))
    }
}

/// Our chord (winit key names) as a global-hotkey key (physical key codes).
fn to_hotkey(c: &Chord) -> Option<HotKey> {
    let mut mods = Modifiers::empty();
    let m = c.mods;
    for (on, flag) in [
        (m.ctrl, Modifiers::CONTROL),
        (m.alt, Modifiers::ALT),
        (m.shift, Modifiers::SHIFT),
        (m.logo, Modifiers::META),
    ] {
        if on {
            mods |= flag;
        }
    }
    Some(HotKey::new(Some(mods), code(&c.key)?))
}

fn code(key: &str) -> Option<Code> {
    use Code::*;
    let k = key.to_ascii_uppercase();
    if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        let f = [
            F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19,
            F20, F21, F22, F23, F24,
        ];
        return f.get(usize::from(n).checked_sub(1)?).copied();
    }
    let mut chars = k.chars();
    if let (Some(ch), None) = (chars.next(), chars.clone().next()) {
        let letters = [
            KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN,
            KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
        ];
        let digits = [
            Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
        ];
        return match ch {
            'A'..='Z' => letters.get((ch as u8 - b'A') as usize).copied(),
            '0'..='9' => digits.get((ch as u8 - b'0') as usize).copied(),
            '.' => Some(Period),
            ',' => Some(Comma),
            '-' => Some(Minus),
            '=' => Some(Equal),
            ';' => Some(Semicolon),
            '/' => Some(Slash),
            '\'' => Some(Quote),
            '[' => Some(BracketLeft),
            ']' => Some(BracketRight),
            '`' => Some(Backquote),
            '\\' => Some(Backslash),
            _ => None,
        };
    }
    Some(match k.as_str() {
        "SPACE" => Space,
        "ENTER" => Enter,
        "TAB" => Tab,
        "PAGEUP" => PageUp,
        "PAGEDOWN" => PageDown,
        "HOME" => Home,
        "END" => End,
        "INSERT" => Insert,
        "DELETE" => Delete,
        "ARROWUP" => ArrowUp,
        "ARROWDOWN" => ArrowDown,
        "ARROWLEFT" => ArrowLeft,
        "ARROWRIGHT" => ArrowRight,
        "PAUSE" => Pause,
        "SCROLLLOCK" => ScrollLock,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_become_hotkeys() {
        let h = |s: &str| to_hotkey(&Chord::parse(s).unwrap());
        assert_eq!(
            h("Ctrl+Alt+F13"),
            Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::ALT),
                Code::F13
            ))
        );
        assert_eq!(h("F24"), Some(HotKey::new(None, Code::F24)));
        assert_eq!(
            h("Ctrl+Shift+l"),
            Some(HotKey::new(
                Some(Modifiers::CONTROL | Modifiers::SHIFT),
                Code::KeyL
            ))
        );
        assert_eq!(h("Ctrl+7").map(|k| k.key), Some(Code::Digit7));
        assert_eq!(h("Alt+PageDown").map(|k| k.key), Some(Code::PageDown));
        assert_eq!(h("F25"), None);
        assert_eq!(h("F0"), None);
        assert_eq!(h("Ctrl+Clear"), None);
    }
}
