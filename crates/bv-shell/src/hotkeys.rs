//! Keyboard shortcuts held with Windows (FR-140 to FR-142).
//!
//! The application tells the shell every shortcut it assigned ([`Shell::set_hotkeys`]);
//! the shell registers the active ones with Windows on the message window
//! (`RegisterHotKey`), which then posts `WM_HOTKEY` only when one is pressed: no keyboard
//! hook, nothing runs in between (NFR-01). A combination Windows refuses (held by Windows
//! or another program) stays assigned and is reported by [`Shell::failed_hotkeys`]; it is
//! tried again at each [`Shell::set_hotkeys`]. While a shortcut is being edited in the
//! settings window every registration is suspended, so that pressing a combination of
//! ours reaches the window instead of acting.

use bv_core::shortcut::{Modifiers, Shortcut};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, MapVirtualKeyW, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
    MAPVK_VK_TO_CHAR, MAPVK_VK_TO_VSC_EX, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};

use crate::host::{Event, Shell};

/// What a shortcut does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HotkeyTarget {
    /// Opens or closes the flyout (FR-140).
    Panel,
    /// Makes this device (its Windows identifier) the default one (FR-141).
    Device(String),
}

/// One shortcut the application assigned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkey {
    /// What it does.
    pub target: HotkeyTarget,
    /// The combination.
    pub shortcut: Shortcut,
    /// Whether it acts now (a microphone's shortcut does not while microphone management
    /// is off, FR-141); an inactive one still holds its combination against others.
    pub active: bool,
}

/// First identifier of our registrations (applications use 0 to 0xBFFF).
const FIRST_ID: i32 = 1;
/// Identifier of the trial registration of [`Shell::shortcut_taken`].
const TRIAL_ID: i32 = 0xBFFF;

/// The shortcuts and their registrations.
#[derive(Debug, Default)]
pub(crate) struct HotkeyState {
    assigned: Vec<Hotkey>,
    /// Registered now: identifier, target and combination.
    registered: Vec<(i32, HotkeyTarget, Shortcut)>,
    /// Active shortcuts Windows refused at the last attempt.
    failed: Vec<HotkeyTarget>,
    suspended: bool,
    next_id: i32,
}

fn modifiers(shortcut: Shortcut) -> HOT_KEY_MODIFIERS {
    let m = shortcut.modifiers;
    let mut flags = MOD_NOREPEAT;
    for (held, flag) in
        [(m.win, MOD_WIN), (m.ctrl, MOD_CONTROL), (m.alt, MOD_ALT), (m.shift, MOD_SHIFT)]
    {
        if held {
            flags |= flag;
        }
    }
    flags
}

impl Shell {
    /// Sets the shortcuts the application assigned: the active ones are registered with
    /// Windows (unchanged ones are kept as they are), the others released. Combinations
    /// Windows refused before are tried again.
    pub fn set_hotkeys(&self, assigned: Vec<Hotkey>) {
        let mut state = self.hotkeys.borrow_mut();
        state.assigned = assigned;
        if !state.suspended {
            self.register_hotkeys(&mut state);
        }
    }

    /// The active shortcuts Windows refused at the last [`Shell::set_hotkeys`].
    pub fn failed_hotkeys(&self) -> Vec<HotkeyTarget> {
        self.hotkeys.borrow().failed.clone()
    }

    /// Whether Windows or another program holds `shortcut` (FR-142): tried with a
    /// registration released at once. Call it while our own registrations are suspended
    /// (the settings window edits a shortcut): ours are compared by the settings view.
    pub(crate) fn shortcut_taken(&self, shortcut: Shortcut) -> bool {
        // SAFETY: `window` is our own window, on its thread; the trial registration is
        // released right away.
        let free = unsafe {
            RegisterHotKey(
                Some(self.window),
                TRIAL_ID,
                modifiers(shortcut),
                u32::from(shortcut.key),
            )
        }
        .is_ok();
        if free {
            // SAFETY: as above.
            let _ = unsafe { UnregisterHotKey(Some(self.window), TRIAL_ID) };
        }
        !free
    }

    /// Suspends (or resumes) every registration while a shortcut is being edited.
    pub(crate) fn suspend_hotkeys(&self, suspend: bool) {
        let mut state = self.hotkeys.borrow_mut();
        if state.suspended == suspend {
            return;
        }
        state.suspended = suspend;
        if suspend {
            self.release_hotkeys(&mut state);
            crate::log::info("shortcuts suspended while one is edited");
        } else {
            self.register_hotkeys(&mut state);
        }
    }

    /// Releases every registration (the application quits).
    pub(crate) fn release_all_hotkeys(&self) {
        let mut state = self.hotkeys.borrow_mut();
        self.release_hotkeys(&mut state);
    }

    /// `WM_HOTKEY` with this identifier: the event to dispatch.
    pub(crate) fn hotkey_event(&self, id: i32) -> Option<Event> {
        let state = self.hotkeys.borrow();
        let (_, target, _) = state.registered.iter().find(|(i, _, _)| *i == id)?;
        Some(Event::Hotkey(target.clone()))
    }

    fn release_hotkeys(&self, state: &mut HotkeyState) {
        for (id, _, _) in state.registered.drain(..) {
            // SAFETY: our own window, on its thread; `id` was registered by it.
            let _ = unsafe { UnregisterHotKey(Some(self.window), id) };
        }
    }

    fn register_hotkeys(&self, state: &mut HotkeyState) {
        // Release what is no longer wanted as is.
        let wanted: Vec<(HotkeyTarget, Shortcut)> = state
            .assigned
            .iter()
            .filter(|h| h.active && h.shortcut.valid())
            .map(|h| (h.target.clone(), h.shortcut))
            .collect();
        let window = self.window;
        state.registered.retain(|(id, target, shortcut)| {
            let keep = wanted.iter().any(|(t, s)| t == target && s == shortcut);
            if !keep {
                // SAFETY: our own window, on its thread; `id` was registered by it.
                let _ = unsafe { UnregisterHotKey(Some(window), *id) };
            }
            keep
        });
        state.failed.clear();
        for (target, shortcut) in wanted {
            if state.registered.iter().any(|(_, t, _)| *t == target) {
                continue;
            }
            if state.next_id < FIRST_ID || state.next_id >= TRIAL_ID {
                state.next_id = FIRST_ID;
            }
            let id = state.next_id;
            state.next_id += 1;
            // SAFETY: our own window, on its thread; Windows copies the arguments.
            let done = unsafe {
                RegisterHotKey(Some(window), id, modifiers(shortcut), u32::from(shortcut.key))
            };
            match done {
                Ok(()) => state.registered.push((id, target, shortcut)),
                Err(_) => {
                    crate::log::info("a shortcut is held by Windows or another program");
                    state.failed.push(target);
                }
            }
        }
    }
}

/// What a key cap of `shortcut` shows, in order (Win, Ctrl, Alt, Shift, the key): the
/// names of the user's keyboard layout, as Windows spells them, except `win` (translated
/// by the application) and letters, digits and function keys (their own name).
pub fn shortcut_caps(shortcut: Shortcut, win: &str) -> Vec<String> {
    held_caps(shortcut.modifiers, Some(shortcut.key), win)
}

/// The caps of keys being held: modifiers, then a key that is not one, if any.
pub(crate) fn held_caps(m: Modifiers, key: Option<u16>, win: &str) -> Vec<String> {
    let mut caps = Vec::with_capacity(5);
    if m.win {
        caps.push(win.to_owned());
    }
    for (held, vk, fallback) in
        [(m.ctrl, 0x11_u16, "Ctrl"), (m.alt, 0x12, "Alt"), (m.shift, 0x10, "Shift")]
    {
        if held {
            caps.push(key_name(vk).unwrap_or_else(|| fallback.to_owned()));
        }
    }
    caps.extend(key.map(key_cap));
    caps
}

/// The cap of a key that is not a modifier.
pub(crate) fn key_cap(key: u16) -> String {
    match key {
        0x30..=0x39 | 0x41..=0x5A => char::from(key as u8).to_string(),
        0x70..=0x87 => format!("F{}", key - 0x70 + 1),
        _ => {
            // A character key of the layout (punctuation): its character.
            // SAFETY: plain query.
            let ch = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_CHAR) } & 0x7FFF_FFFF;
            match char::from_u32(ch).filter(|c| !c.is_control() && *c != ' ') {
                Some(c) => c.to_uppercase().collect(),
                None => key_name(key).unwrap_or_else(|| format!("{key:#04X}")),
            }
        }
    }
}

/// The name Windows gives a key in the current keyboard layout.
fn key_name(key: u16) -> Option<String> {
    // SAFETY: plain query.
    let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC_EX) };
    if scan == 0 {
        return None;
    }
    // Bits 16 to 23: scan code; bit 24: extended key (0xE0 prefix).
    let extended = (scan & 0xFF00) == 0xE000;
    let lparam = ((scan & 0xFF) << 16) | if extended { 1 << 24 } else { 0 };
    let mut buffer = [0u16; 64];
    // SAFETY: the buffer is writable and its length is passed.
    let length = unsafe { GetKeyNameTextW(lparam as i32, &mut buffer) };
    let length = usize::try_from(length).ok().filter(|l| *l > 0)?;
    let name = String::from_utf16_lossy(&buffer[..length.min(buffer.len())]);
    // Windows spells some names in capitals ("CTRL", "PG.SUIV"): as on key caps.
    let mut chars = name.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_spell_letters_digits_and_function_keys() {
        let s = Shortcut::parse("Win+Alt+V").expect("valid");
        let caps = shortcut_caps(s, "Win");
        assert_eq!(caps.first().map(String::as_str), Some("Win"));
        assert_eq!(caps.last().map(String::as_str), Some("V"));
        assert_eq!(caps.len(), 3);
        assert_eq!(key_cap(0x31), "1");
        assert_eq!(key_cap(0x74), "F5");
        assert_eq!(key_cap(0x87), "F24");
        // Ctrl is named by the layout: never empty.
        let caps = shortcut_caps(Shortcut::parse("Ctrl+Shift+F5").expect("valid"), "Win");
        assert_eq!(caps.len(), 3);
        assert!(caps.iter().all(|c| !c.is_empty()), "{caps:?}");
    }

    #[test]
    fn modifier_flags_follow_the_shortcut() {
        let s = Shortcut::parse("Win+Ctrl+Alt+Shift+A").expect("valid");
        let flags = modifiers(s);
        for flag in [MOD_WIN, MOD_CONTROL, MOD_ALT, MOD_SHIFT, MOD_NOREPEAT] {
            assert_eq!(flags & flag, flag);
        }
        assert_eq!(
            modifiers(Shortcut::parse("Ctrl+A").expect("valid")),
            MOD_CONTROL | MOD_NOREPEAT
        );
    }
}
