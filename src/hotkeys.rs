//! Global shortcuts: keys that act while another program, a game say, is in front.

use std::fmt;
use std::str::FromStr;

use eframe::egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};

use crate::scene::Scene;

/// What a shortcut does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Stream,
    Record,
    /// Cuts the microphones, or gives them back when they are cut.
    Mute,
    CutMics,
    OpenMics,
    NextScene,
    PreviousScene,
    /// Goes to the scene of this name.
    Scene(String),
}

/// The shortcuts that are not about one scene. None until the person sets them: these keys
/// stop working everywhere else.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcuts {
    pub stream: Option<Combo>,
    pub record: Option<Combo>,
    pub mute: Option<Combo>,
    pub cut_mics: Option<Combo>,
    pub open_mics: Option<Combo>,
    pub next_scene: Option<Combo>,
    pub previous_scene: Option<Combo>,
}

impl Shortcuts {
    /// Everything to listen to, with the scenes' own.
    pub fn all(&self, scenes: &[Scene]) -> Vec<(Combo, Action)> {
        let own = [
            (self.stream, Action::Stream),
            (self.record, Action::Record),
            (self.mute, Action::Mute),
            (self.cut_mics, Action::CutMics),
            (self.open_mics, Action::OpenMics),
            (self.next_scene, Action::NextScene),
            (self.previous_scene, Action::PreviousScene),
        ];
        let scenes = scenes
            .iter()
            .map(|s| (s.hotkey, Action::Scene(s.name.clone())));
        own.into_iter()
            .chain(scenes)
            .filter_map(|(combo, action)| Some((combo?, action)))
            .collect()
    }
}

/// Keys pressed together, kept as "Ctrl+Shift+F9".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Combo {
    /// None for keys that would be missed elsewhere: a letter alone is needed to write.
    pub fn new(modifiers: Modifiers, key: Key) -> Option<Self> {
        let combo = Self {
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            key,
        };
        let alone = !(combo.ctrl || combo.alt);
        let code = combo.code()?;
        // F12 is kept by Windows for debuggers, alone or not.
        let function = (0x70..=0x87).contains(&code);
        (code != 0x7B && (function || !alone)).then_some(combo)
    }

    /// The number Windows gives this key.
    pub fn code(self) -> Option<u32> {
        let name = self.key.name();
        if let [c @ (b'A'..=b'Z' | b'0'..=b'9')] = name.as_bytes() {
            return Some(u32::from(*c));
        }
        if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
            return (1..=24).contains(&n).then(|| 0x6F + n);
        }
        Some(match self.key {
            Key::Space => 0x20,
            Key::PageUp => 0x21,
            Key::PageDown => 0x22,
            Key::End => 0x23,
            Key::Home => 0x24,
            Key::ArrowLeft => 0x25,
            Key::ArrowUp => 0x26,
            Key::ArrowRight => 0x27,
            Key::ArrowDown => 0x28,
            Key::Insert => 0x2D,
            Key::Delete => 0x2E,
            _ => return None,
        })
    }
}

impl fmt::Display for Combo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if held {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(self.key.name())
    }
}

impl FromStr for Combo {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut modifiers = Modifiers::NONE;
        let mut key = None;
        for part in text.split('+') {
            match part.trim() {
                "Ctrl" => modifiers.ctrl = true,
                "Alt" => modifiers.alt = true,
                "Shift" => modifiers.shift = true,
                name => key = Key::from_name(name),
            }
        }
        key.and_then(|key| Self::new(modifiers, key))
            .ok_or_else(|| format!("unknown shortcut: {text}"))
    }
}

impl TryFrom<String> for Combo {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Combo> for String {
    fn from(combo: Combo) -> Self {
        combo.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphones_have_a_key_to_cut_and_one_to_open() {
        let keys = Shortcuts {
            cut_mics: "F1".parse().ok(),
            open_mics: "F2".parse().ok(),
            ..Default::default()
        };
        let all: Vec<_> = keys.all(&[]).into_iter().map(|(_, a)| a).collect();
        assert_eq!(all, [Action::CutMics, Action::OpenMics]);
    }

    #[test]
    fn shortcuts_are_kept_as_text() {
        for text in ["Ctrl+Shift+F9", "F8", "Ctrl+Alt+A", "Alt+3", "Ctrl+Up"] {
            let combo: Combo = text.parse().unwrap();
            assert_eq!(combo.to_string(), text);
        }
        for bad in ["", "A", "Shift+A", "Ctrl", "F12", "Ctrl+Nothing"] {
            assert!(bad.parse::<Combo>().is_err(), "{bad}");
        }
    }

    #[test]
    fn keys_have_the_numbers_of_windows() {
        let code = |text: &str| text.parse::<Combo>().unwrap().code();
        assert_eq!(code("Ctrl+A"), Some(0x41));
        assert_eq!(code("Ctrl+7"), Some(0x37));
        assert_eq!(code("F1"), Some(0x70));
        assert_eq!(code("F24"), Some(0x87));
        assert_eq!(code("Ctrl+Left"), Some(0x25));
    }
}
