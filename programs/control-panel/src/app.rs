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
use mantos_settings::{Kind, Setting, SETTINGS};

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
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MouseTarget {
    Search,
    Clear,
    Category(usize),
    Result(usize),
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
            let height = (available / 2).min(CATEGORY_COUNT as i32 * CATEGORY_ROW_HEIGHT);
            Rect::new(MARGIN, CONTENT_Y, width, height)
        }
    }

    fn results_area(&self) -> Rect {
        let width = (self.width - 2 * MARGIN).max(0);
        if self.wide() {
            let category = self.category_area();
            Rect::new(
                category.right() + GAP,
                CONTENT_Y,
                (self.width - MARGIN - category.right() - GAP).max(0),
                (self.height - CONTENT_Y - MARGIN)
                    .max(0)
                    .min(MAX_VISIBLE_ROWS as i32 * RESULT_ROW_HEIGHT),
            )
        } else {
            let category = self.category_area();
            let y = category.bottom() + GAP;
            Rect::new(
                MARGIN,
                y,
                width,
                (self.height - MARGIN - y)
                    .max(0)
                    .min(MAX_VISIBLE_ROWS as i32 * RESULT_ROW_HEIGHT),
            )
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
        self.dirty = true;
    }

    fn set_focus(&mut self, focus: Focus) {
        self.focus = focus;
        self.search.set_focus(focus == Focus::Search);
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
                _ => {}
            }
        }
        self.search.mouse(i32::from(x), i32::from(y), left);
        if self.clear.mouse(i32::from(x), i32::from(y), left) {
            self.clear_search();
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
                Focus::Results => Focus::Search,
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
            "Search (read-only)",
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
                if details.height >= 32 {
                    draw_text(
                        &mut self.canvas,
                        details.x,
                        details.y + 20,
                        details.right(),
                        setting.text,
                        theme.muted,
                    );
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

    fn app(width: i32, height: i32) -> App {
        let mut app = App::new();
        app.handle(Input::Resize {
            width: width as u16,
            height: height as u16,
        });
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
