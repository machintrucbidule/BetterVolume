//! Keyboard shortcuts (FR-140 to FR-142): the panel's and each device's.
//!
//! The application keeps them in the settings, hands the list to the shell
//! ([`App::hotkeys`], registered there with Windows), shows them in the settings window
//! (the panel card of the General page, the keyboard button of each device row) and
//! does what a pressed one asks ([`App::hotkey_pressed`]).

use bv_audio::{AudioEngine, Flow};
use bv_core::devices;
use bv_core::i18n::Msg;
use bv_core::shortcut::Shortcut;
use bv_shell::{shortcut_caps, Hotkey, HotkeyTarget};
use bv_ui_kit::controls::bubble::BubbleContent;
use bv_ui_kit::controls::settings::{ShortcutShown, ShortcutTexts};

use super::flyout::chosen_icon;
use super::App;

/// What a pressed shortcut asks of the caller.
#[derive(Clone, Debug, PartialEq)]
pub enum HotkeyEffect {
    /// Open the flyout, or close it when it is open (FR-140).
    TogglePanel,
    /// A device became the default one: show the new state (the bubble follows from the
    /// change, FR-105).
    Refresh,
    /// The device is not connected: show this bubble (FR-107).
    Bubble(BubbleContent),
    /// Nothing to do.
    Nothing,
}

impl<E: AudioEngine> App<E> {
    /// Every shortcut assigned, for the shell to hold with Windows: the panel's, then
    /// each device's; a microphone's is inactive while microphone management is off
    /// (FR-141).
    pub fn hotkeys(&self) -> Vec<Hotkey> {
        let mut list = Vec::new();
        if let Some(shortcut) = self.settings.general.panel_shortcut {
            list.push(Hotkey { target: HotkeyTarget::Panel, shortcut, active: true });
        }
        for flow in Flow::ALL {
            let active = flow == Flow::Output || self.settings.general.microphone_enabled;
            for entry in self.settings.devices.list(flow) {
                if let Some(shortcut) = entry.shortcut {
                    list.push(Hotkey {
                        target: HotkeyTarget::Device(entry.id.clone()),
                        shortcut,
                        active,
                    });
                }
            }
        }
        list
    }

    /// Records which shortcuts Windows refused (another program holds them), as the
    /// shell reports them after [`App::hotkeys`] was registered. Returns whether that
    /// changed what the settings window shows.
    pub fn set_hotkey_failures(&mut self, failed: Vec<HotkeyTarget>) -> bool {
        if self.hotkey_failures == failed {
            return false;
        }
        self.hotkey_failures = failed;
        true
    }

    /// A shortcut was pressed.
    pub fn hotkey_pressed(&mut self, target: &HotkeyTarget) -> HotkeyEffect {
        match target {
            HotkeyTarget::Panel => {
                if self.settings.general.panel_shortcut.is_some() {
                    HotkeyEffect::TogglePanel
                } else {
                    HotkeyEffect::Nothing
                }
            }
            HotkeyTarget::Device(id) => self.device_hotkey(id),
        }
    }

    /// A device's shortcut: that device becomes the default one, as its tile does;
    /// already the default one, nothing changes; not connected, the bubble says so
    /// (FR-141, FR-107).
    fn device_hotkey(&mut self, id: &str) -> HotkeyEffect {
        let Some(flow) = Flow::ALL.into_iter().find(|f| {
            self.settings.devices.list(*f).iter().any(|k| k.id == id && k.shortcut.is_some())
        }) else {
            return HotkeyEffect::Nothing;
        };
        if flow == Flow::Input && !self.settings.general.microphone_enabled {
            return HotkeyEffect::Nothing;
        }
        let live = self.engine.devices(flow);
        let connected = live.iter().any(|d| d.id == id && d.state.is_available());
        if !connected {
            let known = self.settings.devices.list(flow);
            let Some(entry) = known.iter().find(|k| k.id == id) else {
                return HotkeyEffect::Nothing;
            };
            let name = devices::display_names(known, live)
                .into_iter()
                .find(|(i, _)| i == id)
                .map(|(_, n)| n)
                .or_else(|| entry.custom_name().map(str::to_owned))
                .unwrap_or_else(|| entry.windows_name.clone());
            let icon = chosen_icon(known, id)
                .unwrap_or_else(|| super::settings_window::generic_icon(flow));
            return HotkeyEffect::Bubble(BubbleContent::Device {
                icon,
                name,
                kind: self.language.text(Msg::BubbleNotConnected).to_owned(),
            });
        }
        self.switch_device(flow, id);
        HotkeyEffect::Refresh
    }

    /// Texts of the shortcut dialog, and every shortcut value in use.
    pub(super) fn shortcut_texts(&self) -> ShortcutTexts {
        let text = |msg| self.language.text(msg).to_owned();
        let in_use = self.hotkeys().iter().map(|h| h.shortcut.to_bits()).collect();
        ShortcutTexts {
            win_key: text(Msg::SettingsShortcutWinKey),
            edit: text(Msg::SettingsShortcutEdit),
            none: text(Msg::SettingsShortcutNone),
            prompt: text(Msg::SettingsShortcutPrompt),
            save: text(Msg::SettingsShortcutSave),
            remove: text(Msg::SettingsShortcutRemove),
            cancel: text(Msg::SettingsCancel),
            ours: text(Msg::SettingsShortcutOurs),
            taken: text(Msg::SettingsShortcutTaken),
            in_use,
        }
    }

    /// How a shortcut shows in a card or a row, with the title of its dialog.
    pub(super) fn shortcut_shown(
        &self,
        shortcut: Option<Shortcut>,
        target: &HotkeyTarget,
        dialog_title: String,
    ) -> ShortcutShown {
        let win = self.language.text(Msg::SettingsShortcutWinKey);
        ShortcutShown {
            caps: shortcut.map(|s| shortcut_caps(s, win)).unwrap_or_default(),
            value: shortcut.map(|s| s.to_bits()),
            broken: shortcut.is_some() && self.hotkey_failures.contains(target),
            dialog_title,
        }
    }

    /// Whether the shortcut of `target` is assigned but does not work.
    pub(super) fn shortcut_broken(&self, target: &HotkeyTarget) -> bool {
        self.hotkey_failures.contains(target)
    }

    /// The panel's shortcut changed in the settings window (`None` = removed).
    pub(super) fn set_panel_shortcut(&mut self, value: Option<u32>) {
        let shortcut = value.and_then(Shortcut::from_bits);
        if value.is_some() && shortcut.is_none() {
            return;
        }
        if shortcut.is_some_and(|s| self.shortcut_used_elsewhere(s, &HotkeyTarget::Panel)) {
            return;
        }
        self.general_mut().panel_shortcut = shortcut;
    }

    /// A device's shortcut changed in the settings window (`None` = removed).
    pub(super) fn set_device_shortcut(&mut self, flow: Flow, id: &str, value: Option<u32>) {
        let shortcut = value.and_then(Shortcut::from_bits);
        if value.is_some() && shortcut.is_none() {
            return;
        }
        let target = HotkeyTarget::Device(id.to_owned());
        if shortcut.is_some_and(|s| self.shortcut_used_elsewhere(s, &target)) {
            return;
        }
        let Some(entry) = self.settings.devices.list_mut(flow).iter_mut().find(|k| k.id == id)
        else {
            return;
        };
        if entry.shortcut != shortcut {
            entry.shortcut = shortcut;
            self.dirty = true;
        }
    }

    /// Whether another target already has `shortcut` (one combination does one thing).
    fn shortcut_used_elsewhere(&self, shortcut: Shortcut, target: &HotkeyTarget) -> bool {
        self.hotkeys().iter().any(|h| h.shortcut == shortcut && h.target != *target)
    }
}

#[cfg(test)]
mod tests {
    use bv_audio::fake::FakeEngine;
    use bv_audio::{DeviceInfo, DeviceState, Role};
    use bv_core::devices::KnownDevice;
    use bv_core::i18n::Language;
    use bv_core::settings::Settings;

    use super::*;

    fn device(id: &str, name: &str) -> DeviceInfo {
        DeviceInfo { id: id.into(), windows_name: name.into(), ..Default::default() }
    }

    fn app() -> App<FakeEngine> {
        let mut engine = FakeEngine::new()
            .with_device(Flow::Output, device("spk", "Speakers"))
            .with_device(Flow::Output, device("hs", "Headset"))
            .with_device(Flow::Input, device("mic", "Microphone"));
        engine.sync();
        let mut settings = Settings::default();
        settings.devices.outputs = vec![
            KnownDevice { shortcut: Shortcut::parse("Ctrl+Alt+1"), ..KnownDevice::new("spk") },
            KnownDevice { shortcut: Shortcut::parse("Ctrl+Alt+2"), ..KnownDevice::new("hs") },
            KnownDevice {
                windows_name: "TV".into(),
                shortcut: Shortcut::parse("Ctrl+Alt+3"),
                ..KnownDevice::new("tv")
            },
        ];
        settings.devices.inputs = vec![KnownDevice {
            shortcut: Shortcut::parse("Ctrl+Alt+4"),
            ..KnownDevice::new("mic")
        }];
        App::new(engine, settings, Language::ENGLISH)
    }

    fn target(id: &str) -> HotkeyTarget {
        HotkeyTarget::Device(id.into())
    }

    #[test]
    fn the_shell_gets_every_assigned_shortcut() {
        let mut app = app();
        let list = app.hotkeys();
        assert_eq!(list.len(), 5);
        assert_eq!(list[0].target, HotkeyTarget::Panel);
        assert_eq!(list[0].shortcut, Shortcut::PANEL_DEFAULT);
        assert!(list.iter().all(|h| h.active));
        // Microphone management off: the microphone's shortcut holds its combination but
        // does not act.
        app.settings.general.microphone_enabled = false;
        let mic = app.hotkeys().into_iter().find(|h| h.target == target("mic")).unwrap();
        assert!(!mic.active);
        app.settings.general.panel_shortcut = None;
        assert!(app.hotkeys().iter().all(|h| h.target != HotkeyTarget::Panel));
    }

    #[test]
    fn a_device_shortcut_switches_like_its_tile() {
        let mut app = app();
        assert_eq!(app.hotkey_pressed(&target("hs")), HotkeyEffect::Refresh);
        assert_eq!(app.engine.default_device(Flow::Output, Role::Media), Some("hs"));
        assert_eq!(app.engine.default_device(Flow::Output, Role::Calls), Some("hs"));
        // Already the default: nothing changes.
        app.hotkey_pressed(&target("hs"));
        assert_eq!(app.engine.default_device(Flow::Output, Role::Media), Some("hs"));
        assert_eq!(app.hotkey_pressed(&HotkeyTarget::Panel), HotkeyEffect::TogglePanel);
    }

    #[test]
    fn a_device_not_connected_is_announced_and_left_alone() {
        let mut app = app();
        match app.hotkey_pressed(&target("tv")) {
            HotkeyEffect::Bubble(BubbleContent::Device { name, kind, .. }) => {
                assert_eq!(name, "TV");
                assert_eq!(kind, "Not connected");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(app.engine.default_device(Flow::Output, Role::Media), Some("spk"));
        // A device that is there but disabled is not connected either.
        app.engine.devices[Flow::Output.index()][1].state = DeviceState::Disabled;
        assert!(matches!(app.hotkey_pressed(&target("hs")), HotkeyEffect::Bubble(_)));
    }

    #[test]
    fn microphone_shortcuts_rest_while_microphones_are_off() {
        let mut app = app();
        app.settings.general.microphone_enabled = false;
        assert_eq!(app.hotkey_pressed(&target("mic")), HotkeyEffect::Nothing);
        // A device the settings no longer give a shortcut does nothing.
        app.settings.devices.outputs[1].shortcut = None;
        assert_eq!(app.hotkey_pressed(&target("hs")), HotkeyEffect::Nothing);
    }

    #[test]
    fn shortcuts_change_from_the_settings_window_once_each() {
        let mut app = app();
        let five = Shortcut::parse("Ctrl+Alt+5").unwrap();
        app.set_device_shortcut(Flow::Output, "spk", Some(five.to_bits()));
        assert_eq!(app.settings.devices.outputs[0].shortcut, Some(five));
        assert!(app.take_dirty());
        // A combination another target has is refused.
        app.set_device_shortcut(Flow::Output, "hs", Some(five.to_bits()));
        assert_eq!(app.settings.devices.outputs[1].shortcut, Shortcut::parse("Ctrl+Alt+2"));
        app.set_panel_shortcut(Some(five.to_bits()));
        assert_eq!(app.settings.general.panel_shortcut, Some(Shortcut::PANEL_DEFAULT));
        // Removed, then an invalid value ignored.
        app.set_panel_shortcut(None);
        assert_eq!(app.settings.general.panel_shortcut, None);
        app.set_device_shortcut(Flow::Output, "hs", Some(0x56));
        assert_eq!(app.settings.devices.outputs[1].shortcut, Shortcut::parse("Ctrl+Alt+2"));
    }

    #[test]
    fn a_refused_shortcut_shows_as_not_working() {
        let mut app = app();
        assert!(app.set_hotkey_failures(vec![target("hs")]));
        assert!(!app.set_hotkey_failures(vec![target("hs")]), "unchanged");
        let shown = app.shortcut_shown(Shortcut::parse("Ctrl+Alt+2"), &target("hs"), "x".into());
        assert!(shown.broken);
        assert_eq!(shown.caps.last().map(String::as_str), Some("2"));
        let fine = app.shortcut_shown(Shortcut::parse("Ctrl+Alt+1"), &target("spk"), "x".into());
        assert!(!fine.broken);
        let none = app.shortcut_shown(None, &target("hs"), "x".into());
        assert!(none.caps.is_empty() && !none.broken && none.value.is_none());
    }
}
