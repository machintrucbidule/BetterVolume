//! The shortcut dialog of the settings window (FR-142): opened by the edit button of a
//! shortcut card or the keyboard button of a device row, anchored to it like the forget
//! confirmation. The host reads the keys pressed while it is open and hands them over
//! ([`SettingsView::shortcut_pressed`]); the dialog shows them, says why a combination
//! is refused, and reports the choice as [`SettingsAction::SetShortcut`].

use super::content::{ShortcutCapture, ShortcutShown};
use super::layout::{self, ShortcutDialogLayout};
use super::{ids, Part, Response, SettingKey, SettingsAction, SettingsKey, SettingsView, Target};
use crate::access::{AccessNode, AccessRole};
use crate::controls::flyout::TextMeasure;
use crate::{Point, Rect};

/// The shortcut being edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShortcutEdit {
    /// The card or the row.
    pub key: SettingKey,
    /// It is a device row (else a card).
    pub row: bool,
    /// The last combination pressed, if any.
    pub capture: Option<ShortcutCapture>,
}

/// What the keys pressed amount to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Nothing pressed yet, or not a complete combination.
    Incomplete,
    /// A combination that can be saved.
    Ready(u32),
    /// Another shortcut of the application uses it.
    Ours,
    /// Windows or another program holds it.
    Taken,
}

impl SettingsView {
    /// The card or row whose shortcut dialog is open: the host then reads every key
    /// pressed as a combination ([`SettingsView::shortcut_pressed`]) and suspends the
    /// application's own shortcuts.
    pub fn shortcut_editing(&self) -> Option<SettingKey> {
        self.shortcut.as_ref().map(|s| s.key)
    }

    /// The keys held in the shortcut dialog changed (the host read them).
    pub fn shortcut_pressed(&mut self, capture: ShortcutCapture) -> Response {
        let Some(edit) = self.shortcut.as_mut() else { return Response::default() };
        edit.capture = Some(capture);
        self.keyboard = true;
        // A combination that can be saved puts the focus on "Save": Enter saves it.
        if matches!(self.shortcut_verdict(), Verdict::Ready(_)) {
            self.focus = Some(Target::ShortcutSave);
            return Response::moved();
        }
        if self.focus == Some(Target::ShortcutSave) {
            self.focus = Some(Target::ShortcutCancel);
            return Response::moved();
        }
        Response::redraw()
    }

    /// The shortcut a card or row shows.
    pub(super) fn shortcut_shown(&self, key: SettingKey, row: bool) -> Option<&ShortcutShown> {
        if row {
            self.content.row(key)?.shortcut.as_ref()
        } else {
            match &self.content.card(key)?.control {
                super::CardControl::Shortcut(shown) => Some(shown),
                _ => None,
            }
        }
    }

    /// Opens the dialog of this card or row.
    pub(super) fn open_shortcut(&mut self, key: SettingKey, row: bool) {
        if self.shortcut_shown(key, row).is_none() {
            return;
        }
        self.shortcut = Some(ShortcutEdit { key, row, capture: None });
        self.focus = Some(Target::ShortcutCancel);
    }

    /// What the dialog's keys amount to.
    pub(super) fn shortcut_verdict(&self) -> Verdict {
        let Some(edit) = &self.shortcut else { return Verdict::Incomplete };
        let Some(capture) = &edit.capture else { return Verdict::Incomplete };
        let Some(value) = capture.value else { return Verdict::Incomplete };
        let own = self.shortcut_shown(edit.key, edit.row).and_then(|s| s.value);
        if own != Some(value) && self.content.shortcuts.in_use.contains(&value) {
            Verdict::Ours
        } else if capture.taken && own != Some(value) {
            Verdict::Taken
        } else {
            Verdict::Ready(value)
        }
    }

    /// The refusal the dialog shows, if any.
    pub(super) fn shortcut_error(&self) -> Option<&str> {
        match self.shortcut_verdict() {
            Verdict::Ours => Some(&self.content.shortcuts.ours),
            Verdict::Taken => Some(&self.content.shortcuts.taken),
            Verdict::Incomplete | Verdict::Ready(_) => None,
        }
    }

    /// Whether "Remove" can be used: the card or row has a shortcut.
    pub(super) fn shortcut_removable(&self) -> bool {
        self.shortcut
            .as_ref()
            .and_then(|e| self.shortcut_shown(e.key, e.row))
            .is_some_and(|s| s.value.is_some())
    }

    /// The caps the dialog shows: the keys pressed, or the current shortcut; and whether
    /// they are drawn with the accent (a current or savable combination).
    pub(super) fn shortcut_dialog_caps(&self) -> (Vec<String>, bool) {
        let Some(edit) = &self.shortcut else { return (Vec::new(), false) };
        match &edit.capture {
            Some(capture) => {
                (capture.caps.clone(), matches!(self.shortcut_verdict(), Verdict::Ready(_)))
            }
            None => (
                self.shortcut_shown(edit.key, edit.row).map(|s| s.caps.clone()).unwrap_or_default(),
                true,
            ),
        }
    }

    /// The button the dialog hangs from, in window coordinates.
    fn shortcut_anchor(&self) -> Option<Rect> {
        let edit = self.shortcut.as_ref()?;
        let rect = if edit.row {
            self.layout.row(edit.key)?.shortcut?
        } else {
            self.card_layout(edit.key)?.edit_button?
        };
        Some(self.layout.on_screen(rect))
    }

    pub(super) fn shortcut_geometry(
        &self,
        measure: &dyn TextMeasure,
    ) -> Option<ShortcutDialogLayout> {
        let edit = self.shortcut.as_ref()?;
        let shown = self.shortcut_shown(edit.key, edit.row)?;
        Some(layout::shortcut_dialog(
            self.shortcut_anchor()?,
            [&shown.dialog_title, &self.content.shortcuts.prompt],
            self.shortcut_error(),
            [
                &self.content.shortcuts.save,
                &self.content.shortcuts.remove,
                &self.content.shortcuts.cancel,
            ],
            self.layout.size,
            measure,
            self.text_scale,
        ))
    }

    /// Hit test while the dialog is open: its buttons only.
    pub(super) fn shortcut_hit(&self, p: Point, measure: &dyn TextMeasure) -> Option<Target> {
        let geometry = self.shortcut_geometry(measure)?;
        [
            (Target::ShortcutSave, geometry.save),
            (Target::ShortcutRemove, geometry.remove),
            (Target::ShortcutCancel, geometry.cancel),
        ]
        .into_iter()
        .find(|(_, rect)| rect.contains(p))
        .map(|(target, _)| target)
    }

    /// Whether a button of the dialog can be used now.
    pub(super) fn shortcut_usable(&self, target: Target) -> bool {
        match target {
            Target::ShortcutSave => matches!(self.shortcut_verdict(), Verdict::Ready(_)),
            Target::ShortcutRemove => self.shortcut_removable(),
            Target::ShortcutCancel => self.shortcut.is_some(),
            _ => false,
        }
    }

    /// Closes the dialog, the focus back on the button that opened it.
    pub(super) fn close_shortcut(&mut self) -> Option<ShortcutEdit> {
        let edit = self.shortcut.take()?;
        self.focus = Some(if edit.row {
            Target::Row(edit.key, Part::Shortcut)
        } else {
            Target::Control(edit.key)
        });
        Some(edit)
    }

    /// Does what a button of the dialog does.
    pub(super) fn shortcut_activate(&mut self, target: Target) -> Option<SettingsAction> {
        if !self.shortcut_usable(target) {
            return None;
        }
        let verdict = self.shortcut_verdict();
        let edit = self.close_shortcut()?;
        match (target, verdict) {
            (Target::ShortcutSave, Verdict::Ready(value)) => {
                let own = self.shortcut_shown(edit.key, edit.row).and_then(|s| s.value);
                (own != Some(value)).then_some(SettingsAction::SetShortcut(edit.key, Some(value)))
            }
            (Target::ShortcutRemove, _) => Some(SettingsAction::SetShortcut(edit.key, None)),
            _ => None,
        }
    }

    /// A key the host did not read as a combination (Tab, Enter, Space, Escape and the
    /// arrows without Ctrl, Alt or Win): the dialog's own keyboard use.
    pub(super) fn shortcut_key(&mut self, key: SettingsKey) -> Response {
        let order = [Target::ShortcutSave, Target::ShortcutRemove, Target::ShortcutCancel];
        match key {
            SettingsKey::Tab { .. } | SettingsKey::Left { .. } | SettingsKey::Right { .. } => {
                let back =
                    matches!(key, SettingsKey::Tab { back: true } | SettingsKey::Left { .. });
                let usable: Vec<Target> =
                    order.into_iter().filter(|t| self.shortcut_usable(*t)).collect();
                let at = self.focus.and_then(|f| usable.iter().position(|t| *t == f));
                let next = match (at, back) {
                    (None, _) => usable.len().saturating_sub(1),
                    (Some(i), false) => (i + 1) % usable.len(),
                    (Some(i), true) => (i + usable.len() - 1) % usable.len(),
                };
                match usable.get(next) {
                    Some(target) => {
                        self.focus = Some(*target);
                        Response::moved()
                    }
                    None => Response::default(),
                }
            }
            SettingsKey::Enter | SettingsKey::Space => {
                let target = self
                    .focus
                    .filter(|f| order.contains(f) && self.shortcut_usable(*f))
                    .unwrap_or(Target::ShortcutCancel);
                Response::act_moved(self.shortcut_activate(target))
            }
            SettingsKey::Escape => {
                Response::act_moved(self.shortcut_activate(Target::ShortcutCancel))
            }
            _ => Response::default(),
        }
    }

    /// A press outside the open dialog closes it, and only that.
    pub(super) fn shortcut_dismiss(&mut self) -> Response {
        self.close_shortcut();
        Response::moved()
    }

    /// The dialog for screen readers: a group named by its title, the prompt, the keys
    /// shown, the refusal, the three buttons.
    pub(super) fn shortcut_node(&self, measure: &dyn TextMeasure) -> Option<AccessNode> {
        let geometry = self.shortcut_geometry(measure)?;
        let edit = self.shortcut.as_ref()?;
        let shown = self.shortcut_shown(edit.key, edit.row)?;
        let texts = &self.content.shortcuts;
        let mut group = AccessNode::new(
            ids::SHORTCUT,
            AccessRole::Group,
            shown.dialog_title.clone(),
            geometry.rect,
        );
        group.help = Some(texts.prompt.clone());
        let (caps, _) = self.shortcut_dialog_caps();
        let keys = if caps.is_empty() { texts.none.clone() } else { caps.join(" + ") };
        group.children.push(AccessNode::new(
            ids::SHORTCUT_KEYS,
            AccessRole::Text,
            keys,
            geometry.keys,
        ));
        if let (Some(error), Some((bar, _, _))) = (self.shortcut_error(), geometry.error) {
            group.children.push(AccessNode::new(
                ids::SHORTCUT_ERROR,
                AccessRole::Text,
                error.to_owned(),
                bar,
            ));
        }
        for (id, target, name, rect) in [
            (ids::SHORTCUT_SAVE, Target::ShortcutSave, &texts.save, geometry.save),
            (ids::SHORTCUT_REMOVE, Target::ShortcutRemove, &texts.remove, geometry.remove),
            (ids::SHORTCUT_CANCEL, Target::ShortcutCancel, &texts.cancel, geometry.cancel),
        ] {
            let mut button = AccessNode::new(id, AccessRole::Button, name.clone(), rect);
            button.focusable = true;
            button.enabled = self.shortcut_usable(target);
            group.children.push(button);
        }
        Some(group)
    }

    /// Screen-reader text of a card's or row's shortcut: its caps, or "none".
    pub(super) fn shortcut_value_text(&self, shown: &ShortcutShown) -> String {
        if shown.caps.is_empty() {
            self.content.shortcuts.none.clone()
        } else {
            shown.caps.join(" + ")
        }
    }
}
