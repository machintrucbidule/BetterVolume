//! Keyboard shortcuts (FR-140 to FR-142): a key combination as the settings store it.
//!
//! A [`Shortcut`] is a set of modifiers (Win, Ctrl, Alt, Shift) and one other key, named
//! by its Windows virtual-key code. It is valid ([`Shortcut::valid`]) when it holds
//! Ctrl, Alt or Win and its key is not itself a modifier. The settings file stores it as
//! a stable English text (`"Win+Alt+V"`, see [`Shortcut::to_text`]); what the user sees
//! is spelled by Windows in its own language, elsewhere.

use std::fmt;

/// Virtual-key codes of the modifier keys: never the key of a shortcut.
const MODIFIER_KEYS: [u16; 12] = [
    0x10, 0x11, 0x12, // Shift, Ctrl, Alt
    0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, // left and right Shift, Ctrl, Alt
    0x5B, 0x5C, // left and right Windows
    0x14, // Caps Lock
];

/// Virtual-key codes that are not keyboard keys (mouse buttons) or not real keys.
const NOT_KEYS: [u16; 6] = [0x00, 0x01, 0x02, 0x04, 0x05, 0x06];

/// The `V` key.
const VK_V: u16 = 0x56;

/// The modifiers of a shortcut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    /// A Windows key.
    pub win: bool,
    /// A Ctrl key.
    pub ctrl: bool,
    /// An Alt key.
    pub alt: bool,
    /// A Shift key.
    pub shift: bool,
}

/// A key combination: modifiers and one other key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    /// The modifiers held.
    pub modifiers: Modifiers,
    /// The Windows virtual-key code of the other key.
    pub key: u16,
}

impl Shortcut {
    /// The panel shortcut of a new installation (FR-140): Win+Alt+V.
    pub const PANEL_DEFAULT: Shortcut = Shortcut {
        modifiers: Modifiers { win: true, ctrl: false, alt: true, shift: false },
        key: VK_V,
    };

    /// Whether `key` is a modifier key (or Caps Lock): it completes no shortcut.
    pub fn is_modifier_key(key: u16) -> bool {
        MODIFIER_KEYS.contains(&key)
    }

    /// Whether this combination can be a shortcut (FR-142): Ctrl, Alt or Win held, and a
    /// key that is a keyboard key and not a modifier.
    pub fn valid(&self) -> bool {
        let m = self.modifiers;
        (m.win || m.ctrl || m.alt)
            && self.key < 0xFF
            && !Self::is_modifier_key(self.key)
            && !NOT_KEYS.contains(&self.key)
    }

    /// The stable text stored in the settings file: the modifiers in Windows order
    /// (Win, Ctrl, Alt, Shift), then the key, joined by `+`. Letters, digits and function
    /// keys by their name (`V`, `1`, `F5`), other keys as `VK` and two hexadecimal digits.
    pub fn to_text(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        let m = self.modifiers;
        for (held, name) in [(m.win, "Win"), (m.ctrl, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift")] {
            if held {
                parts.push(name.to_owned());
            }
        }
        parts.push(key_text(self.key));
        parts.join("+")
    }

    /// The shortcut packed in a number, as the settings window carries it: the key in
    /// bits 0 to 7, then Win, Ctrl, Alt and Shift in bits 8 to 11.
    pub fn to_bits(&self) -> u32 {
        let m = self.modifiers;
        u32::from(self.key & 0xFF)
            | u32::from(m.win) << 8
            | u32::from(m.ctrl) << 9
            | u32::from(m.alt) << 10
            | u32::from(m.shift) << 11
    }

    /// Reads a number written by [`Shortcut::to_bits`]; `None` when it is not a valid
    /// shortcut.
    pub fn from_bits(bits: u32) -> Option<Shortcut> {
        if bits >> 12 != 0 {
            return None;
        }
        let bit = |n: u32| bits & (1 << n) != 0;
        let shortcut = Shortcut {
            modifiers: Modifiers { win: bit(8), ctrl: bit(9), alt: bit(10), shift: bit(11) },
            key: (bits & 0xFF) as u16,
        };
        shortcut.valid().then_some(shortcut)
    }

    /// Reads a text written by [`Shortcut::to_text`] (case and spaces ignored). `None`
    /// when it is not a valid shortcut.
    pub fn parse(text: &str) -> Option<Shortcut> {
        let mut modifiers = Modifiers::default();
        let mut key = None;
        for part in text.split('+') {
            let part = part.trim();
            if key.is_some() {
                return None;
            }
            match part.to_ascii_lowercase().as_str() {
                "win" if !modifiers.win => modifiers.win = true,
                "ctrl" if !modifiers.ctrl => modifiers.ctrl = true,
                "alt" if !modifiers.alt => modifiers.alt = true,
                "shift" if !modifiers.shift => modifiers.shift = true,
                _ => key = Some(parse_key(part)?),
            }
        }
        let shortcut = Shortcut { modifiers, key: key? };
        shortcut.valid().then_some(shortcut)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_text())
    }
}

fn key_text(key: u16) -> String {
    match key {
        0x30..=0x39 | 0x41..=0x5A => char::from(key as u8).to_string(),
        0x70..=0x87 => format!("F{}", key - 0x70 + 1),
        _ => format!("VK{key:02X}"),
    }
}

fn parse_key(text: &str) -> Option<u16> {
    let upper = text.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    if bytes.len() == 1 && (bytes[0].is_ascii_digit() || bytes[0].is_ascii_uppercase()) {
        return Some(u16::from(bytes[0]));
    }
    if let Some(hex) = upper.strip_prefix("VK") {
        if hex.len() == 2 {
            return u16::from_str_radix(hex, 16).ok();
        }
        return None;
    }
    if let Some(number) = upper.strip_prefix('F') {
        let n: u16 = number.parse().ok()?;
        if (1..=24).contains(&n) && !number.starts_with('0') {
            return Some(0x70 + n - 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(win: bool, ctrl: bool, alt: bool, shift: bool, key: u16) -> Shortcut {
        Shortcut { modifiers: Modifiers { win, ctrl, alt, shift }, key }
    }

    #[test]
    fn the_panel_default_is_win_alt_v() {
        assert_eq!(Shortcut::PANEL_DEFAULT.to_text(), "Win+Alt+V");
        assert!(Shortcut::PANEL_DEFAULT.valid());
    }

    #[test]
    fn texts_round_trip() {
        for s in [
            shortcut(true, true, true, true, 0x41),
            shortcut(false, true, false, false, 0x30),
            shortcut(false, false, true, true, 0x70),
            shortcut(false, true, false, false, 0x87),
            shortcut(true, false, false, false, 0xBA),
            shortcut(false, true, true, false, 0x21),
        ] {
            let text = s.to_text();
            assert_eq!(Shortcut::parse(&text), Some(s), "{text}");
        }
        assert_eq!(shortcut(false, true, true, false, 0x31).to_text(), "Ctrl+Alt+1");
        assert_eq!(shortcut(false, true, false, true, 0x74).to_text(), "Ctrl+Shift+F5");
        assert_eq!(shortcut(false, false, true, false, 0xBA).to_text(), "Alt+VKBA");
    }

    #[test]
    fn numbers_round_trip() {
        for text in ["Win+Alt+V", "Ctrl+Shift+F5", "Win+Ctrl+Alt+Shift+VKBA", "Alt+1"] {
            let s = Shortcut::parse(text).expect("valid");
            assert_eq!(Shortcut::from_bits(s.to_bits()), Some(s), "{text}");
        }
        assert_eq!(Shortcut::from_bits(0x56), None, "no modifier");
        assert_eq!(Shortcut::from_bits(0x1000 | 0x256), None, "unknown bit");
        assert_eq!(Shortcut::from_bits(0x211), None, "Ctrl alone");
    }

    #[test]
    fn parsing_ignores_case_spaces_and_order() {
        let expected = shortcut(true, false, true, false, 0x56);
        assert_eq!(Shortcut::parse(" alt + WIN + v "), Some(expected));
        assert_eq!(Shortcut::parse("Ctrl+f12"), Some(shortcut(false, true, false, false, 0x7B)));
        assert_eq!(Shortcut::parse("Ctrl+vkba"), Some(shortcut(false, true, false, false, 0xBA)));
    }

    #[test]
    fn invalid_texts_are_refused() {
        for text in [
            "",
            "V",
            "Shift+V",
            "Ctrl",
            "Ctrl+Alt",
            "Ctrl+Ctrl+V",
            "Ctrl+V+B",
            "Ctrl+V+Alt",
            "Ctrl+F0",
            "Ctrl+F25",
            "Ctrl+F05",
            "Ctrl+VK1",
            "Ctrl+VK123",
            "Ctrl+VKZZ",
            "Ctrl+VK10",
            "Ctrl+VK5B",
            "Ctrl+VK01",
            "Ctrl+VKFF",
            "Ctrl+Space",
            "Ctrl+é",
        ] {
            assert_eq!(Shortcut::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn validity_needs_ctrl_alt_or_win_and_a_plain_key() {
        assert!(shortcut(false, true, false, false, 0x41).valid());
        assert!(shortcut(false, false, true, false, 0x41).valid());
        assert!(shortcut(true, false, false, false, 0x41).valid());
        assert!(!shortcut(false, false, false, true, 0x41).valid(), "Shift alone");
        assert!(!shortcut(false, false, false, false, 0x41).valid(), "no modifier");
        for modifier in MODIFIER_KEYS {
            assert!(!shortcut(false, true, true, false, modifier).valid(), "{modifier:#x}");
        }
        assert!(!shortcut(false, true, false, false, 0x01).valid(), "mouse button");
        assert!(!shortcut(false, true, false, false, 0xFF).valid());
    }
}
