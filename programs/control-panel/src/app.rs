#[cfg(all(not(test), target_os = "none"))]
use mantos_desktop_common::write_frame;
use mantos_desktop_common::{draw_text, Button, TextField};
#[cfg(all(not(test), target_os = "none"))]
use mantos_gui::InputDecoder;
#[cfg(all(not(test), target_os = "none"))]
use mantos_gui::LARGE_FRAME_SIZE;
use mantos_gui::{Canvas, Input, Key, KeyDecoder, KeyEvent, ListView, Rect, Theme};
#[cfg(all(not(test), target_os = "none"))]
use mantos_sdk as sdk;
#[cfg(any(test, target_os = "none"))]
use mantos_settings::Files;
use mantos_settings::{Kind, Setting, SETTINGS};

use crate::editor::{Editor, MessageKind, EDIT_NAME};

const DEFAULT_WIDTH: i32 = 640;
const DEFAULT_HEIGHT: i32 = 520;
const MARGIN: i32 = 8;
const GAP: i32 = 8;
const SEARCH_Y: i32 = 40;
const SEARCH_HEIGHT: i32 = 32;
const CONTENT_Y: i32 = 100;
const CATEGORY_ROW_HEIGHT: i32 = 24;
const RESULT_ROW_HEIGHT: i32 = 28;
const MAX_VISIBLE_ROWS: usize = 10;
const DETAILS_HEIGHT: i32 = 124;
const COMPACT_DETAILS_HEIGHT: i32 = 122;
const MIN_CATEGORY_HEIGHT: i32 = CATEGORY_ROW_HEIGHT;
const MAX_CANVAS_COMMANDS: usize = 2048;
const SEARCH_CAPACITY: usize = 128;
const CATEGORY_COUNT: usize = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Category {
    All,
    Screen,
    Keyboard,
    Network,
    System,
    Remote,
}

const CATEGORIES: [Category; CATEGORY_COUNT] = [
    Category::All,
    Category::Screen,
    Category::Keyboard,
    Category::Network,
    Category::System,
    Category::Remote,
];

impl Category {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Screen => "Screen",
            Self::Keyboard => "Keyboard",
            Self::Network => "Network",
            Self::System => "System",
            Self::Remote => "Remote",
        }
    }

    fn matches(self, setting: &Setting) -> bool {
        match self {
            Self::All => true,
            Self::Screen => setting.name.starts_with("desktop."),
            Self::Keyboard => setting.name.starts_with("keyboard."),
            Self::Network => setting.name.starts_with("network."),
            Self::System => {
                setting.name.starts_with("startup.")
                    || setting.name.starts_with("modules.")
                    || setting.name.starts_with("usb.")
            }
            Self::Remote => setting.name.starts_with("tunnel."),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Focus {
    Search,
    Categories,
    Results,
    Editor,
    Save,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MouseTarget {
    Search,
    Clear,
    Category(usize),
    Result(usize),
    Editor,
    Save,
}

fn contains_ignore_ascii_case(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > text.len() {
        return false;
    }
    text.as_bytes()
        .windows(needle.len())
        .any(|candidate| candidate.eq_ignore_ascii_case(needle.as_bytes()))
}

fn matches(setting: &Setting, category: Category, query: &str) -> bool {
    setting.kind != Kind::Secret
        && category.matches(setting)
        && (contains_ignore_ascii_case(setting.name, query)
            || contains_ignore_ascii_case(setting.text, query))
}

pub struct App {
    width: i32,
    height: i32,
    search: TextField<SEARCH_CAPACITY>,
    clear: Button<'static>,
    categories: ListView,
    results: ListView,
    focus: Focus,
    keys: KeyDecoder,
    mouse_x: i16,
    mouse_y: i16,
    left: bool,
    pressed: Option<MouseTarget>,
    result_count: usize,
    result_slots: [Option<&'static Setting>; SETTINGS.len()],
    editor: Editor,
    editor_dirty: bool,
    save_requested: bool,
    canvas: Canvas<MAX_CANVAS_COMMANDS>,
    #[cfg(all(not(test), target_os = "none"))]
    frame: [u8; LARGE_FRAME_SIZE],
    dirty: bool,
}

#[cfg(all(not(test), target_os = "none"))]
static mut APP: App = App::empty();

impl App {
    const fn empty() -> Self {
        Self {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            search: TextField::new(Rect::EMPTY),
            clear: Button::new(Rect::EMPTY, "Clear"),
            categories: ListView::new(CATEGORY_ROW_HEIGHT),
            results: ListView::new(RESULT_ROW_HEIGHT),
            focus: Focus::Search,
            keys: KeyDecoder::new(),
            mouse_x: -1,
            mouse_y: -1,
            left: false,
            pressed: None,
            result_count: 0,
            result_slots: [None; SETTINGS.len()],
            editor: Editor::empty(),
            editor_dirty: false,
            save_requested: false,
            canvas: Canvas::with_capacity(),
            #[cfg(all(not(test), target_os = "none"))]
            frame: [0; LARGE_FRAME_SIZE],
            dirty: true,
        }
    }

    #[cfg(any(test, not(target_os = "none")))]
    fn new() -> Self {
        let mut app = Self::empty();
        app.initialize();
        app
    }

    fn initialize(&mut self) {
        self.update_layout();
        self.search.set_focus(true);
        self.rebuild_results();
    }

    fn wide(&self) -> bool {
        self.width >= 560
    }

    fn search_area(&self) -> Rect {
        let width = (self.width - 2 * MARGIN).max(0);
        let clear_width = if width >= 160 { 88 } else { 0 };
        Rect::new(
            MARGIN,
            SEARCH_Y,
            width.saturating_sub(clear_width + GAP).max(0),
            SEARCH_HEIGHT,
        )
    }

    fn clear_area(&self) -> Rect {
        let width = (self.width - 2 * MARGIN).max(0);
        let clear_width = if width >= 160 { 88 } else { 0 };
        Rect::new(
            self.width.saturating_sub(MARGIN + clear_width),
            SEARCH_Y,
            clear_width,
            SEARCH_HEIGHT,
        )
    }

    fn editor_selected(&self) -> bool {
        self.selected_setting()
            .is_some_and(|setting| setting.name == EDIT_NAME)
    }

    fn details_reservation(&self) -> i32 {
        if !self.editor_selected() {
            return 0;
        }
        let available = (self.height - CONTENT_Y - MARGIN).max(0);
        let (full, compact) = if self.wide() {
            (
                RESULT_ROW_HEIGHT + DETAILS_HEIGHT + GAP,
                RESULT_ROW_HEIGHT + COMPACT_DETAILS_HEIGHT + GAP,
            )
        } else {
            (
                MIN_CATEGORY_HEIGHT + RESULT_ROW_HEIGHT + DETAILS_HEIGHT + 2 * GAP,
                MIN_CATEGORY_HEIGHT + RESULT_ROW_HEIGHT + COMPACT_DETAILS_HEIGHT + 2 * GAP,
            )
        };
        // The fallback must not remove the one row which opens the editor.
        let compact = compact.max(RESULT_ROW_HEIGHT + COMPACT_DETAILS_HEIGHT + 2 * GAP);
        if available >= full {
            DETAILS_HEIGHT
        } else if available >= compact {
            COMPACT_DETAILS_HEIGHT
        } else {
            0
        }
    }

    fn category_area(&self) -> Rect {
        let width = (self.width - 2 * MARGIN).max(0);
        let available = (self.height - CONTENT_Y - MARGIN).max(0);
        if self.wide() {
            Rect::new(
                MARGIN,
                CONTENT_Y,
                160.min(width / 2).max(0),
                available.min(CATEGORY_COUNT as i32 * CATEGORY_ROW_HEIGHT),
            )
        } else {
            let mut height = (available / 2).min(CATEGORY_COUNT as i32 * CATEGORY_ROW_HEIGHT);
            let reservation = self.details_reservation();
            if reservation > 0 {
                let maximum = (available - RESULT_ROW_HEIGHT - reservation - 2 * GAP).max(0);
                height = height.min(maximum);
            }
            Rect::new(MARGIN, CONTENT_Y, width, height)
        }
    }

    fn results_area(&self) -> Rect {
        let width = (self.width - 2 * MARGIN).max(0);
        if self.wide() {
            let category = self.category_area();
            let available = (self.height - CONTENT_Y - MARGIN).max(0);
            let reservation = self.details_reservation();
            let height = if reservation == 0 {
                available.min(MAX_VISIBLE_ROWS as i32 * RESULT_ROW_HEIGHT)
            } else {
                (available - reservation - GAP)
                    .max(0)
                    .min(MAX_VISIBLE_ROWS as i32 * RESULT_ROW_HEIGHT)
            };
            Rect::new(
                category.right() + GAP,
                CONTENT_Y,
                (self.width - MARGIN - category.right() - GAP).max(0),
                height,
            )
        } else {
            let category = self.category_area();
            let y = category.bottom() + GAP;
            let available = (self.height - MARGIN - y).max(0);
            let reservation = self.details_reservation();
            let height = if reservation == 0 {
                available.min(MAX_VISIBLE_ROWS as i32 * RESULT_ROW_HEIGHT)
            } else {
                (available - reservation - GAP)
                    .max(0)
                    .min(MAX_VISIBLE_ROWS as i32 * RESULT_ROW_HEIGHT)
            };
            Rect::new(MARGIN, y, width, height)
        }
    }

    fn details_area(&self) -> Rect {
        let results = self.results_area();
        Rect::new(
            results.x,
            results.bottom() + GAP,
            results.width,
            (self.height - MARGIN - results.bottom() - GAP).max(0),
        )
    }

    fn layout_editor(&mut self) {
        let details = self.details_area();
        let client = Rect::new(0, 0, self.width, self.height);
        self.editor
            .layout(details, client, details.height < DETAILS_HEIGHT);
        let focus = self.focus;
        self.set_focus(focus);
    }

    fn category_rows(&self) -> usize {
        (self.category_area().height / CATEGORY_ROW_HEIGHT).max(0) as usize
    }

    fn result_rows(&self) -> usize {
        (self.results_area().height / RESULT_ROW_HEIGHT).max(0) as usize
    }

    fn update_layout(&mut self) {
        self.search.resize(self.search_area());
        self.clear.area = self.clear_area();
        self.clear.set_enabled(!self.clear.area.is_empty());
        self.categories
            .ensure_visible(CATEGORY_COUNT, self.category_rows().max(1));
        self.results
            .ensure_visible(self.result_count, self.result_rows().max(1));
        self.layout_editor();
        self.dirty = true;
    }

    fn category(&self) -> Category {
        CATEGORIES[self.categories.selected().min(CATEGORY_COUNT - 1)]
    }

    fn rebuild_results(&mut self) {
        let category = self.category();
        let query = self.search.text();
        let mut count = 0;
        for setting in SETTINGS.iter() {
            if matches(setting, category, query) {
                self.result_slots[count] = Some(setting);
                count += 1;
            }
        }
        for slot in &mut self.result_slots[count..] {
            *slot = None;
        }
        self.result_count = count;
        self.results = ListView::new(RESULT_ROW_HEIGHT);
        self.results
            .ensure_visible(self.result_count, self.result_rows().max(1));
        self.sync_editor();
        self.layout_editor();
        self.dirty = true;
    }

    fn sync_editor(&mut self) {
        let setting = self
            .selected_setting()
            .filter(|setting| setting.name == EDIT_NAME);
        if self.editor.select(setting) {
            self.editor_dirty = true;
        }
    }

    fn set_focus(&mut self, focus: Focus) {
        let focus = if !self.editor.interactive() && matches!(focus, Focus::Editor | Focus::Save) {
            Focus::Results
        } else {
            focus
        };
        self.focus = focus;
        self.search.set_focus(focus == Focus::Search);
        self.editor.set_focus(focus == Focus::Editor);
        self.editor
            .save
            .set_focus(focus == Focus::Save && self.editor.interactive());
        self.dirty = true;
    }

    fn select_category(&mut self, index: usize) {
        if index >= CATEGORY_COUNT {
            return;
        }
        let delta = index as i32 - self.categories.selected() as i32;
        self.categories.move_selection(delta, CATEGORY_COUNT);
        self.categories
            .ensure_visible(CATEGORY_COUNT, self.category_rows().max(1));
        self.rebuild_results();
    }

    fn select_result(&mut self, index: usize) {
        if index >= self.result_count {
            return;
        }
        let delta = index as i32 - self.results.selected() as i32;
        self.results.move_selection(delta, self.result_count);
        self.results
            .ensure_visible(self.result_count, self.result_rows().max(1));
        self.sync_editor();
        self.layout_editor();
        self.dirty = true;
    }

    fn move_category(&mut self, delta: i32) {
        self.categories.move_selection(delta, CATEGORY_COUNT);
        self.categories
            .ensure_visible(CATEGORY_COUNT, self.category_rows().max(1));
        self.rebuild_results();
    }

    fn move_result(&mut self, delta: i32) {
        self.results.move_selection(delta, self.result_count);
        self.results
            .ensure_visible(self.result_count, self.result_rows().max(1));
        self.sync_editor();
        self.layout_editor();
        self.dirty = true;
    }

    fn clear_search(&mut self) {
        self.search.clear();
        self.set_focus(Focus::Search);
        self.rebuild_results();
    }

    fn selected_setting(&self) -> Option<&'static Setting> {
        if self.results.selected() >= self.result_count {
            return None;
        }
        self.result_slots[self.results.selected()]
    }

    #[cfg(any(test, target_os = "none"))]
    fn refresh_editor(&mut self, files: &dyn Files) {
        if self.editor_dirty {
            self.editor.load(files);
            self.editor_dirty = false;
            self.set_focus(self.focus);
            self.dirty = true;
        }
    }

    #[cfg(all(not(test), target_os = "none"))]
    fn save_editor(&mut self, files: &mut dyn Files, apply: impl FnOnce() -> bool) {
        self.save_requested = false;
        self.editor.save(files, apply);
        self.dirty = true;
    }

    fn target_at(&self, x: i16, y: i16) -> Option<MouseTarget> {
        let (x, y) = (i32::from(x), i32::from(y));
        if self.search.contains(x, y) {
            return Some(MouseTarget::Search);
        }
        if self.clear.contains(x, y) {
            return Some(MouseTarget::Clear);
        }
        let categories = self.category_area();
        if categories.contains(x, y) {
            let row = ((y - categories.y) / CATEGORY_ROW_HEIGHT).max(0) as usize;
            let index = self.categories.offset() + row;
            if row < self.category_rows() && index < CATEGORY_COUNT {
                return Some(MouseTarget::Category(index));
            }
        }
        let results = self.results_area();
        if results.contains(x, y) {
            let row = ((y - results.y) / RESULT_ROW_HEIGHT).max(0) as usize;
            let index = self.results.offset() + row;
            if row < self.result_rows() && index < self.result_count {
                return Some(MouseTarget::Result(index));
            }
        }
        if self.editor.interactive() {
            if self.editor.inline() {
                if self
                    .editor
                    .choices
                    .iter()
                    .any(|choice| choice.contains(x, y))
                {
                    return Some(MouseTarget::Editor);
                }
            } else {
                let client = Rect::new(0, 0, self.width, self.height);
                let popup = self.editor.combo.popup_area().intersect(client);
                if self.editor.combo.contains(x, y) || popup.contains(x, y) {
                    return Some(MouseTarget::Editor);
                }
            }
        }
        if self.editor.interactive() && self.editor.save.contains(x, y) {
            return Some(MouseTarget::Save);
        }
        None
    }

    fn mouse(&mut self, x: i16, y: i16, left: bool) {
        self.mouse_x = x;
        self.mouse_y = y;
        let rising = left && !self.left;
        let falling = !left && self.left;
        let target = self.target_at(x, y);
        if rising {
            self.pressed = target;
            match target {
                Some(MouseTarget::Search) => self.set_focus(Focus::Search),
                Some(MouseTarget::Category(_)) => self.set_focus(Focus::Categories),
                Some(MouseTarget::Result(_)) => self.set_focus(Focus::Results),
                Some(MouseTarget::Editor) => self.set_focus(Focus::Editor),
                Some(MouseTarget::Save) => self.set_focus(Focus::Save),
                _ => {}
            }
        }
        self.search.mouse(i32::from(x), i32::from(y), left);
        if self.clear.mouse(i32::from(x), i32::from(y), left) {
            self.clear_search();
        }
        let client = Rect::new(0, 0, self.width, self.height);
        let (editor_x, editor_y) = if client.contains(i32::from(x), i32::from(y)) {
            (i32::from(x), i32::from(y))
        } else {
            (-1, -1)
        };
        if self.editor.mouse(editor_x, editor_y, left) {
            self.save_requested = true;
        }
        if falling {
            if self.pressed == target {
                match target {
                    Some(MouseTarget::Search) => self.set_focus(Focus::Search),
                    Some(MouseTarget::Category(index)) => {
                        self.set_focus(Focus::Categories);
                        self.select_category(index);
                    }
                    Some(MouseTarget::Result(index)) => {
                        self.set_focus(Focus::Results);
                        self.select_result(index);
                    }
                    _ => {}
                }
            }
            self.pressed = None;
        }
        self.left = left;
        self.dirty = true;
    }

    fn handle_key(&mut self, event: &KeyEvent) {
        if !event.pressed || event.control || event.alt {
            return;
        }
        if event.key == Key::Tab {
            self.set_focus(match self.focus {
                Focus::Search => Focus::Categories,
                Focus::Categories => Focus::Results,
                Focus::Results if self.editor.interactive() => Focus::Editor,
                Focus::Results => Focus::Search,
                Focus::Editor => Focus::Save,
                Focus::Save => Focus::Search,
            });
            return;
        }
        match self.focus {
            Focus::Search => match event.key {
                Key::Escape => self.clear_search(),
                Key::Enter | Key::Down => self.set_focus(Focus::Results),
                key => {
                    if self.search.key(&KeyEvent { key, ..*event }) {
                        self.rebuild_results();
                    }
                }
            },
            Focus::Categories => match event.key {
                Key::Up => self.move_category(-1),
                Key::Down => self.move_category(1),
                Key::Home => self.select_category(0),
                Key::End => self.select_category(CATEGORY_COUNT - 1),
                Key::Enter | Key::Char(' ') | Key::Right => self.set_focus(Focus::Results),
                Key::Left => self.set_focus(Focus::Search),
                _ => {}
            },
            Focus::Results => match event.key {
                Key::Up => self.move_result(-1),
                Key::Down => self.move_result(1),
                Key::Home => self.select_result(0),
                Key::End => self.select_result(self.result_count.saturating_sub(1)),
                Key::Left => self.set_focus(Focus::Categories),
                Key::Escape => self.set_focus(Focus::Search),
                Key::Enter if self.editor.interactive() => self.set_focus(Focus::Editor),
                _ => {}
            },
            Focus::Editor => {
                if event.key == Key::Escape
                    && (self.editor.inline() || !self.editor.combo.is_open())
                {
                    self.set_focus(Focus::Results);
                } else {
                    let open = self.editor.combo.is_open();
                    let highlight = self.editor.combo.highlight();
                    let selected = self.editor.combo.selected_index();
                    let changed = self.editor.key(event);
                    if changed
                        || open != self.editor.combo.is_open()
                        || highlight != self.editor.combo.highlight()
                        || selected != self.editor.combo.selected_index()
                    {
                        self.dirty = true;
                    }
                }
            }
            Focus::Save => match event.key {
                Key::Enter | Key::Char(' ') => {
                    if self.editor.interactive() && self.editor.save.key(event) {
                        self.save_requested = true;
                    }
                }
                Key::Escape | Key::Left => self.set_focus(Focus::Editor),
                _ => {}
            },
        }
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Mouse { x, y, buttons } => self.mouse(x, y, buttons & 1 != 0),
            Input::Key(scancode) => {
                if let Some(event) = self.keys.push(scancode) {
                    self.handle_key(&event);
                }
            }
            Input::Resize { width, height } => {
                self.width = i32::from(width).max(1);
                self.height = i32::from(height).max(1);
                self.update_layout();
            }
            Input::Focus(_) => self.dirty = true,
            Input::Wheel(steps) => {
                let x = i32::from(self.mouse_x);
                let y = i32::from(self.mouse_y);
                if self.category_area().contains(x, y) {
                    self.categories
                        .scroll(steps, CATEGORY_COUNT, self.category_rows().max(1));
                } else {
                    self.results
                        .scroll(steps, self.result_count, self.result_rows().max(1));
                }
                self.dirty = true;
            }
        }
    }

    fn draw(&mut self) -> bool {
        self.canvas.clear();
        let theme = Theme::NIGHTFALL;
        let mut ok = self
            .canvas
            .rect(0, 0, self.width, self.height, theme.background);
        draw_text(
            &mut self.canvas,
            MARGIN,
            8,
            self.width - MARGIN,
            "Control Panel",
            theme.text,
        );
        draw_text(
            &mut self.canvas,
            MARGIN,
            24,
            self.width - MARGIN,
            "Search settings",
            theme.muted,
        );
        ok &= self.search.draw(&mut self.canvas, &theme);
        ok &= self.clear.draw(&mut self.canvas, &theme);

        let categories = self.category_area();
        let results = self.results_area();
        if !categories.is_empty() {
            draw_text(
                &mut self.canvas,
                categories.x,
                categories.y - 20,
                categories.right(),
                "Categories",
                theme.muted,
            );
            let mut labels = [""; CATEGORY_COUNT];
            for (index, category) in CATEGORIES.iter().enumerate() {
                labels[index] = category.label();
            }
            ok &= self
                .categories
                .draw(&mut self.canvas, categories, &labels, &theme);
        }
        if !results.is_empty() {
            draw_text(
                &mut self.canvas,
                results.x,
                results.y - 20,
                results.right(),
                "Settings",
                theme.muted,
            );
            let mut labels = [""; SETTINGS.len()];
            for (index, slot) in self.result_slots[..self.result_count].iter().enumerate() {
                if let Some(setting) = slot {
                    labels[index] = setting.name;
                }
            }
            ok &= self.results.draw(
                &mut self.canvas,
                results,
                &labels[..self.result_count],
                &theme,
            );
            if self.result_count == 0 {
                draw_text(
                    &mut self.canvas,
                    results.x + 4,
                    results.y + 4,
                    results.right(),
                    "No matching settings",
                    theme.muted,
                );
            }
        }
        self.layout_editor();
        let details = self.details_area();
        if details.height >= 16 {
            if let Some(setting) = self.selected_setting() {
                draw_text(
                    &mut self.canvas,
                    details.x,
                    details.y,
                    details.right(),
                    setting.name,
                    theme.accent,
                );
                if details.height >= 36 {
                    draw_text(
                        &mut self.canvas,
                        details.x,
                        details.y + 20,
                        details.right(),
                        setting.text,
                        theme.muted,
                    );
                }
                if self.editor.active() {
                    if details.height >= 56 {
                        draw_text(
                            &mut self.canvas,
                            details.x,
                            details.y + 40,
                            details.x + 56,
                            "Current",
                            theme.muted,
                        );
                        draw_text(
                            &mut self.canvas,
                            details.x + 56,
                            details.y + 40,
                            details.right(),
                            self.editor.value(),
                            theme.text,
                        );
                    }
                    if self.editor.controls_visible() {
                        ok &= self.editor.save.draw(&mut self.canvas, &theme);
                        if self.editor.inline() {
                            for (index, choice) in self.editor.choices.iter().enumerate() {
                                if !choice.area.is_empty() {
                                    ok &= choice.draw(
                                        &mut self.canvas,
                                        &theme,
                                        self.editor.choice_selected(index),
                                    );
                                }
                            }
                        }
                    }
                    if details.height >= 104 {
                        let message = self.editor.message();
                        let (text, color) = if !message.is_empty() {
                            let color = match self.editor.message_kind() {
                                MessageKind::Error => theme.error,
                                MessageKind::Success => theme.accent,
                                MessageKind::None => theme.muted,
                            };
                            (message, color)
                        } else if !self.editor.loaded() {
                            ("Loading saved value...", theme.muted)
                        } else {
                            ("", theme.muted)
                        };
                        if !text.is_empty() {
                            draw_text(
                                &mut self.canvas,
                                details.x,
                                details.y + 88,
                                details.right(),
                                text,
                                color,
                            );
                        }
                    }
                    if details.height >= 122 {
                        draw_text(
                            &mut self.canvas,
                            details.x,
                            details.y + 106,
                            details.x + 48,
                            "Applies",
                            theme.muted,
                        );
                        draw_text(
                            &mut self.canvas,
                            details.x + 48,
                            details.y + 106,
                            details.right(),
                            setting.applies.text(),
                            theme.text,
                        );
                    }
                    if self.editor.controls_visible() && !self.editor.inline() {
                        ok &= self.editor.combo.draw(&mut self.canvas, &theme);
                    }
                } else {
                    if details.height >= 56 {
                        draw_text(
                            &mut self.canvas,
                            details.x,
                            details.y + 40,
                            details.right(),
                            "Read-only in this slice",
                            theme.muted,
                        );
                    }
                    if details.height >= 76 {
                        draw_text(
                            &mut self.canvas,
                            details.x,
                            details.y + 60,
                            details.x + 48,
                            "Applies",
                            theme.muted,
                        );
                        draw_text(
                            &mut self.canvas,
                            details.x + 48,
                            details.y + 60,
                            details.right(),
                            setting.applies.text(),
                            theme.text,
                        );
                    }
                }
            }
        }
        ok && !self.canvas.overflow()
    }

    #[cfg(all(not(test), target_os = "none"))]
    fn send_frame(&mut self, id: u64) -> bool {
        let Some(length) = write_frame(&mut self.frame, &self.canvas) else {
            return false;
        };
        let mut rest = &self.frame[..length];
        while !rest.is_empty() {
            let count = rest.len().min(1024);
            let written = sdk::terminal_write(id, &rest[..count]);
            if written > 0 {
                rest = &rest[written as usize..];
            } else if written < 0 {
                return false;
            } else {
                sdk::wait_event(1);
            }
        }
        true
    }
}

#[cfg(all(not(test), target_os = "none"))]
pub fn initialize_terminal() -> Option<u64> {
    if sdk::argument_count() < 1 {
        return None;
    }
    let mut buffer = [0u8; 32];
    match sdk::argument(0, &mut buffer).map(|length| &buffer[..length]) {
        Some([digit @ b'1'..=b'4']) => {
            let id = u64::from(digit - b'0');
            (sdk::terminal_bind(id) == 0).then_some(id)
        }
        _ => None,
    }
}

#[cfg(all(not(test), target_os = "none"))]
pub fn run(id: u64) -> ! {
    let app = unsafe { &mut *core::ptr::addr_of_mut!(APP) };
    app.initialize();
    let mut decoder = InputDecoder::new();
    loop {
        let mut input = [0u8; 128];
        let count = sdk::terminal_read(id, &mut input);
        if count < 0 {
            sdk::exit(1);
        }
        for &byte in &input[..count as usize] {
            if let Some(event) = decoder.push(byte) {
                app.handle(event);
            }
        }
        app.refresh_editor(&mantos_settings::System);
        if app.save_requested {
            app.save_editor(&mut mantos_settings::System, || {
                sdk::reload_layout().is_some()
            });
        }
        if app.dirty {
            let drawn = app.draw();
            let sent = drawn && app.send_frame(id);
            if !sent {
                sdk::write_str("settings: could not render frame\n");
            }
            app.dirty = false;
        }
        sdk::wait_event(u32::MAX);
    }
}

#[cfg(all(not(test), not(target_os = "none")))]
pub fn smoke() -> bool {
    let mut app = App::new();
    app.handle(Input::Resize {
        width: DEFAULT_WIDTH as u16,
        height: DEFAULT_HEIGHT as u16,
    });
    app.draw()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
    const KEYBOARD_TEXT: &[u8] = b"layout: de\n";

    struct Memory;

    impl Files for Memory {
        fn read(&self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
            if path != KEYBOARD {
                return Ok(None);
            }
            let length = KEYBOARD_TEXT.len().min(output.len());
            output[..length].copy_from_slice(&KEYBOARD_TEXT[..length]);
            Ok(Some(length))
        }

        fn write(&mut self, _path: &str, _content: &[u8]) -> bool {
            true
        }

        fn delete(&mut self, _path: &str) -> bool {
            true
        }
    }

    fn app(width: i32, height: i32) -> App {
        let mut app = App::new();
        app.handle(Input::Resize {
            width: width as u16,
            height: height as u16,
        });
        app.refresh_editor(&Memory);
        app
    }

    fn key(app: &mut App, key: Key) {
        app.handle_key(&KeyEvent {
            key,
            pressed: true,
            shift: false,
            control: false,
            alt: false,
        });
    }

    fn type_text(app: &mut App, text: &str) {
        for character in text.chars() {
            key(app, Key::Char(character));
        }
    }

    fn click(app: &mut App, area: Rect) {
        let x = (area.x + area.width / 2) as i16;
        let y = (area.y + area.height / 2) as i16;
        app.handle(Input::Mouse { x, y, buttons: 1 });
        app.handle(Input::Mouse { x, y, buttons: 0 });
    }

    #[test]
    fn search_matches_names_and_descriptions_and_has_empty_results() {
        let mut app = app(640, 520);
        let visible = SETTINGS
            .iter()
            .filter(|setting| setting.kind != Kind::Secret)
            .count();
        assert_eq!(app.result_count, visible);
        type_text(&mut app, "NETWORK.");
        assert_eq!(app.result_count, 5);
        for slot in &app.result_slots[..app.result_count] {
            assert!(slot.unwrap().name.starts_with("network."));
        }
        key(&mut app, Key::Escape);
        type_text(&mut app, "router");
        assert_eq!(app.result_count, 3);
        assert!(app.result_slots[..app.result_count]
            .iter()
            .all(|slot| slot.unwrap().name.starts_with("network.")));
        key(&mut app, Key::Escape);
        type_text(&mut app, "no-such-setting");
        assert_eq!(app.result_count, 0);
        assert!(app.draw());
    }

    #[test]
    fn categories_and_results_navigate_with_keyboard() {
        let mut app = app(640, 520);
        key(&mut app, Key::Tab);
        assert_eq!(app.focus, Focus::Categories);
        key(&mut app, Key::Down);
        assert_eq!(app.category(), Category::Screen);
        assert_eq!(app.result_count, 2);
        key(&mut app, Key::Enter);
        assert_eq!(app.focus, Focus::Results);
        key(&mut app, Key::Down);
        assert_eq!(app.results.selected(), 1);
        key(&mut app, Key::Left);
        assert_eq!(app.focus, Focus::Categories);
        key(&mut app, Key::Up);
        assert_eq!(app.category(), Category::All);
        assert_eq!(
            app.result_count,
            SETTINGS
                .iter()
                .filter(|setting| setting.kind != Kind::Secret)
                .count()
        );
    }

    #[test]
    fn pointer_selects_categories_results_and_clears_search() {
        let mut app = app(640, 520);
        let categories = app.category_area();
        click(
            &mut app,
            Rect::new(
                categories.x,
                categories.y + CATEGORY_ROW_HEIGHT,
                categories.width,
                CATEGORY_ROW_HEIGHT,
            ),
        );
        assert_eq!(app.category(), Category::Screen);
        assert_eq!(app.result_count, 2);
        let results = app.results_area();
        click(
            &mut app,
            Rect::new(results.x, results.y, results.width, RESULT_ROW_HEIGHT),
        );
        assert_eq!(app.focus, Focus::Results);
        assert_eq!(app.results.selected(), 0);
        let search = app.search_area();
        click(&mut app, search);
        type_text(&mut app, "desktop.screen.width");
        assert_eq!(app.result_count, 1);
        key(&mut app, Key::Escape);
        assert_eq!(app.result_count, 2);
        type_text(&mut app, "desktop.screen.width");
        let clear = app.clear_area();
        click(&mut app, clear);
        assert!(app.search.text().is_empty());
        assert_eq!(app.result_count, 2);
    }

    #[test]
    fn only_keyboard_layout_has_an_editor_and_other_details_stay_read_only() {
        let mut app = app(640, 520);
        assert!(app.editor.active());
        key(&mut app, Key::Tab);
        key(&mut app, Key::Tab);
        key(&mut app, Key::Tab);
        assert_eq!(app.focus, Focus::Editor);
        key(&mut app, Key::Tab);
        assert_eq!(app.focus, Focus::Save);
        app.select_result(1);
        assert!(!app.editor.active());
        assert!(!app.editor.save.enabled());
        assert!(app.draw());
        app.select_result(0);
        assert!(app.editor.active());
        assert!(app.draw());
    }

    #[test]
    fn editor_keyboard_popup_changes_request_a_frame() {
        let mut app = app(640, 520);
        app.set_focus(Focus::Editor);
        app.dirty = false;
        key(&mut app, Key::Enter);
        assert!(app.editor.combo.is_open());
        assert!(app.dirty);
        assert!(app.draw());

        app.dirty = false;
        key(&mut app, Key::Down);
        assert_eq!(app.editor.combo.highlight(), 1);
        assert!(app.dirty);
        assert!(app.draw());
        assert_eq!(app.editor.combo.highlight(), 1);

        app.dirty = false;
        key(&mut app, Key::Char('x'));
        assert!(!app.dirty);

        app.dirty = false;
        key(&mut app, Key::Enter);
        assert!(!app.editor.combo.is_open());
        assert!(app.dirty);
    }

    #[test]
    fn editor_arrow_scancode_moves_highlight_and_requests_a_frame() {
        let mut app = app(640, 520);
        app.set_focus(Focus::Editor);
        key(&mut app, Key::Enter);
        app.dirty = false;
        app.handle(Input::Key(0xe0));
        app.handle(Input::Key(0x50));
        assert_eq!(app.editor.combo.highlight(), 1);
        assert!(app.dirty);
        assert!(app.draw());
        assert_eq!(app.editor.combo.highlight(), 1);
    }

    #[test]
    fn editor_keyboard_and_pointer_save_are_requested() {
        let mut app = app(640, 520);
        app.editor.combo.set_enabled(true);
        app.editor.save.set_enabled(true);
        app.set_focus(Focus::Save);
        key(&mut app, Key::Enter);
        assert!(app.save_requested);
        app.save_requested = false;
        let save = app.editor.save.area;
        click(&mut app, save);
        assert!(app.save_requested);
    }

    #[test]
    fn minimum_gui_size_supports_pointer_choices_without_off_client_popup() {
        // GUI_MIN_WIDTH/HEIGHT minus the desktop's 8px content margins and
        // 38px title bar: the actual application client is 368x426.
        let mut app = app(368, 426);
        assert!(app.editor.controls_visible());
        assert!(!app.editor.inline());
        assert_eq!(app.result_rows(), 1);
        let client = Rect::new(0, 0, 368, 426);
        for index in 0..2 {
            if !app.editor.combo.is_open() {
                let combo = app.editor.combo.area;
                click(&mut app, combo);
            }
            assert!(app.editor.combo.is_open());
            let popup = app.editor.combo.popup_area();
            assert!(client.encloses(popup));
            let row = Rect::new(popup.x, popup.y + index as i32 * 24, popup.width, 24);
            click(&mut app, row);
            assert_eq!(app.editor.combo.selected_index(), Some(index));
            assert!(app.editor.choice_selected(index));
            assert!(app.draw());
        }

        let mut wide = self::app(640, 520);
        assert_eq!(wide.result_rows(), 10);
        wide.select_result(1);
        assert_eq!(wide.result_rows(), 10);
        let mut read_only = self::app(368, 426);
        read_only.select_result(1);
        assert_eq!(read_only.result_rows(), 5);
        assert!(read_only.results_area().height > app.results_area().height);
    }

    #[test]
    fn compact_editor_choices_are_pointer_reachable() {
        let mut app = app(368, 298);
        assert!(app.editor.controls_visible());
        assert!(app.editor.inline());
        for index in 0..2 {
            let choice = app.editor.choices[index].area;
            click(&mut app, choice);
            assert!(app.editor.choice_selected(index));
            assert!(app.editor.combo.selected_index() == Some(index));
            assert!(app.draw());
        }
    }

    #[test]
    fn short_window_hides_editor_controls_and_their_input_targets() {
        let mut app = app(384, 280);
        assert!(app.editor.active());
        assert!(!app.editor.controls_visible());
        assert!(app.editor.combo.area.is_empty());
        assert!(app.editor.save.area.is_empty());
        assert!(app
            .editor
            .choices
            .iter()
            .all(|choice| choice.area.is_empty()));
        assert!(!matches!(
            app.target_at(20, 240),
            Some(MouseTarget::Editor | MouseTarget::Save)
        ));
        app.set_focus(Focus::Results);
        key(&mut app, Key::Tab);
        assert_eq!(app.focus, Focus::Search);
        assert!(app.draw());
    }

    #[test]
    fn secrets_stay_hidden_and_narrow_layout_still_draws() {
        let mut app = app(368, 426);
        assert!(!app.wide());
        assert!(app.result_slots[..app.result_count]
            .iter()
            .all(|slot| slot.unwrap().kind != Kind::Secret));
        key(&mut app, Key::Escape);
        type_text(&mut app, "password");
        assert_eq!(app.result_count, 0);
        assert!(app.draw());
        app.handle(Input::Resize {
            width: 1,
            height: 1,
        });
        assert!(app.draw());
    }
}
