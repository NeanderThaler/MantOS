use core::fmt::{self, Write as _};

use mantos_desktop_common::{Button, ComboBox, RadioButton, COMBO_MAX_VISIBLE_ROWS};
use mantos_gui::{KeyEvent, Rect, TextBuffer};
use mantos_settings::{self as settings, Applies, Files, Kind, Setting};

pub const EDIT_NAME: &str = "keyboard.layout";
const VALUE_CAPACITY: usize = 64;
const MESSAGE_CAPACITY: usize = 192;
const INLINE_CHOICES: usize = 2;
const CONTROL_Y: i32 = 56;
const CONTROL_HEIGHT: i32 = 28;
const COMBO_ROW_HEIGHT: i32 = 24;
const GAP: i32 = 8;

struct Buffer<const N: usize> {
    text: TextBuffer<N>,
    failed: bool,
}

impl<const N: usize> Buffer<N> {
    const fn new() -> Self {
        Self {
            text: TextBuffer::with_capacity(),
            failed: false,
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.failed = false;
    }

    fn set(&mut self, text: &str) -> bool {
        self.clear();
        let inserted = self.text.insert(text);
        self.failed = !inserted;
        inserted
    }

    fn as_str(&self) -> &str {
        self.text.as_str()
    }
}

impl<const N: usize> fmt::Write for Buffer<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.text.insert(text) {
            Ok(())
        } else {
            self.failed = true;
            Err(fmt::Error)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageKind {
    None,
    Error,
    Success,
}

/// The one setting which this slice allows the Control Panel to change.
pub struct Editor {
    setting: Option<&'static Setting>,
    pub combo: ComboBox<'static>,
    pub save: Button<'static>,
    pub choices: [RadioButton<'static>; INLINE_CHOICES],
    choice_group: Option<usize>,
    selected: usize,
    inline: bool,
    visible: bool,
    value: Buffer<VALUE_CAPACITY>,
    message: Buffer<MESSAGE_CAPACITY>,
    message_kind: MessageKind,
    loaded: bool,
}

impl Editor {
    pub const fn empty() -> Self {
        Self {
            setting: None,
            combo: ComboBox::new(Rect::EMPTY, &[]),
            save: Button::new(Rect::EMPTY, "Save"),
            choices: [
                RadioButton::new(Rect::EMPTY, "", 0),
                RadioButton::new(Rect::EMPTY, "", 1),
            ],
            choice_group: None,
            selected: 0,
            inline: false,
            visible: false,
            value: Buffer::new(),
            message: Buffer::new(),
            message_kind: MessageKind::None,
            loaded: false,
        }
    }

    /// Selects the editable setting, or leaves the details read-only.
    /// Returns true when a new value must be read from storage.
    pub fn select(&mut self, setting: Option<&'static Setting>) -> bool {
        let setting = match setting {
            Some(setting) if setting.name == EDIT_NAME => Some(setting),
            _ => None,
        };
        let changed = match (self.setting, setting) {
            (Some(old), Some(new)) => old.name != new.name,
            (None, None) => false,
            _ => true,
        };
        if !changed {
            return false;
        }
        self.setting = setting;
        self.loaded = false;
        self.value.clear();
        self.message.clear();
        self.message_kind = MessageKind::None;
        let values: &'static [&'static str] = match setting {
            Some(setting) => match setting.kind {
                Kind::Choice(values) => values,
                _ => &[],
            },
            None => &[],
        };
        self.combo = ComboBox::new(Rect::EMPTY, values);
        self.save = Button::new(Rect::EMPTY, "Save");
        self.choices = [
            RadioButton::new(Rect::EMPTY, values.first().copied().unwrap_or(""), 0),
            RadioButton::new(Rect::EMPTY, values.get(1).copied().unwrap_or(""), 1),
        ];
        self.choice_group = None;
        self.selected = 0;
        self.inline = false;
        self.visible = false;
        if let Some(setting) = setting {
            let initial = if setting.default.is_empty() {
                ""
            } else {
                setting.default
            };
            self.select_value(initial);
        }
        self.set_enabled(false);
        changed
    }

    fn select_value(&mut self, text: &str) {
        let values: &'static [&'static str] = match self.setting {
            Some(setting) => match setting.kind {
                Kind::Choice(values) => values,
                _ => &[],
            },
            None => &[],
        };
        self.selected = 0;
        self.choice_group = values.first().map(|_| 0);
        if let Some(index) = values.iter().position(|value| *value == text) {
            self.selected = index;
            self.choice_group = Some(index);
            let _ = self.combo.select(index);
        } else if !values.is_empty() {
            let _ = self.combo.select(0);
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.visible;
        self.combo.set_enabled(enabled);
        if enabled {
            let _ = self.combo.select(self.selected);
        }
        self.save.set_enabled(enabled);
        let count = self.choice_count();
        for (index, choice) in self.choices.iter_mut().enumerate() {
            choice.set_enabled(enabled && self.inline && index < count);
        }
    }

    fn choice_count(&self) -> usize {
        match self.setting {
            Some(setting) => match setting.kind {
                Kind::Choice(values) => values.len(),
                _ => 0,
            },
            None => 0,
        }
    }

    fn popup_rect(&self) -> Rect {
        let rows = self.choice_count().min(COMBO_MAX_VISIBLE_ROWS) as i32;
        Rect::new(
            self.combo.area.x,
            self.combo.area.bottom(),
            self.combo.area.width,
            rows * COMBO_ROW_HEIGHT,
        )
    }

    fn layout_choices(&mut self, x: i32, y: i32, width: i32) -> bool {
        let count = self.choice_count();
        if count == 0 || count > self.choices.len() {
            return false;
        }
        let gaps = (count - 1) as i32;
        let choice_width = (width - gaps * GAP).max(0) / count as i32;
        if choice_width < 24 {
            return false;
        }
        for (index, choice) in self.choices.iter_mut().enumerate().take(count) {
            choice.area = Rect::new(
                x + index as i32 * (choice_width + GAP),
                y,
                choice_width,
                CONTROL_HEIGHT,
            );
        }
        true
    }

    /// Lays out only controls which fit in the client. The combo box is used
    /// when its popup fits; shorter layouts use the equivalent inline choices.
    pub fn layout(&mut self, details: Rect, client: Rect, force_inline: bool) {
        self.combo.area = Rect::EMPTY;
        self.save.area = Rect::EMPTY;
        for choice in &mut self.choices {
            choice.area = Rect::EMPTY;
        }
        let controls = Rect::new(
            details.x,
            details.y + CONTROL_Y,
            details.width,
            CONTROL_HEIGHT,
        );
        self.visible = self.active()
            && self.choice_count() > 0
            && details.height >= CONTROL_Y + CONTROL_HEIGHT
            && details.width >= 120
            && client.encloses(controls);
        self.inline = force_inline;
        if !self.visible {
            self.combo.close();
            self.set_enabled(false);
            return;
        }
        let y = details.y + CONTROL_Y;
        let save_width = (details.width / 3).min(80).max(0);
        let available = (details.width - save_width - GAP).max(0);
        if save_width == 0 || available < 48 {
            self.visible = false;
            self.combo.close();
            self.set_enabled(false);
            return;
        }
        self.save.area = Rect::new(details.x + available + GAP, y, save_width, CONTROL_HEIGHT);
        if !force_inline {
            self.combo.area = Rect::new(details.x, y, available.min(140), CONTROL_HEIGHT);
            self.inline = !client.encloses(self.popup_rect());
        }
        if self.inline {
            self.combo.area = Rect::EMPTY;
            self.combo.close();
            self.combo.set_focus(false);
            if !self.layout_choices(details.x, y, available) {
                self.visible = false;
                self.save.area = Rect::EMPTY;
                self.combo.close();
                self.set_enabled(false);
                return;
            }
        } else {
            for choice in &mut self.choices {
                choice.set_focus(false);
            }
        }
        self.set_enabled(self.loaded);
    }

    pub fn controls_visible(&self) -> bool {
        self.visible
    }

    pub fn interactive(&self) -> bool {
        self.visible && self.loaded
    }

    pub fn inline(&self) -> bool {
        self.inline
    }

    pub fn choice_selected(&self, index: usize) -> bool {
        self.choice_group == Some(index)
    }

    pub fn set_focus(&mut self, focused: bool) {
        if self.inline {
            self.combo.set_focus(false);
            for (index, choice) in self.choices.iter_mut().enumerate() {
                choice.set_focus(focused && index == self.selected);
            }
        } else {
            self.combo.set_focus(focused);
            for choice in &mut self.choices {
                choice.set_focus(false);
            }
        }
    }

    fn sync_choice(&mut self) {
        let Some(index) = self.choice_group else {
            return;
        };
        if index >= self.choice_count() {
            return;
        }
        self.selected = index;
        let _ = self.combo.select(index);
        for (choice_index, choice) in self.choices.iter_mut().enumerate() {
            choice.set_focus(self.inline && choice_index == index);
        }
    }

    pub fn key(&mut self, event: &KeyEvent) -> bool {
        if !self.interactive() {
            return false;
        }
        if !self.inline {
            if let Some(index) = self.combo.key(event) {
                self.choice_group = Some(index);
                self.selected = index;
                self.sync_choice();
                return true;
            }
            return false;
        }
        let delta = match event.key {
            mantos_gui::Key::Left | mantos_gui::Key::Up => -1,
            mantos_gui::Key::Right | mantos_gui::Key::Down => 1,
            _ => 0,
        };
        if delta != 0 && self.choice_count() > 0 {
            let last = self.choice_count() - 1;
            self.selected = if delta < 0 {
                self.selected.saturating_sub(1)
            } else {
                (self.selected + 1).min(last)
            };
            self.choice_group = Some(self.selected);
            self.sync_choice();
            return true;
        }
        let mut changed = false;
        for choice in &mut self.choices {
            changed |= choice.key(event, &mut self.choice_group);
        }
        if changed {
            self.sync_choice();
        }
        changed
    }

    /// Routes pointer input to the existing widgets. The return value is a
    /// completed Save press, which the application performs with `System`.
    pub fn mouse(&mut self, x: i32, y: i32, left: bool) -> bool {
        if !self.interactive() {
            return false;
        }
        if self.inline {
            let mut changed = false;
            for choice in &mut self.choices {
                changed |= choice.mouse(x, y, left, &mut self.choice_group);
            }
            if changed {
                self.sync_choice();
            }
        } else {
            if let Some(index) = self.combo.mouse(x, y, left) {
                self.choice_group = Some(index);
                self.selected = index;
                self.sync_choice();
            }
        }
        self.save.mouse(x, y, left)
    }

    pub fn active(&self) -> bool {
        self.setting.is_some()
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn value(&self) -> &str {
        self.value.as_str()
    }

    pub fn message(&self) -> &str {
        self.message.as_str()
    }

    pub fn message_kind(&self) -> MessageKind {
        self.message_kind
    }

    fn set_message(&mut self, kind: MessageKind, arguments: fmt::Arguments) {
        self.message.clear();
        self.message_kind = kind;
        if self.message.write_fmt(arguments).is_err() {
            self.message.clear();
            let _ = self.message.write_str("Error message too long");
        }
    }

    fn error(&mut self, arguments: fmt::Arguments) {
        self.set_message(MessageKind::Error, arguments);
    }

    fn success(&mut self, arguments: fmt::Arguments) {
        self.set_message(MessageKind::Success, arguments);
    }

    /// Reads the current value and the default through the shared library.
    pub fn load(&mut self, files: &dyn Files) {
        let Some(setting) = self.setting else { return };
        self.loaded = false;
        self.set_enabled(false);
        let mut input = Buffer::<VALUE_CAPACITY>::new();
        match settings::read(files, setting, &mut input) {
            Ok(set) => {
                if input.failed {
                    self.error(format_args!("Read error: saved value is too long"));
                    return;
                }
                let text = if set { input.as_str() } else { setting.default };
                if !self.value.set(text) {
                    self.error(format_args!("Read error: saved value is too long"));
                    return;
                }
                self.loaded = true;
                self.set_enabled(true);
                self.select_value(text);
                if let Err(reason) = setting.check(text) {
                    self.error(format_args!("Invalid saved value: {reason}"));
                } else {
                    self.message.clear();
                    self.message_kind = MessageKind::None;
                }
            }
            Err(error) => self.error(format_args!("Read error: {error}")),
        }
    }

    /// Saves the selected choice and applies it only after a successful write.
    pub fn save(&mut self, files: &mut dyn Files, apply: impl FnOnce() -> bool) {
        if !self.interactive() {
            return;
        }
        let Some(value) = self.combo.selected_text() else {
            return;
        };
        self.save_value(files, value, apply);
    }

    fn save_value(&mut self, files: &mut dyn Files, value: &str, apply: impl FnOnce() -> bool) {
        let Some(setting) = self.setting else { return };
        if !self.loaded {
            return;
        }
        if let Err(reason) = setting.check(value) {
            self.error(format_args!("Invalid value: {reason}"));
            return;
        }
        let changes = [(setting.name, Some(value))];
        if let Err(error) = settings::change(files, &changes) {
            self.error(format_args!("Write error: {error}"));
            return;
        }
        if !self.value.set(value) {
            self.error(format_args!("Saved, but the value display is too long"));
            return;
        }
        self.select_value(value);
        self.loaded = true;
        self.set_enabled(true);
        if setting.applies == Applies::Layout && !apply() {
            self.error(format_args!("Saved, but could not apply at once"));
        } else {
            self.success(format_args!("Saved. Applies {}.", setting.applies.text()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::{String, ToString};

    const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";

    struct Memory {
        text: Option<String>,
        read_only: bool,
        fail_read: bool,
        writes: usize,
    }

    impl Memory {
        fn new(text: &str) -> Self {
            Self {
                text: Some(text.to_string()),
                read_only: false,
                fail_read: false,
                writes: 0,
            }
        }
    }

    impl Files for Memory {
        fn read(&self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
            if path != KEYBOARD {
                return Ok(None);
            }
            if self.fail_read {
                return Err(());
            }
            let Some(text) = self.text.as_deref() else {
                return Ok(None);
            };
            let length = text.len().min(output.len());
            output[..length].copy_from_slice(&text.as_bytes()[..length]);
            Ok(Some(length))
        }

        fn write(&mut self, path: &str, content: &[u8]) -> bool {
            if path != KEYBOARD || self.read_only {
                return false;
            }
            self.writes += 1;
            self.text = Some(String::from_utf8(content.to_vec()).unwrap());
            true
        }

        fn delete(&mut self, path: &str) -> bool {
            if path != KEYBOARD || self.read_only {
                return false;
            }
            self.text = None;
            true
        }
    }

    fn make_editor(memory: &Memory) -> Editor {
        let mut editor = Editor::empty();
        editor.select(settings::find(EDIT_NAME));
        editor.layout(Rect::new(0, 0, 368, 128), Rect::new(0, 0, 368, 426), false);
        editor.load(memory);
        editor
    }

    #[test]
    fn other_settings_cannot_be_selected_for_editing() {
        let mut editor = Editor::empty();
        assert!(!editor.select(settings::find("desktop.screen.width")));
        assert!(!editor.active());
        assert!(editor.select(settings::find(EDIT_NAME)));
        assert!(editor.active());
    }

    #[test]
    fn loads_and_saves_a_choice_then_applies_it() {
        let mut memory = Memory::new("layout: de\n");
        let mut editor = make_editor(&memory);
        assert!(editor.loaded());
        assert_eq!(editor.value(), "de");
        assert!(editor.combo.select(1));
        let mut applied = false;
        editor.save(&mut memory, || {
            applied = true;
            true
        });
        assert!(applied);
        assert_eq!(memory.text.as_deref(), Some("layout: en\n"));
        assert_eq!(editor.message(), "Saved. Applies at once.");
    }

    #[test]
    fn invalid_values_are_refused_before_writing() {
        let mut memory = Memory::new("layout: de\n");
        let mut editor = make_editor(&memory);
        let mut applied = false;
        editor.save_value(&mut memory, "fr", || {
            applied = true;
            true
        });
        assert!(!applied);
        assert_eq!(memory.writes, 0);
        assert_eq!(memory.text.as_deref(), Some("layout: de\n"));
        assert!(editor.message().starts_with("Invalid value:"));
    }

    #[test]
    fn read_and_write_failures_are_not_reported_as_saved() {
        let mut memory = Memory::new("layout: de\n");
        memory.fail_read = true;
        let mut editor = Editor::empty();
        editor.select(settings::find(EDIT_NAME));
        editor.load(&memory);
        assert!(!editor.loaded());
        assert!(!editor.save.enabled());
        assert!(editor.message().starts_with("Read error:"));

        let mut memory = Memory::new("layout: de\n");
        memory.read_only = true;
        let mut editor = make_editor(&memory);
        assert!(editor.combo.select(1));
        editor.save(&mut memory, || true);
        assert!(editor.message().starts_with("Write error:"));
        assert_eq!(memory.text.as_deref(), Some("layout: de\n"));
    }

    #[test]
    fn apply_failure_keeps_the_saved_status_accurate() {
        let mut memory = Memory::new("layout: de\n");
        let mut editor = make_editor(&memory);
        assert!(editor.combo.select(1));
        editor.save(&mut memory, || false);
        assert_eq!(memory.text.as_deref(), Some("layout: en\n"));
        assert_eq!(editor.message(), "Saved, but could not apply at once");
    }

    #[test]
    fn an_invalid_saved_value_can_be_repaired() {
        let mut memory = Memory::new("layout: fr\n");
        let mut editor = make_editor(&memory);
        assert!(editor.loaded());
        assert!(editor.message().starts_with("Invalid saved value:"));
        assert!(editor.combo.select(0));
        editor.save(&mut memory, || true);
        assert_eq!(memory.text.as_deref(), Some("layout: de\n"));
        assert_eq!(editor.message(), "Saved. Applies at once.");
    }
}
