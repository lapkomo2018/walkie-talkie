//! Keys: their names, whether the user holds them, and pressing them for the game.
mod hooks;
mod inject;
mod ptt;

pub use hooks::watch;
pub use ptt::Ptt;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

/// A keyboard key or mouse button, by Windows virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Key(u16);

impl Key {
    pub const F8: Self = Self(VK_F8);
    pub const ESC: Self = Self(VK_ESCAPE);
}

/// Keys other than letters, digits, F1-F24 and Num0-Num9.
const NAMED: [(&str, u16); 43] = [
    ("Num+", VK_ADD),
    ("Num-", VK_SUBTRACT),
    ("Num*", VK_MULTIPLY),
    ("Num/", VK_DIVIDE),
    ("Num.", VK_DECIMAL),
    ("Mouse3", VK_MBUTTON),
    ("Mouse4", VK_XBUTTON1),
    ("Mouse5", VK_XBUTTON2),
    ("LAlt", VK_LMENU),
    ("RAlt", VK_RMENU),
    ("LCtrl", VK_LCONTROL),
    ("RCtrl", VK_RCONTROL),
    ("LShift", VK_LSHIFT),
    ("RShift", VK_RSHIFT),
    ("CapsLock", VK_CAPITAL),
    ("Space", VK_SPACE),
    ("Tab", VK_TAB),
    ("Enter", VK_RETURN),
    ("Backspace", VK_BACK),
    ("Esc", VK_ESCAPE),
    ("Insert", VK_INSERT),
    ("Delete", VK_DELETE),
    ("Home", VK_HOME),
    ("End", VK_END),
    ("PageUp", VK_PRIOR),
    ("PageDown", VK_NEXT),
    ("Up", VK_UP),
    ("Down", VK_DOWN),
    ("Left", VK_LEFT),
    ("Right", VK_RIGHT),
    ("`", VK_OEM_3),
    ("-", VK_OEM_MINUS),
    ("=", VK_OEM_PLUS),
    ("[", VK_OEM_4),
    ("]", VK_OEM_6),
    ("\\", VK_OEM_5),
    ("<", VK_OEM_102),
    (";", VK_OEM_1),
    ("'", VK_OEM_7),
    (",", VK_OEM_COMMA),
    (".", VK_OEM_PERIOD),
    ("/", VK_OEM_2),
    ("ScrollLock", VK_SCROLL),
];

/// What the numpad keys turn into while NumLock is off or Shift is down.
const NUMPAD: [(u16, u16); 11] = [
    (VK_NUMPAD0, VK_INSERT),
    (VK_NUMPAD1, VK_END),
    (VK_NUMPAD2, VK_DOWN),
    (VK_NUMPAD3, VK_NEXT),
    (VK_NUMPAD4, VK_LEFT),
    (VK_NUMPAD5, VK_CLEAR),
    (VK_NUMPAD6, VK_RIGHT),
    (VK_NUMPAD7, VK_HOME),
    (VK_NUMPAD8, VK_UP),
    (VK_NUMPAD9, VK_PRIOR),
    (VK_DECIMAL, VK_DELETE),
];

/// The name shown to the user, or `None` for keys that cannot be used.
fn name(vk: u16) -> Option<String> {
    Some(match vk {
        // Letters and digits have their ASCII codes.
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        VK_NUMPAD0..=VK_NUMPAD9 => format!("Num{}", vk - VK_NUMPAD0),
        _ => NAMED.iter().find(|(_, key)| *key == vk)?.0.to_owned(),
    })
}

impl FromStr for Key {
    type Err = anyhow::Error;
    fn from_str(text: &str) -> Result<Self> {
        (0..256)
            .find(|&vk| name(vk).is_some_and(|n| n.eq_ignore_ascii_case(text.trim())))
            .map(Self)
            .with_context(|| format!("Unknown key '{text}'"))
    }
}

impl TryFrom<String> for Key {
    type Error = anyhow::Error;
    fn try_from(name: String) -> Result<Self> {
        name.parse()
    }
}

impl From<Key> for String {
    fn from(key: Key) -> Self {
        key.to_string()
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&name(self.0).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_names() {
        for (name, vk) in [
            ("F8", VK_F8),
            ("V", VK_V),
            ("F9", VK_F9),
            ("LAlt", VK_LMENU),
            ("CapsLock", VK_CAPITAL),
            ("Mouse3", VK_MBUTTON),
            (" mouse5 ", VK_XBUTTON2),
            ("z", VK_Z),
            ("0", VK_0),
            ("F1", VK_F1),
            ("F10", VK_F10),
            ("f24", VK_F24),
            ("Num9", VK_NUMPAD9),
            ("num+", VK_ADD),
            ("\\", VK_OEM_5),
        ] {
            assert_eq!(name.parse::<Key>().unwrap(), Key(vk), "{name}");
        }
    }

    #[test]
    fn every_name_reads_back_as_the_same_key() {
        let keys: Vec<_> = (0..256).filter(|&vk| name(vk).is_some()).collect();
        assert_eq!(keys.len(), 26 + 10 + 24 + 10 + NAMED.len());
        for vk in keys {
            assert_eq!(Key(vk).to_string().parse::<Key>().unwrap(), Key(vk));
        }
    }

    #[test]
    fn rejects_unknown_names() {
        for name in [
            "", "F0", "F25", "F01", "Mouse1", "Mouse2", "Num10", "é", "AA",
        ] {
            let error = name.parse::<Key>().unwrap_err().to_string();
            assert!(error.contains(&format!("'{name}'")), "{error}");
        }
    }
}
