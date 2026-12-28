//! Everything visible on the desktop: what it looks like, where it can be
//! clicked, and which part has to be painted again after a change.

use mantos_sdk as sdk;

use crate::canvas::{
    text_width, Canvas, Color, Surface, CHARACTER_WIDTH, INK, LIME, LINE_HEIGHT, PAPER, QUIET,
    RADIUS_BUTTON, RADIUS_FRAME, RADIUS_INSIDE,
};
use crate::geometry::Rect;
use crate::gui_screen::GuiScreen;
use crate::icons;
use crate::label::Label;
use crate::logo::{self, Scale};
use crate::session_manager::{
    shadow_bounds, Window, WindowKind, WindowManager, MAX_WINDOWS, SHADOW_BLUR, SHADOW_DROP,
    TEXT_X, TEXT_Y, TITLE_BUTTON, TITLE_HEIGHT,
};
use mantos_sdk::terminal_screen::{TerminalScreen, Text};
use crate::wallpaper::{self, Wallpaper};

// The geometry of the Nightfall design (#74). Every control is painted and hit
// with the same rectangle.
const BAR_HEIGHT: i32 = 56;
/// The buttons of the running windows in the taskbar.
const TASK_HEIGHT: i32 = 44;
const TASK_GAP: i32 = 6;
const TASK_MAX_WIDTH: i32 = 180;
const PANEL_WIDTH: i32 = 460;
const PANEL_MARGIN: i32 = 20;
const PANEL_ROW: i32 = 26;
const PANEL_LIST_Y: i32 = 126;
const PANEL_BOTTOM: i32 = 20;
const MENU_WIDTH: i32 = 320;
const MENU_ROW: i32 = 44;
const SIZE_ROW: i32 = 36;
/// Narrower screens get a taskbar with shorter texts.
const WIDE_SCREEN: i32 = 1200;
/// Where the title of a window starts, after its icon.
const TITLE_TEXT_X: i32 = 38;
const TICKS_PER_SECOND: u64 = 100;
const PROMPT: &[u8] = b"msh> ";
pub const PROCESS_LIST_CAPACITY: usize = 16;

const EDGE: Color = [0x4b, 0x7f, 0x56];
const EDGE_IDLE: Color = [0x1f, 0x40, 0x34];
const HEAD: Color = [0x17, 0x45, 0x34];
const HEAD_IDLE: Color = [0x0d, 0x25, 0x1e];
const BODY: Color = [0x07, 0x11, 0x0f];
const BAR: Color = [0x07, 0x13, 0x0f];
const RULE: Color = [0x24, 0x49, 0x3a];
const NOTE: Color = [0x7f, 0xae, 0x8f];
const NOTE_IDLE: Color = [0x4f, 0x75, 0x64];
const PROMPT_IDLE: Color = [0x6b, 0x9a, 0x58];
const DISABLED: Color = [0x6f, 0x90, 0x80];
const HIDDEN: Color = [0x5f, 0x85, 0x73];
const HIDDEN_EDGE: Color = [0x1b, 0x3a, 0x2f];
const SELECTED: Color = [0x2b, 0x63, 0x49];
const LOW_BATTERY: Color = [0xd0, 0x70, 0x40];

static MARK: &[u8] = include_bytes!("../assets/mark.dat");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    NewShell,
    Calculator,
    Notepad,
    FileExplorer,
    WifiSettings,
    /// Opens a shell that starts with this command.
    Program(&'static str),
    NextWindow,
    Zoom,
    Close,
    /// Arranges the windows once, without holding them there.
    NextLayout,
    System,
    Menu,
    /// Shows the screen sizes in the menu.
    Sizes,
    /// Changes to one of `SIZES`.
    Size(usize),
    Leave,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Menu {
    Closed,
    Main,
    Sizes,
}

/// Common screen sizes. Each has a picture from tools/make_wallpapers.py.
pub const SIZES: [(i32, i32); 12] = [
    (1024, 768),
    (1280, 720),
    (1280, 800),
    (1280, 1024),
    (1360, 768),
    (1440, 900),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
];

const MENU: &[(&str, &str, Command)] = &[
    ("New shell", "F2", Command::NewShell),
    ("Calculator", "", Command::Calculator),
    ("Notepad", "F7", Command::Notepad),
    ("File Explorer", "", Command::FileExplorer),
    ("Text editor", "", Command::Program("edit")),
    ("Process list", "", Command::Program("top")),
    ("Wi-Fi", "", Command::WifiSettings),
    ("Screen size", "", Command::Sizes),
    ("System", "F1", Command::System),
    ("Leave desktop", "F10", Command::Leave),
];

/// What lies under a point of the screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Command(Command),
    /// The taskbar button of a window.
    Task(u64),
    /// Part of the desktop's own surfaces that does nothing.
    Nothing,
    /// A window or the wallpaper.
    Windows,
}

pub struct Scene {
    screen: Rect,
    desktop_pid: u32,
    pub wallpaper: Option<Wallpaper>,
    pub windows: WindowManager,
    pub terminals: [TerminalScreen; MAX_WINDOWS],
    pub gui: &'static mut [GuiScreen; MAX_WINDOWS],
    pub menu: Menu,
    /// Which of `SIZES` the screen size menu shows.
    pub offered: [bool; SIZES.len()],
    pub panel: bool,
    pub system: sdk::SystemInfo,
    pub processes: [sdk::ProcessInfo; PROCESS_LIST_CAPACITY],
    pub process_list_count: usize,
    /// The Wi-Fi is logged in to a network.
    pub online: bool,
    pub battery: Option<sdk::Battery>,
}
#[derive(Clone, Copy)]
pub struct Summary {
    windows: [Option<Window>; MAX_WINDOWS],
    focused: u64,
    preview: Option<Rect>,
    menu: Menu,
    panel: bool,
    processes: u64,
    process_list: u64,
    /// Used memory in MiB.
    memory: u64,
    online: bool,
    battery: Option<sdk::Battery>,
    second: u64,
}

impl Scene {
    pub fn new(
        screen: Rect,
        desktop_pid: u32,
        texts: [&'static mut Text; MAX_WINDOWS],
        gui: &'static mut [GuiScreen; MAX_WINDOWS],
    ) -> Self {
        Self {
            screen,
            desktop_pid,
            wallpaper: None,
            windows: WindowManager::new(above_bar(screen)),
            terminals: texts.map(TerminalScreen::new),
            gui,
            menu: Menu::Closed,
            offered: [true; SIZES.len()],
            panel: false,
            system: sdk::SystemInfo::EMPTY,
            processes: [sdk::ProcessInfo::EMPTY; PROCESS_LIST_CAPACITY],
            process_list_count: 0,
            online: false,
            battery: None,
        }
    }

    /// Changes the size of the screen. The wallpaper has to be replaced too.
    pub fn set_screen(&mut self, screen: Rect) {
        self.screen = screen;
        self.windows.set_area(above_bar(screen));
    }

    fn area(&self) -> Rect {
        above_bar(self.screen)
    }

    fn wide(&self) -> bool {
        self.screen.width >= WIDE_SCREEN
    }

    fn bar(&self) -> Rect {
        Rect::new(0, self.area().bottom(), self.screen.width, BAR_HEIGHT)
    }

    fn start_button(&self) -> Rect {
        Rect::new(0, self.bar().y, if self.wide() { 172 } else { 72 }, BAR_HEIGHT)
    }

    /// The button of the window at this place, counted from the left.
    fn task_button(&self, place: usize) -> Rect {
        let left = self.start_button().right() + TASK_GAP;
        let space = self.status_button().x - TASK_GAP - left;
        let width = (space / MAX_WINDOWS as i32 - TASK_GAP).min(TASK_MAX_WIDTH);
        let top = self.bar().y + (BAR_HEIGHT - TASK_HEIGHT) / 2;
        Rect::new(left + place as i32 * (width + TASK_GAP), top, width, TASK_HEIGHT)
    }

    fn status_button(&self) -> Rect {
        let width = if self.wide() { 340 } else { 184 };
        Rect::new(self.screen.width - width, self.bar().y, width, BAR_HEIGHT)
    }

    /// The offered screen sizes and their places in `SIZES`.
    fn offered_sizes(&self) -> impl Iterator<Item = (usize, (i32, i32))> + '_ {
        SIZES
            .iter()
            .copied()
            .enumerate()
            .filter(|&(index, _)| self.offered[index])
    }

    /// The entries of the main menu. The screen sizes only if there is a choice.
    fn main_menu(&self) -> impl Iterator<Item = &'static (&'static str, &'static str, Command)> + '_ {
        let sizes = self.offered.contains(&true);
        MENU.iter().filter(move |(_, _, command)| sizes || *command != Command::Sizes)
    }

    /// Returns the number of rows in a menu and their height.
    fn menu_rows(&self, menu: Menu) -> (usize, i32) {
        match menu {
            Menu::Closed => (0, 0),
            Menu::Main => (self.main_menu().count(), MENU_ROW),
            Menu::Sizes => (self.offered_sizes().count(), SIZE_ROW),
        }
    }

    fn menu_rect(&self, menu: Menu) -> Rect {
        let (count, row) = self.menu_rows(menu);
        if count == 0 {
            return Rect::EMPTY;
        }
        let height = count as i32 * row + 12;
        Rect::new(0, self.bar().y - height, MENU_WIDTH, height)
    }

    fn menu_item(&self, index: usize) -> Rect {
        let menu = self.menu_rect(self.menu);
        let (_, row) = self.menu_rows(self.menu);
        Rect::new(menu.x, menu.y + 6 + index as i32 * row, menu.width, row)
    }

    fn menu_command(&self, index: usize) -> Command {
        if self.menu == Menu::Sizes {
            let size = self.offered_sizes().nth(index).map_or(0, |(size, _)| size);
            Command::Size(size)
        } else {
            self.main_menu().nth(index).map_or(Command::Menu, |entry| entry.2)
        }
    }

    fn panel_rect(&self) -> Rect {
        let required = PANEL_LIST_Y
            + (PROCESS_LIST_CAPACITY as i32 + 1) * PANEL_ROW
            + PANEL_BOTTOM;
        let available = self.bar().y - 2 * PANEL_MARGIN;
        let height = required.min(available);
        Rect::new(
            self.screen.width - PANEL_WIDTH - PANEL_MARGIN,
            self.bar().y - height - PANEL_MARGIN,
            PANEL_WIDTH,
            height,
        )
    }

    fn panel_row(&self) -> i32 {
        let available = self.panel_rect().height - PANEL_LIST_Y - PANEL_BOTTOM;
        (available / (PROCESS_LIST_CAPACITY as i32 + 1))
            .min(PANEL_ROW)
            .max(LINE_HEIGHT)
    }

    fn panel_row_count(&self) -> i32 {
        ((self.panel_rect().height - PANEL_LIST_Y - PANEL_BOTTOM) / self.panel_row())
            .min(PROCESS_LIST_CAPACITY as i32 + 1)
    }

    fn panel_process_rect(&self, row: i32) -> Rect {
        let panel = self.panel_rect();
        Rect::new(
            panel.x + 20,
            panel.y + PANEL_LIST_Y + row * self.panel_row(),
            panel.width - 40,
            LINE_HEIGHT,
        )
    }

    /// The windows in the order of the taskbar, by their number.
    fn tasks(&self) -> impl Iterator<Item = &Window> {
        (1..=MAX_WINDOWS as u64).filter_map(|id| self.windows.window(id))
    }

    pub fn can_open(&self) -> bool {
        self.windows.windows().len() < MAX_WINDOWS
    }

    pub fn target(&self, x: i32, y: i32) -> Target {
        if self.menu_rect(self.menu).contains(x, y) {
            return (0..self.menu_rows(self.menu).0)
                .find(|index| self.menu_item(*index).contains(x, y))
                .map_or(Target::Nothing, |index| Target::Command(self.menu_command(index)));
        }
        if self.bar().contains(x, y) {
            if self.start_button().contains(x, y) {
                return Target::Command(Command::Menu);
            }
            if self.status_button().contains(x, y) {
                return Target::Command(Command::System);
            }
            return self
                .tasks()
                .enumerate()
                .find(|(place, _)| self.task_button(*place).contains(x, y))
                .map_or(Target::Nothing, |(_, window)| Target::Task(window.id));
        }
        let panel = self.panel_rect();
        if self.panel && panel.contains(x, y) {
            let close = y < panel.y + TITLE_HEIGHT && x >= panel.right() - TITLE_BUTTON;
            return if close { Target::Command(Command::System) } else { Target::Nothing };
        }
        Target::Windows
    }

    /// Gives every terminal the number of columns and rows its window shows.
    pub fn fit_terminals(&mut self) {
        for window in self.windows.windows() {
            if window.kind == WindowKind::Terminal {
                self.terminals[window.id as usize - 1].resize(window.columns(), window.rows());
            }
        }
    }

    /// Returns the part of the screen covering all text changed since last time.
    pub fn take_text_damage(&mut self) -> Rect {
        let mut damage = Rect::EMPTY;
        for window in self.windows.windows() {
            if window.kind != WindowKind::Terminal {
                continue;
            }
            let rows = self.terminals[window.id as usize - 1].take_damage();
            if let (Some((first, last)), false) = (rows, window.hidden) {
                // Reaches up to the border, to include the scroll bar.
                damage = damage.union(Rect::new(
                    window.rect.x + TEXT_X,
                    window.rect.y + TEXT_Y + first as i32 * LINE_HEIGHT,
                    window.rect.width - TEXT_X - 1,
                    (last - first + 1) as i32 * LINE_HEIGHT,
                ));
            }
        }
        damage
    }

    /// Returns the visible GUI windows whose latest frame has not been painted.
    pub fn take_gui_damage(&mut self) -> Rect {
        let mut damage = Rect::EMPTY;
        for window in self.windows.windows() {
            if window.kind.is_gui()
                && !window.hidden
                && self.gui[window.id as usize - 1].dirty
            {
                damage = damage.union(window.rect);
            }
        }
        damage
    }

    pub fn gui_painted(&mut self, damage: Rect) {
        for window in self.windows.windows() {
            if window.kind.is_gui()
                && !window.hidden
                && window.rect.intersects(damage)
            {
                self.gui[window.id as usize - 1].dirty = false;
            }
        }
    }

    pub fn refresh_processes(&mut self, page: &mut [sdk::ProcessInfo; PROCESS_LIST_CAPACITY]) {
        self.system = sdk::system_info();
        let mut wifi = sdk::WifiStatus::EMPTY;
        self.online = sdk::wifi_status(&mut wifi) == 0 && wifi.state == sdk::WIFI_STATE_CONNECTED;
        self.battery = sdk::battery();
        self.process_list_count = 0;
        let mut after = 0;
        loop {
            let count = sdk::processes_after(after, page);
            if count == 0 {
                break;
            }
            for process in &page[..count] {
                if state_name(process.state).is_some() && self.process_list_count < PROCESS_LIST_CAPACITY {
                    self.processes[self.process_list_count] = *process;
                    self.process_list_count += 1;
                }
            }
            if self.process_list_count == PROCESS_LIST_CAPACITY {
                break;
            }
            after = page[count - 1].id;
            if count < PROCESS_LIST_CAPACITY {
                break;
            }
        }
    }

    pub fn summary(&self) -> Summary {
        let mut windows = [None; MAX_WINDOWS];
        for (target, window) in windows.iter_mut().zip(self.windows.windows()) {
            *target = Some(*window);
        }
        let mut process_list = self.process_list_count as u64;
        for process in &self.processes[..self.process_list_count] {
            process_list = process_list
                .wrapping_mul(31)
                .wrapping_add(process.id)
                .wrapping_add(process.state << 32);
        }
        Summary {
            windows,
            focused: self.windows.focused().map_or(0, |window| window.id),
            preview: self.windows.preview(),
            menu: self.menu,
            panel: self.panel,
            processes: self.system.process_count,
            process_list,
            memory: self.system.memory_used_bytes >> 20,
            online: self.online,
            battery: self.battery,
            second: self.system.total_ticks / TICKS_PER_SECOND,
        }
    }

    /// Returns the part of the screen that differs between two states.
    pub fn damage(&self, old: Option<&Summary>, new: &Summary) -> Rect {
        let Some(old) = old else {
            return self.screen;
        };
        // The welcome screen is only visible without windows.
        if old.windows[0].is_none() != new.windows[0].is_none() {
            return self.screen;
        }
        let mut damage = Rect::EMPTY;
        let mut bar = (old.menu, old.panel, old.processes, old.memory, old.online, old.battery)
            != (new.menu, new.panel, new.processes, new.memory, new.online, new.battery);
        for id in 1..=MAX_WINDOWS as u64 {
            let (before, after) = (old.appearance(id), new.appearance(id));
            if before == after {
                continue;
            }
            for (window, _, _) in [before, after].into_iter().flatten() {
                if !window.hidden {
                    damage = damage.union(window.outer());
                }
            }
            let button = |state: Option<(Window, usize, bool)>| {
                state.map(|(window, _, focused)| (window.kind, window.hidden, focused))
            };
            bar |= button(before) != button(after);
        }
        if old.preview != new.preview {
            for preview in [old.preview, new.preview].into_iter().flatten() {
                damage = damage.union(preview);
            }
        }
        if old.panel != new.panel
            || new.panel && (old.second != new.second
                || old.process_list != new.process_list
                || old.processes != new.processes
                || old.memory != new.memory)
        {
            damage = damage.union(shadow_bounds(self.panel_rect()));
        }
        if old.menu != new.menu {
            let menus = [old.menu, new.menu].map(|menu| shadow_bounds(self.menu_rect(menu)));
            damage = damage.union(menus[0]).union(menus[1]);
        }
        if bar {
            damage = damage.union(self.bar());
        }
        damage.intersect(self.screen)
    }

    pub fn paint<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let region = canvas.region();
        if !self.bar().encloses(region) {
            let windows = self.windows.windows();
            // Nothing below a window that covers the whole region is visible.
            let first = windows
                .iter()
                .rposition(|window| !window.hidden && solid_part(window.rect).encloses(region));
            if first.is_none() {
                match &self.wallpaper {
                    Some(wallpaper) => wallpaper.paint(canvas),
                    None => wallpaper::sky(canvas, self.area()),
                }
                if windows.is_empty() {
                    self.paint_welcome(canvas);
                }
            }
            let focused = self.windows.focused().map_or(0, |window| window.id);
            for window in &windows[first.unwrap_or(0)..] {
                if !window.hidden && window.outer().intersects(region) {
                    self.paint_window(canvas, window, window.id == focused);
                }
            }
            if let Some(Rect { x, y, width, height }) = self.windows.preview() {
                canvas.outline(Rect::new(x + 8, y + 8, width - 16, height - 16), 2, LIME);
            }
            if self.panel && shadow_bounds(self.panel_rect()).intersects(region) {
                self.paint_panel(canvas);
            }
        }
        if self.bar().intersects(region) {
            self.paint_bar(canvas);
        }
        if shadow_bounds(self.menu_rect(self.menu)).intersects(region) {
            self.paint_menu(canvas);
        }
    }

    fn paint_welcome<S: Surface>(&self, canvas: &mut Canvas<S>) {
        logo::paint(canvas, self.area());
        let hint = logo::hint(self.area());
        canvas.label(hint.x, hint.y, 20, "Open the MantOS menu to start a program.", INK);
        canvas.label(hint.x, hint.y + 24, 20, "F2 opens a shell.", QUIET);
    }

    fn paint_window<S: Surface>(&self, canvas: &mut Canvas<S>, window: &Window, focused: bool) {
        let Rect { x, y, width, height } = window.rect;
        if window.restore.is_none() {
            // The window in front stands out with a deeper shadow.
            let strength = if focused { 190 } else { 120 };
            paint_shadow(canvas, window.rect, strength);
        }
        paint_frame(canvas, window.rect, focused);
        let icon = if focused { INK } else { QUIET };
        let note = if focused { NOTE } else { NOTE_IDLE };
        let head = y + 2;
        let back = if focused { HEAD } else { HEAD_IDLE };
        let color = if focused { LIME } else { NOTE_IDLE };
        paint_icon(canvas, x + 14, y + 11, window.kind, color, back, 16);
        let name = window_name(window);
        let pid = Label::new(format_args!("pid {}", window.pid));
        let (title, pid) = title_bar_layout(width, name.as_str(), pid.as_str());
        canvas.label(x + TITLE_TEXT_X, head, 36, title, icon);
        if let Some(pid) = pid {
            canvas.label(x + TITLE_TEXT_X + text_width(title) + 8, head, 36, pid, note);
        }
        // The middles of the three buttons.
        let close = x + width - TITLE_BUTTON / 2;
        let zoom = close - TITLE_BUTTON;
        let minimize = zoom - TITLE_BUTTON;
        canvas.rounded(Rect::new(minimize - 6, y + 23, 13, 2), 1, false, icon);
        if window.restore.is_some() {
            paint_square(canvas, Rect::new(zoom - 3, y + 12, 10, 9), icon, back);
            paint_square(canvas, Rect::new(zoom - 6, y + 15, 10, 9), icon, back);
        } else {
            paint_square(canvas, Rect::new(zoom - 6, y + 13, 13, 12), icon, back);
        }
        paint_cross(canvas, close - 5, y + 14, icon, back);

        match window.kind {
            WindowKind::Terminal => self.paint_text(canvas, window, focused),
            WindowKind::Calculator | WindowKind::Notepad | WindowKind::FileExplorer | WindowKind::Wifi => self.paint_gui(canvas, window),
        }

        if window.rect == self.area() {
            return;
        }
        // Three rows of dots, widening towards the corner.
        let grip = if focused { LIME } else { NOTE_IDLE };
        for row in 0..3 {
            for column in 2 - row..3 {
                let dot = Rect::new(x + width - 16 + 4 * column, y + height - 16 + 4 * row, 3, 3);
                canvas.rounded(dot, 1, false, grip);
            }
        }
    }

    fn paint_gui<S: Surface>(&self, canvas: &mut Canvas<S>, window: &Window) {
        let content = gui_content(window.rect);
        let region = canvas.region();
        canvas.finish();
        canvas.begin(content.intersect(region));
        let frame = self.gui[window.id as usize - 1].frame();
        let mut offset = 0usize;
        while offset < frame.len() {
            if frame.len() - offset < mantos_gui::COMMAND_SIZE {
                break;
            }
            let Some(command) = mantos_gui::decode_command(&frame[offset..]) else {
                break;
            };
            offset += mantos_gui::COMMAND_SIZE;
            let color = [
                ((command.color >> 16) & 0xff) as u8,
                ((command.color >> 8) & 0xff) as u8,
                (command.color & 0xff) as u8,
            ];
            let x = command.x + content.x;
            let y = command.y + content.y;
            match command.kind {
                sdk::DrawCommand::RECT => {
                    canvas.rect(x, y, command.width, command.height, color)
                }
                sdk::DrawCommand::PIXEL => canvas.rect(x, y, 1, 1, color),
                sdk::DrawCommand::GLYPH => {
                    canvas.character(x, y, command.width as u8, color)
                }
                sdk::DrawCommand::CLIP => {
                    canvas.set_clip(Rect::new(x, y, command.width, command.height));
                }
                mantos_gui::TEXT_COMMAND => {
                    let length = command.width.max(0) as usize;
                    if length > frame.len() - offset {
                        break;
                    }
                    let text = core::str::from_utf8(&frame[offset..offset + length]).unwrap_or("");
                    offset += length;
                    let mut column = 0i32;
                    let mut row = 0i32;
                    for character in text.chars() {
                        match character {
                            '\n' => {
                                row += 1;
                                column = 0;
                            }
                            '\r' => {}
                            '\t' => {
                                column += 8 - column % 8;
                            }
                            _ => {
                                canvas.character(
                                    x + column * mantos_gui::canvas::CHARACTER_WIDTH,
                                    y + row * mantos_gui::canvas::LINE_HEIGHT,
                                    mantos_gui::glyph_code(character),
                                    color,
                                );
                                column += 1;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        canvas.finish();
        canvas.begin(region);
    }

    fn paint_text<S: Surface>(&self, canvas: &mut Canvas<S>, window: &Window, focused: bool) {
        let terminal = &self.terminals[window.id as usize - 1];
        let (text, prompt) = if focused { (INK, LIME) } else { (QUIET, PROMPT_IDLE) };
        let left = window.rect.x + TEXT_X;
        let top = window.rect.y + TEXT_Y;
        let region = canvas.region();
        for row in 0..terminal.visible_rows() {
            let y = top + row as i32 * LINE_HEIGHT;
            if y >= region.bottom() || y + LINE_HEIGHT <= region.y {
                continue;
            }
            let line = terminal.row(row);
            if let Some((from, to)) = terminal.selected(row) {
                let (x, width) = (from as i32 * CHARACTER_WIDTH, (to - from) as i32 * CHARACTER_WIDTH);
                canvas.rect(left + x, y, width, LINE_HEIGHT, SELECTED);
            }
            let split = if line.starts_with(PROMPT) { PROMPT.len() } else { 0 };
            canvas.text(left, y, &line[..split], prompt);
            canvas.text(left + split as i32 * CHARACTER_WIDTH, y, &line[split..], text);
        }
        if let Some((first, total)) = terminal.scroll_position() {
            let height = terminal.visible_rows() as i32 * LINE_HEIGHT;
            let thumb = (height * terminal.visible_rows() as i32 / total as i32).max(16);
            let hidden = (total - terminal.visible_rows()) as i32;
            let y = top + (height - thumb) * first as i32 / hidden;
            canvas.rect(window.rect.right() - 9, y, 4, thumb, prompt);
        }
        let Some((row, column)) = terminal.cursor() else {
            return;
        };
        let x = left + column as i32 * CHARACTER_WIDTH;
        let y = top + row as i32 * LINE_HEIGHT;
        if focused {
            canvas.rect(x, y, CHARACTER_WIDTH, 14, LIME);
            canvas.character(x, y, terminal.row(row)[column], PAPER);
        } else {
            canvas.outline(Rect::new(x, y, CHARACTER_WIDTH, 14), 1, NOTE_IDLE);
        }
    }

    fn paint_bar<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let bar = self.bar();
        canvas.rect(bar.x, bar.y, bar.width, bar.height, BAR);
        canvas.rect(bar.x, bar.y, bar.width, 1, RULE);
        let mut back = BAR;
        if self.menu != Menu::Closed {
            let start = self.start_button();
            canvas.rect(start.x, start.y + 1, start.width, start.height - 1, HEAD);
            back = HEAD;
        }
        if canvas.scale == icons::SCALE {
            icons::paint(canvas, 16, bar.y + 11, icons::MARK, LIME, back);
        } else {
            logo::shape(canvas, (16, bar.y + 11), MARK, Scale::FULL, LIME);
        }
        if self.wide() {
            canvas.label(68, bar.y + 2, BAR_HEIGHT - 2, "MantOS", INK);
        }

        let focused = self.windows.focused().map_or(0, |window| window.id);
        for (place, window) in self.tasks().enumerate() {
            let button = self.task_button(place);
            let (text, icon, back) = if window.hidden {
                canvas.rounded(button, RADIUS_BUTTON, false, HIDDEN_EDGE);
                let Rect { x, y, width, height } = button;
                let inside = Rect::new(x + 1, y + 1, width - 2, height - 2);
                canvas.rounded(inside, RADIUS_BUTTON - 1, false, BAR);
                (HIDDEN, HIDDEN, BAR)
            } else if window.id == focused {
                canvas.rounded(button, RADIUS_BUTTON, false, HEAD);
                canvas.rect(button.x + 5, button.y, button.width - 10, 2, LIME);
                (INK, LIME, HEAD)
            } else {
                canvas.rounded(button, RADIUS_BUTTON, false, HEAD_IDLE);
                (QUIET, QUIET, HEAD_IDLE)
            };
            let size = self.icon_size();
            paint_icon(
                canvas,
                button.x + 10,
                button.y + (button.height - size) / 2,
                window.kind,
                icon,
                back,
                size,
            );
            let name = window_name(window);
            let start = 18 + size;
            let fits = ((button.width - start - 6) / CHARACTER_WIDTH).max(0) as usize;
            let name = name.as_str().get(..fits).unwrap_or(name.as_str());
            canvas.label(button.x + start, button.y, button.height, name, text);
        }

        self.paint_status(canvas);
    }

    fn paint_status<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let bar = self.bar();
        let y = bar.y + 2;
        let height = BAR_HEIGHT - 2;
        let color = if self.panel { LIME } else { QUIET };
        let count = self.system.process_count;
        let processes = Label::new(format_args!("{count} processes"));
        let mut right = bar.right() - 24;
        canvas.right_label(right, y, height, processes.as_str(), color);
        right -= text_width(processes.as_str()) + 16;
        if self.wide() && self.system.memory_total_bytes != 0 {
            let used = self.system.memory_used_bytes >> 20;
            let memory = Label::new(format_args!("{used} MB"));
            canvas.right_label(right, y, height, memory.as_str(), color);
            right -= text_width(memory.as_str()) + 16;
        }
        let large = self.wide();
        let size = self.icon_size();
        let middle = |height: i32| bar.y + (BAR_HEIGHT - height) / 2;
        if self.online {
            paint_icon(canvas, right - size, middle(size), WindowKind::Wifi, LIME, BAR, size);
            right -= size + 14;
        }
        if let Some(battery) = self.battery {
            let tint = if battery.percent < 20 && !battery.charging { LOW_BATTERY } else { color };
            if large {
                let percent = Label::new(format_args!("{}%", battery.percent));
                canvas.right_label(right, y, height, percent.as_str(), tint);
                right -= text_width(percent.as_str()) + 8;
            }
            let (width, tall) = if large { (35, 18) } else { (20, 12) };
            paint_battery(canvas, right - width, middle(tall), battery, tint, large);
        }
    }

    /// The size of the icons in the taskbar and the menu.
    fn icon_size(&self) -> i32 {
        if self.wide() {
            24
        } else {
            16
        }
    }

    fn paint_menu<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let area = self.menu_rect(self.menu);
        paint_shadow(canvas, area, 160);
        let Rect { x, y, width, height } = area;
        canvas.rect(x, y, width, height, EDGE);
        canvas.rect(x, y + 1, width - 1, height - 1, HEAD_IDLE);
        if self.menu == Menu::Sizes {
            for (row, (_, (columns, rows))) in self.offered_sizes().enumerate() {
                let item = self.menu_item(row);
                let current = (columns, rows) == (self.screen.width, self.screen.height);
                let color = if current { LIME } else { INK };
                let name = Label::new(format_args!("{columns} x {rows}"));
                canvas.label(item.x + 20, item.y, item.height, name.as_str(), color);
                if current {
                    canvas.right_label(item.right() - 20, item.y, item.height, "now", NOTE);
                }
            }
            return;
        }
        for (index, (name, key, command)) in self.main_menu().enumerate() {
            let item = self.menu_item(index);
            let kind = match command {
                Command::NewShell | Command::Program(_) => Some(WindowKind::Terminal),
                Command::Calculator => Some(WindowKind::Calculator),
                Command::Notepad => Some(WindowKind::Notepad),
                Command::FileExplorer => Some(WindowKind::FileExplorer),
                Command::WifiSettings => Some(WindowKind::Wifi),
                _ => None,
            };
            let available = kind.is_none() || self.can_open();
            let color = if available { INK } else { DISABLED };
            if let Some(kind) = kind {
                let icon = if available { LIME } else { DISABLED };
                let size = self.icon_size();
                let left = item.x + 28 - size / 2 - 4;
                let top = item.y + (item.height - size) / 2;
                paint_icon(canvas, left, top, kind, icon, HEAD_IDLE, size);
            }
            canvas.label(item.x + 44, item.y, item.height, name, color);
            canvas.right_label(item.right() - 20, item.y, item.height, key, NOTE);
        }
    }

    fn paint_panel<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let panel = self.panel_rect();
        let Rect { x, y, width, .. } = panel;
        paint_shadow(canvas, panel, 190);
        paint_frame(canvas, panel, true);
        canvas.label(x + 16, y + 2, 36, "System", INK);
        paint_cross(canvas, x + width - 29, y + 14, INK, HEAD);

        let count = self.system.process_count;
        let processes = Label::new(format_args!("Processes  {count}"));
        canvas.label(x + 20, y + 56, 14, processes.as_str(), INK);
        if self.system.memory_total_bytes != 0 {
            let used = self.system.memory_used_bytes >> 20;
            let total = self.system.memory_total_bytes >> 20;
            let memory = Label::new(format_args!("Memory  {used} of {total} MB"));
            canvas.right_label(x + width - 20, y + 56, 14, memory.as_str(), QUIET);
        }

        const COLUMNS: [i32; 4] = [20, 92, 224, 344];
        for (column, title) in COLUMNS.iter().zip(["PID", "Name", "State", "CPU time"]) {
            canvas.label(x + column, y + 90, 14, title, QUIET);
        }
        canvas.rect(x + 20, y + 114, width - 40, 1, RULE);

        let rows = self.panel_row_count();
        let visible = (self.process_list_count as i32).min(rows);
        let more = count > visible as u64;
        let process_rows = if more && visible == rows { rows - 1 } else { visible };
        for row in 0..process_rows {
            let process = self.processes[row as usize];
            let top = self.panel_process_rect(row).y;
            let pid = Label::new(format_args!("{}", process.id));
            let name = if process.id == u64::from(self.desktop_pid) {
                Label::new(format_args!("desktop"))
            } else {
                match self.tasks().find(|window| u64::from(window.pid) == process.id) {
                    Some(window) => window_name(window),
                    None => Label::new(format_args!("-")),
                }
            };
            let time = Label::new(format_args!("{} s", process.cpu_ticks / TICKS_PER_SECOND));
            let state = state_name(process.state).unwrap_or("");
            canvas.label(x + COLUMNS[0], top, 14, pid.as_str(), LIME);
            for (column, text) in COLUMNS[1..].iter().zip([name.as_str(), state, time.as_str()]) {
                canvas.label(x + column, top, 14, text, INK);
            }
        }
        if more {
            let row = if visible == rows { rows - 1 } else { visible };
            let remaining = count - process_rows as u64;
            let text = Label::new(format_args!("{remaining} more"));
            canvas.label(x + 20, self.panel_process_rect(row).y, 14, text.as_str(), QUIET);
        }
    }
}

impl Summary {
    /// Returns a window, its place in the order, and whether it is active.
    fn appearance(&self, id: u64) -> Option<(Window, usize, bool)> {
        self.windows
            .iter()
            .flatten()
            .enumerate()
            .find(|(_, window)| window.id == id)
            .map(|(place, window)| (*window, place, self.focused == id))
    }
}

fn above_bar(screen: Rect) -> Rect {
    Rect::new(0, 0, screen.width, screen.height - BAR_HEIGHT)
}

/// The application coordinates are local to this content rectangle.
pub fn gui_content(rect: Rect) -> Rect {
    Rect::new(
        rect.x + 8,
        rect.y + TITLE_HEIGHT + 8,
        rect.width - 16,
        rect.height - TITLE_HEIGHT - 16,
    )
}

fn state_name(state: u64) -> Option<&'static str> {
    match state {
        sdk::PROCESS_READY => Some("ready"),
        sdk::PROCESS_RUNNING => Some("running"),
        sdk::PROCESS_BLOCKED => Some("blocked"),
        _ => None,
    }
}

fn window_name(window: &Window) -> Label {
    match window.kind {
        WindowKind::Terminal => Label::new(format_args!("Shell {}", window.id)),
        WindowKind::Calculator => Label::new(format_args!("Calculator")),
        WindowKind::Notepad => Label::new(format_args!("Notepad")),
        WindowKind::FileExplorer => Label::new(format_args!("File Explorer")),
        WindowKind::Wifi => Label::new(format_args!("Wi-Fi")),
    }
}

/// Paints a line icon for a kind of window over `back`, `size` pixels wide and
/// high. Without a smooth one, its shape of 16x16 pixels is scaled.
fn paint_icon<S: Surface>(
    canvas: &mut Canvas<S>,
    x: i32,
    y: i32,
    kind: WindowKind,
    color: Color,
    back: Color,
    size: i32,
) {
    if canvas.scale == icons::SCALE {
        let small = size == 16;
        let icon = match kind {
            WindowKind::Terminal if small => icons::TERMINAL_16,
            WindowKind::Terminal => icons::TERMINAL_24,
            WindowKind::Calculator if small => icons::CALCULATOR_16,
            WindowKind::Calculator => icons::CALCULATOR_24,
            WindowKind::Notepad if small => icons::NOTEPAD_16,
            WindowKind::Notepad => icons::NOTEPAD_24,
            WindowKind::FileExplorer if small => icons::EXPLORER_16,
            WindowKind::FileExplorer => icons::EXPLORER_24,
            WindowKind::Wifi if small => icons::WIFI_16,
            WindowKind::Wifi => icons::WIFI_24,
        };
        icons::paint(canvas, x, y, icon, color, back);
        return;
    }
    let (frame, parts): (Option<Rect>, &[(i32, i32, i32, i32)]) = match kind {
        // A prompt in a screen.
        WindowKind::Terminal => (
            Some(Rect::new(0, 1, 16, 14)),
            &[(3, 5, 2, 1), (5, 6, 2, 1), (7, 7, 2, 1), (5, 8, 2, 1), (3, 9, 2, 1), (8, 11, 5, 1)],
        ),
        WindowKind::Calculator => (
            Some(Rect::new(2, 0, 12, 16)),
            &[(4, 2, 8, 3), (4, 7, 2, 2), (7, 7, 2, 2), (10, 7, 2, 2), (4, 11, 2, 2), (7, 11, 2, 2), (10, 11, 2, 2)],
        ),
        // A page with lines.
        WindowKind::Notepad => (
            Some(Rect::new(2, 0, 12, 16)),
            &[(5, 4, 6, 1), (5, 7, 6, 1), (5, 10, 4, 1)],
        ),
        WindowKind::FileExplorer => (
            Some(Rect::new(1, 3, 14, 12)),
            &[(2, 1, 5, 3), (2, 5, 12, 9), (4, 7, 8, 5)],
        ),
        WindowKind::Wifi => (
            None,
            &[(3, 2, 10, 2), (1, 4, 2, 2), (13, 4, 2, 2), (5, 7, 6, 2), (3, 9, 2, 2), (11, 9, 2, 2), (7, 12, 2, 3)],
        ),
    };
    let scaled = |value: i32| value * size / 16;
    let place = |left: i32, top: i32, width: i32, height: i32| {
        let (left, top, right, bottom) =
            (scaled(left), scaled(top), scaled(left + width), scaled(top + height));
        Rect::new(x + left, y + top, right - left, bottom - top)
    };
    if let Some(Rect { x: left, y: top, width, height }) = frame {
        canvas.outline(place(left, top, width, height), size / 12, color);
    }
    for &(left, top, width, height) in parts {
        let Rect { x, y, width, height } = place(left, top, width, height);
        canvas.rect(x, y, width, height, color);
    }
}

/// Paints a battery, filled as far as it is charged, with a bolt in it while a
/// cable supplies power. It is 35x18 pixels if `large`, else 20x12.
fn paint_battery<S: Surface>(
    canvas: &mut Canvas<S>,
    x: i32,
    y: i32,
    battery: sdk::Battery,
    color: Color,
    large: bool,
) {
    if large && canvas.scale == icons::SCALE {
        let (percent, plugged) = (battery.percent, battery.charging);
        icons::paint_battery(canvas, (x, y), percent, plugged, color, BAR);
        return;
    }
    let (width, height, edge, inset) = if large { (32, 18, 2, 3) } else { (18, 12, 1, 2) };
    canvas.outline(Rect::new(x, y, width, height), edge, color);
    canvas.rect(x + width, y + height / 4, width / 10, height / 2, color);
    let full = width - 2 * inset;
    let filled = full * i32::from(battery.percent.min(100)) / 100;
    canvas.rect(x + inset, y + inset, filled, height - 2 * inset, color);
    if !battery.charging {
        return;
    }
    // The rows of a bolt, two pixels high each, in the middle of the battery.
    let (bolt, bolt_width): (&[(i32, i32)], i32) = if large {
        (&[(5, 4), (4, 4), (2, 4), (0, 10), (4, 4), (3, 4), (2, 3)], 10)
    } else {
        (&[(2, 3), (1, 3), (0, 6), (2, 3), (1, 3)], 6)
    };
    let left = x + (width - bolt_width) / 2;
    let top = y + (height - 2 * bolt.len() as i32) / 2;
    // A dark rim sets it off from the filling.
    for (row, &(from, length)) in bolt.iter().enumerate() {
        canvas.rect(left + from - 2, top + 2 * row as i32, length + 4, 2, BAR);
    }
    for (row, &(from, length)) in bolt.iter().enumerate() {
        canvas.rect(left + from, top + 2 * row as i32, length, 2, INK);
    }
}

/// The part of a window without its rounded corners.
fn solid_part(rect: Rect) -> Rect {
    let corner = i32::from(RADIUS_FRAME);
    Rect::new(rect.x, rect.y + corner, rect.width, rect.height - 2 * corner)
}

/// Casts the shadow of `rect`, see `shadow_bounds`.
fn paint_shadow<S: Surface>(canvas: &mut Canvas<S>, rect: Rect, strength: u8) {
    let below = Rect::new(rect.x, rect.y + SHADOW_DROP, rect.width, rect.height);
    canvas.shadow(below, SHADOW_BLUR as u8, strength);
}

/// The button to fill the screen: a square with smooth corners.
fn paint_square<S: Surface>(canvas: &mut Canvas<S>, area: Rect, color: Color, back: Color) {
    let Rect { x, y, width, height } = area;
    canvas.rounded(area, 3, false, color);
    canvas.rounded(Rect::new(x + 1, y + 1, width - 2, height - 2), 2, false, back);
}

fn paint_frame<S: Surface>(canvas: &mut Canvas<S>, rect: Rect, focused: bool) {
    let Rect { x, y, width, height } = rect;
    let (edge, head) = if focused { (EDGE, HEAD) } else { (EDGE_IDLE, HEAD_IDLE) };
    canvas.rounded(rect, RADIUS_FRAME, false, edge);
    let inside = Rect::new(x + 1, y + 1, width - 2, height - 2);
    canvas.rounded(inside, RADIUS_INSIDE, false, BODY);
    let title = Rect::new(x + 1, y + 1, width - 2, TITLE_HEIGHT - 1);
    canvas.rounded(title, RADIUS_INSIDE, true, head);
    if focused {
        canvas.rect(x + 5, y, width - 10, 2, LIME);
    }
}

fn paint_cross<S: Surface>(canvas: &mut Canvas<S>, x: i32, y: i32, color: Color, back: Color) {
    if canvas.scale == icons::SCALE {
        icons::paint(canvas, x, y, icons::CROSS, color, back);
        return;
    }
    for step in 0..11 {
        canvas.rect(x + step, y + step, 2, 1, color);
        canvas.rect(x + 10 - step, y + step, 2, 1, color);
    }
}

/// Fits the title and pid before the title-bar buttons. Titles and pids are ASCII.
fn title_bar_layout<'a>(width: i32, title: &'a str, pid: &'a str) -> (&'a str, Option<&'a str>) {
    let available =
        (width.saturating_sub(TITLE_TEXT_X + 3 * TITLE_BUTTON) / CHARACTER_WIDTH).max(0) as usize;
    if title.len() + 1 + pid.len() <= available {
        (title, Some(pid))
    } else {
        let end = title.len().min(available);
        (title.get(..end).unwrap_or(""), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_manager::LAYOUTS;
    use mantos_sdk::terminal_screen::{LINES, MAX_COLUMNS};
    use std::vec;
    use std::vec::Vec;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);
    static FONT: &[u8] = include_bytes!("../../../kernel/shared/assets/spleen-8x16.dat");

    /// Draws like the kernel does, into memory.
    pub struct Picture {
        pub pixels: Vec<u32>,
    }

    impl Picture {
        fn fill(&mut self, area: Rect, color: u32) {
            for y in area.y..area.bottom() {
                let row = (y * SCREEN.width) as usize;
                self.pixels[row + area.x as usize..row + area.right() as usize].fill(color);
            }
        }
    }

    impl Surface for &mut Picture {
        fn submit(&mut self, commands: &[sdk::DrawCommand]) -> bool {
            assert!(commands.len() <= 256);
            let mut clip = SCREEN;
            for command in commands {
                let area = Rect::new(command.x, command.y, command.width, command.height);
                let radius = (command.kind >> 8 & 0xff) as i32;
                match command.kind & 0xff {
                    sdk::DrawCommand::RECT => self.fill(area.intersect(clip), command.color),
                    sdk::DrawCommand::ROUNDED => {
                        // Without the smoothing of the corners.
                        let top_only = command.kind & 1 << 16 != 0;
                        for row in 0..area.height {
                            let line = if top_only { row } else { row.min(area.height - 1 - row) };
                            let inset = (radius - line).max(0) / 2;
                            let strip = Rect::new(
                                area.x + inset,
                                area.y + row,
                                area.width - 2 * inset,
                                1,
                            );
                            self.fill(strip.intersect(clip), command.color);
                        }
                    }
                    sdk::DrawCommand::SHADOW => {
                        // Halves the brightness around the rectangle.
                        let outer = Rect::new(
                            area.x - radius,
                            area.y - radius,
                            area.width + 2 * radius,
                            area.height + 2 * radius,
                        )
                        .intersect(clip);
                        for y in outer.y..outer.bottom() {
                            for x in outer.x..outer.right() {
                                let inside = x >= area.x + radius
                                    && x < area.right() - radius
                                    && y >= area.y + radius
                                    && y < area.bottom() - radius;
                                if !inside {
                                    let pixel = &mut self.pixels[(y * SCREEN.width + x) as usize];
                                    *pixel = *pixel >> 1 & 0x7f7f7f;
                                }
                            }
                        }
                    }
                    sdk::DrawCommand::CLIP => clip = area.intersect(SCREEN),
                    sdk::DrawCommand::GLYPH => {
                        let code = command.width as usize;
                        let index = if code < 0xa0 { code - 0x20 } else { code - 0xa0 + 96 } * 16;
                        for (y, bits) in FONT[index..index + 16].iter().enumerate() {
                            for x in (0..8).filter(|x| bits & (0x80 >> x) != 0) {
                                let dot = Rect::new(command.x + x, command.y + y as i32, 1, 1);
                                self.fill(dot.intersect(clip), command.color);
                            }
                        }
                    }
                    _ => return false,
                }
            }
            true
        }

        fn image(&mut self, image: &sdk::Image, pixels: &[u8], palette: &[u32; 256]) -> bool {
            let area = Rect::new(image.x, image.y, image.width, image.height);
            assert!(SCREEN.encloses(area) && !area.is_empty());
            for y in 0..area.height {
                for x in 0..area.width {
                    let color = palette[usize::from(pixels[(y * image.stride as i32 + x) as usize])];
                    self.pixels[((area.y + y) * SCREEN.width + area.x + x) as usize] = color;
                }
            }
            true
        }
    }

    fn text() -> &'static mut Text {
        std::vec![[0; MAX_COLUMNS]; LINES].leak().try_into().unwrap()
    }

    fn scene() -> std::boxed::Box<Scene> {
        let texts = core::array::from_fn(|_| text());
        let gui = std::boxed::Box::leak(std::boxed::Box::new([
            GuiScreen::new(),
            GuiScreen::new(),
            GuiScreen::new(),
            GuiScreen::new(),
        ]));
        std::boxed::Box::new(Scene::new(SCREEN, 3, texts, gui))
    }

    pub fn picture() -> Picture {
        Picture { pixels: vec![0; (SCREEN.width * SCREEN.height) as usize] }
    }

    pub fn paint(scene: &Scene, picture: &mut Picture, region: Rect) {
        let info = sdk::GraphicsInfo {
            width: SCREEN.width as u32,
            height: SCREEN.height as u32,
            red_mask: 0xff0000,
            red_shift: 16,
            green_mask: 0xff00,
            green_shift: 8,
            blue_mask: 0xff,
            ..sdk::GraphicsInfo::EMPTY
        };
        let mut canvas = Canvas::new(info, picture);
        canvas.begin(region);
        scene.paint(&mut canvas);
        assert!(canvas.finish());
    }

    /// Paints only what changed and checks that nothing was missed.
    fn check(scene: &mut Scene, picture: &mut Picture, old: &mut Option<Summary>, step: &str) -> Rect {
        scene.fit_terminals();
        let summary = scene.summary();
        let damage = scene
            .damage(old.as_ref(), &summary)
            .union(scene.take_text_damage())
            .union(scene.take_gui_damage());
        *old = Some(summary);
        if !damage.is_empty() {
            paint(scene, picture, damage);
            scene.gui_painted(damage);
        }
        let mut complete = self::picture();
        paint(scene, &mut complete, SCREEN);
        let wrong = picture.pixels.iter().zip(&complete.pixels).position(|(a, b)| a != b);
        let wrong = wrong.map(|index| (index as i32 % SCREEN.width, index as i32 / SCREEN.width));
        assert_eq!(wrong, None, "after {step}, painted {damage:?}");
        damage
    }

    /// The review scene of the Nightfall design at 1280x800: windows by percent
    /// of the work area, the shell in front.
    fn reference_scene() -> std::boxed::Box<Scene> {
        let mut scene = scene();
        scene.set_screen(Rect::new(0, 0, 1280, 800));
        let area = scene.area();
        let percent = |x: i32, y: i32, width: i32, height: i32| {
            let (w, h) = (area.width, area.height);
            Rect::new(x * w / 100, y * h / 100, width * w / 100, height * h / 100)
        };
        assert!(scene.windows.open_gui_kind(1, 4, WindowKind::Notepad));
        assert!(scene.windows.open_gui_kind(2, 5, WindowKind::Calculator));
        assert!(scene.windows.open(3, 6));
        scene.windows.set_rect(1, percent(1, 1, 58, 65));
        scene.windows.set_rect(2, percent(67, 2, 32, 96));
        scene.windows.set_rect(3, percent(10, 57, 54, 43));
        scene.terminals[2].write(b"msh> ls\nbin/  www/  wallpapers/\nmsh> ");
        scene.system = sdk::SystemInfo {
            process_count: 9,
            memory_used_bytes: 42 << 20,
            memory_total_bytes: 481 << 20,
            ..sdk::SystemInfo::EMPTY
        };
        scene.online = true;
        scene.battery = Some(sdk::Battery { percent: 87, charging: true });
        scene.fit_terminals();
        scene
    }

    #[test]
    fn the_reference_scene_fits_and_repaints_completely() {
        let mut scene = reference_scene();
        let area = scene.area();
        for window in scene.windows.windows() {
            assert!(area.encloses(window.rect), "{window:?}");
            if window.kind.is_gui() {
                assert!(window.rect.width >= 384 && window.rect.height >= 480);
            }
        }
        let mut picture = picture();
        let mut old = None;
        check(&mut scene, &mut picture, &mut old, "reference");
        // Local changes repaint only part of the screen.
        let screen = Rect::new(0, 0, 1280, 800);
        scene.windows.focus(1);
        // Raising reorders all windows, whose shadows reach to the screen's edges.
        check(&mut scene, &mut picture, &mut old, "raise notepad");
        let mut local = |scene: &mut Scene, step| {
            let damage = check(scene, &mut picture, &mut old, step);
            assert!(damage.width * damage.height < screen.width * screen.height, "{step}: {damage:?}");
        };
        scene.windows.hide(3);
        local(&mut scene, "minimize shell");
        scene.windows.set_rect(2, Rect::new(700, 20, 420, 600));
        local(&mut scene, "move calculator");
        // A new frame of the calculator.
        let mut encoded = [0; mantos_gui::MAX_FRAME_SIZE];
        let frame = [sdk::DrawCommand::rect(0, 0, 40, 40, 0x123456)];
        let length = mantos_gui::encode_frame(&frame, &mut encoded).unwrap();
        for &byte in &encoded[..length] {
            scene.gui[1].push(byte);
        }
        local(&mut scene, "application content");
        let title = scene.windows.window(1).unwrap().rect;
        scene.windows.press(title.x + 60, title.y + 10);
        scene.windows.drag_to(title.x + 100, title.y + 40);
        scene.windows.release();
        local(&mut scene, "drag notepad");
        let corner = scene.windows.window(1).unwrap().rect;
        scene.windows.press(corner.right() - 8, corner.bottom() - 8);
        scene.windows.drag_to(corner.right() - 80, corner.bottom() - 8);
        scene.windows.release();
        local(&mut scene, "resize notepad");
        scene.menu = Menu::Main;
        local(&mut scene, "menu");
        scene.windows.zoom(2);
        check(&mut scene, &mut picture, &mut old, "maximize calculator");
    }

    #[test]
    fn painting_only_the_damage_equals_painting_everything() {
        let mut scene = scene();
        let pixels = (0..SCREEN.width * SCREEN.height).map(|index| (index % 251) as u8);
        scene.wallpaper = Some(Wallpaper {
            scale: 1,
            pixels: pixels.collect::<Vec<u8>>().leak(),
            width: SCREEN.width as usize,
            palette: core::array::from_fn(|index| index as u32 * 0x010203),
        });
        let mut picture = picture();
        let mut old = None;
        assert_eq!(check(&mut scene, &mut picture, &mut old, "start"), SCREEN);
        assert_eq!(check(&mut scene, &mut picture, &mut old, "no change"), Rect::EMPTY);
        scene.battery = Some(sdk::Battery { percent: 42, charging: false });
        check(&mut scene, &mut picture, &mut old, "battery");
        scene.battery = Some(sdk::Battery { percent: 12, charging: true });
        check(&mut scene, &mut picture, &mut old, "low charging battery");

        for id in 1..=4 {
            assert!(scene.windows.open(id, 3 + id as u32));
            scene.terminals[id as usize - 1].write(b"msh> ls\nbin/\nmsh> ");
            check(&mut scene, &mut picture, &mut old, "open");
        }
        // Text in a covered window must not draw over the windows above it.
        scene.terminals[0].write(&[b'W'; 1500]);
        check(&mut scene, &mut picture, &mut old, "text below");
        scene.terminals[3].write(b"help");
        let damage = check(&mut scene, &mut picture, &mut old, "text on top");
        assert_eq!(damage.height, LINE_HEIGHT);

        scene.terminals[3].write(&[b'\n'; 90]);
        check(&mut scene, &mut picture, &mut old, "scroll");
        for lines in [1, 60, -30, isize::MIN] {
            scene.terminals[3].scroll(lines);
            check(&mut scene, &mut picture, &mut old, "scroll back");
            scene.terminals[3].write(b"x\ny");
            check(&mut scene, &mut picture, &mut old, "text while scrolled back");
        }

        scene.terminals[3].scroll(5);
        for (row, column) in [(3, 7), (3, 12), (9, 2), (5, 80), (0, 0), (3, 7)] {
            if column == 7 {
                scene.terminals[3].select(row, column);
            } else {
                scene.terminals[3].extend_selection(row, column);
            }
            check(&mut scene, &mut picture, &mut old, "select");
        }
        scene.terminals[3].extend_selection(6, 0);
        scene.terminals[3].scroll_to_end();
        check(&mut scene, &mut picture, &mut old, "scroll a selection");
        scene.terminals[3].deselect();
        check(&mut scene, &mut picture, &mut old, "deselect");
        scene.terminals[0].select(0, 3);
        scene.terminals[0].extend_selection(20, 9);
        check(&mut scene, &mut picture, &mut old, "select below");

        let first = scene.windows.window(1).unwrap().rect;
        scene.windows.press(first.x + 50, first.y + 10);
        check(&mut scene, &mut picture, &mut old, "raise");
        for (x, y) in [(400, 300), (403, 305), (1000, 700), (1919, 500), (900, 20), (900, 0)] {
            scene.windows.drag_to(x, y);
            check(&mut scene, &mut picture, &mut old, "drag");
        }
        scene.windows.release();
        check(&mut scene, &mut picture, &mut old, "snap");
        scene.windows.zoom(1);
        check(&mut scene, &mut picture, &mut old, "restore");
        for layout in LAYOUTS {
            scene.windows.arrange(layout);
            check(&mut scene, &mut picture, &mut old, "arrange");
        }
        scene.windows.hide(2);
        check(&mut scene, &mut picture, &mut old, "hide");
        scene.terminals[1].write(b"hidden");
        assert_eq!(check(&mut scene, &mut picture, &mut old, "hidden text"), Rect::EMPTY);
        scene.windows.focus(2);
        check(&mut scene, &mut picture, &mut old, "show");
        for menu in [Menu::Main, Menu::Sizes, Menu::Main] {
            scene.menu = menu;
            check(&mut scene, &mut picture, &mut old, "menu");
        }
        scene.panel = true;
        scene.menu = Menu::Closed;
        check(&mut scene, &mut picture, &mut old, "panel");
        scene.system = sdk::SystemInfo {
            process_count: 5,
            total_ticks: 500,
            ..sdk::SystemInfo::EMPTY
        };
        scene.process_list_count = 1;
        scene.processes[0] =
            sdk::ProcessInfo { id: 3, state: sdk::PROCESS_RUNNING, memory_bytes: 0, cpu_ticks: 450 };
        check(&mut scene, &mut picture, &mut old, "processes");
        scene.online = true;
        scene.system.memory_used_bytes = 40 << 20;
        scene.system.memory_total_bytes = 481 << 20;
        check(&mut scene, &mut picture, &mut old, "status");
        for id in 1..=4 {
            scene.windows.close(id);
            check(&mut scene, &mut picture, &mut old, "close");
        }
    }

    #[test]
    fn clicks_find_what_is_visible() {
        let mut scene = scene();
        let new_shell = Target::Command(Command::NewShell);
        // Nothing on the empty desktop or the empty taskbar starts a program.
        for (x, y) in [(200, 600), (1000, 500)] {
            assert_eq!(scene.target(x, y), Target::Windows);
        }
        for x in [200, 260, 1530] {
            assert_eq!(scene.target(x, 1050), Target::Nothing);
        }
        assert_eq!(scene.target(20, 1050), Target::Command(Command::Menu));
        assert_eq!(scene.target(1900, 1050), Target::Command(Command::System));
        for id in [4, 2] {
            scene.windows.open(id, 9);
        }
        // The first task follows the menu button, in the order of the numbers.
        assert_eq!(scene.target(178, 1030), Target::Task(2));
        assert_eq!(scene.target(357, 1073), Target::Task(2));
        assert_eq!(scene.target(360, 1050), Target::Nothing);
        assert_eq!(scene.target(370, 1050), Target::Task(4));
        assert_eq!(scene.target(560, 1050), Target::Nothing);
        scene.windows.close(2);
        assert_eq!(scene.target(200, 1050), Target::Task(4));
        scene.windows.hide(4);
        assert_eq!(scene.target(200, 1050), Target::Task(4));
        scene.windows.open(2, 9);

        assert_eq!(scene.target(50, 1000), Target::Windows);
        scene.menu = Menu::Main;
        assert_eq!(scene.target(50, 1000), Target::Command(Command::Leave));
        assert_eq!(scene.target(50, 600), new_shell);
        assert_eq!(scene.target(50, 640), Target::Command(Command::Calculator));
        assert_eq!(scene.target(50, 680), Target::Command(Command::Notepad));
        assert_eq!(scene.target(50, 730), Target::Command(Command::FileExplorer));
        assert_eq!(scene.target(50, 770), Target::Command(Command::Program("edit")));
        assert_eq!(scene.target(50, 820), Target::Command(Command::Program("top")));
        assert_eq!(scene.target(50, 860), Target::Command(Command::WifiSettings));
        assert_eq!(scene.target(50, 900), Target::Command(Command::Sizes));
        assert_eq!(scene.target(50, 950), Target::Command(Command::System));
        assert_eq!(scene.target(50, 560), Target::Windows);
        scene.menu = Menu::Sizes;
        assert_eq!(scene.target(50, 1000), Target::Command(Command::Size(SIZES.len() - 1)));
        assert_eq!(scene.target(50, 604), Target::Command(Command::Size(0)));
        assert_eq!(scene.target(50, 570), Target::Windows);
        assert_eq!(scene.target(1870, 660), Target::Windows);
        // Sizes that do not fit are left out.
        scene.offered = SIZES.map(|(width, height)| width * 10 == height * 16);
        assert_eq!(scene.target(50, 1000), Target::Command(Command::Size(11)));
        assert_eq!(scene.target(50, 850), Target::Command(Command::Size(2)));
        assert_eq!(scene.target(50, 820), Target::Windows);
        // Without a choice of sizes, as on the tablet, the menu offers none.
        scene.offered = [false; SIZES.len()];
        scene.menu = Menu::Main;
        assert_eq!(scene.target(50, 900), Target::Command(Command::WifiSettings));
        assert_eq!(scene.target(50, 950), Target::Command(Command::System));
        scene.menu = Menu::Sizes;
        scene.offered = [true; SIZES.len()];
        scene.panel = true;
        let panel = scene.panel_rect();
        assert_eq!(scene.target(panel.right() - 30, panel.y + 10), Target::Command(Command::System));
        assert_eq!(scene.target(1800, 800), Target::Nothing);
    }

    #[test]
    fn paints_application_frames_in_content_coordinates() {
        let mut scene = scene();
        assert!(scene.windows.open_gui(1, 21));
        let content = gui_content(scene.windows.window(1).unwrap().rect);
        let commands = [sdk::DrawCommand::rect(0, 0, 12, 12, 0x123456)];
        let mut encoded = [0; mantos_gui::MAX_FRAME_SIZE];
        let length = mantos_gui::encode_frame(&commands, &mut encoded).unwrap();
        for &byte in &encoded[..length] {
            scene.gui[0].push(byte);
        }
        let mut picture = picture();
        paint(&scene, &mut picture, content);
        let index = ((content.y + 1) * SCREEN.width + content.x + 1) as usize;
        assert_eq!(picture.pixels[index], 0x123456);
    }

    #[test]
    fn application_clips_are_enforced() {
        let mut scene = scene();
        assert!(scene.windows.open_gui(1, 21));
        let content = gui_content(scene.windows.window(1).unwrap().rect);
        let commands = [
            sdk::DrawCommand::rect(0, 0, 12, 12, 0x123456),
            sdk::DrawCommand::clip(4, 4, 4, 4),
            sdk::DrawCommand::rect(0, 0, 12, 12, 0x654321),
            sdk::DrawCommand::pixel(6, 6, 0xabcdef),
        ];
        let mut encoded = [0; mantos_gui::MAX_FRAME_SIZE];
        let length = mantos_gui::encode_frame(&commands, &mut encoded).unwrap();
        for &byte in &encoded[..length] {
            scene.gui[0].push(byte);
        }
        let mut picture = picture();
        paint(&scene, &mut picture, content);
        let pixel = |x: i32, y: i32| {
            picture.pixels[((content.y + y) * SCREEN.width + content.x + x) as usize]
        };
        assert_eq!(pixel(1, 1), 0x123456);
        assert_eq!(pixel(5, 5), 0x654321);
        assert_eq!(pixel(6, 6), 0xabcdef);
        assert_eq!(pixel(10, 10), 0x123456);
    }

    #[test]
    fn utf8_text_runs_are_expanded_into_clipped_glyphs() {
        let mut scene = scene();
        assert!(scene.windows.open_gui_kind(1, 21, WindowKind::Notepad));
        let content = gui_content(scene.windows.window(1).unwrap().rect);
        let mut storage = [0u8; 256];
        let length = {
            let mut writer = mantos_gui::FrameWriter::new(&mut storage);
            assert!(writer.text(0, 0, "A\u{e4}\nB", 0x123456));
            writer.finish().unwrap()
        };
        for &byte in &storage[..length] {
            scene.gui[0].push(byte);
        }
        let mut picture = picture();
        paint(&scene, &mut picture, content);
        let has_ink = |column: i32, row: i32| {
            (0..8).any(|x| (0..16).any(|y| {
                picture.pixels[((content.y + row * 16 + y) * SCREEN.width
                    + content.x + column * 8 + x) as usize] == 0x123456
            }))
        };
        assert!(has_ink(0, 0));
        assert!(has_ink(1, 0));
        assert!(has_ink(0, 1));
    }

    #[test]
    fn panel_fits_all_process_rows_on_the_smallest_screen() {
        let mut scene = scene();
        scene.set_screen(Rect::new(0, 0, 800, 600));
        scene.system.process_count = 20;
        scene.process_list_count = PROCESS_LIST_CAPACITY;
        let panel = scene.panel_rect();
        assert!(scene.area().encloses(panel));
        assert!(panel.bottom() <= scene.bar().y);
        assert_eq!(scene.panel_row_count(), PROCESS_LIST_CAPACITY as i32 + 1);
        for row in 0..scene.panel_row_count() {
            assert!(panel.encloses(scene.panel_process_rect(row)));
        }
    }

    #[test]
    fn opening_windows_depends_on_terminals_not_processes() {
        let mut scene = scene();
        scene.system.process_count = u64::MAX;
        assert!(scene.can_open());
        for id in 1..=MAX_WINDOWS as u64 {
            assert!(scene.windows.open(id, id as u32));
        }
        assert!(!scene.can_open());
    }

    #[derive(Default)]
    struct TitleGlyphs(Vec<(i32, i32, u32, u32)>);

    impl Surface for &mut TitleGlyphs {
        fn submit(&mut self, commands: &[sdk::DrawCommand]) -> bool {
            self.0.extend(commands.iter().filter(|command| {
                command.kind == sdk::DrawCommand::GLYPH && command.y < TITLE_HEIGHT
            }).map(|command| (command.x, command.y, command.width as u32, command.color)));
            true
        }

        fn image(&mut self, _: &sdk::Image, _: &[u8], _: &[u32; 256]) -> bool {
            true
        }
    }

    #[test]
    fn title_bar_text_never_overlaps() {
        let mut scene = scene();
        let rgb = |color: Color| {
            (u32::from(color[0]) << 16) | (u32::from(color[1]) << 8) | u32::from(color[2])
        };
        for width in crate::session_manager::GUI_MIN_WIDTH..=2560 {
            for kind in [WindowKind::Terminal, WindowKind::Calculator, WindowKind::Notepad, WindowKind::FileExplorer, WindowKind::Wifi] {
                for pid in [1, 99999, u32::MAX] {
                    let window = Window {
                        id: 1,
                        pid,
                        kind,
                        rect: Rect::new(0, 0, width, TITLE_HEIGHT),
                        restore: None,
                        hidden: false,
                    };
                    let mut glyphs = TitleGlyphs::default();
                    let info = sdk::GraphicsInfo {
                        width: width as u32,
                        height: TITLE_HEIGHT as u32,
                        red_mask: 0xff0000,
                        red_shift: 16,
                        green_mask: 0xff00,
                        green_shift: 8,
                        blue_mask: 0xff,
                        ..sdk::GraphicsInfo::EMPTY
                    };
                    let mut canvas = Canvas::new(info, &mut glyphs);
                    canvas.begin(window.rect);
                    scene.paint_window(&mut canvas, &window, true);
                    assert!(canvas.finish());
                    let title = glyphs.0.iter().filter(|glyph| glyph.3 == rgb(INK))
                        .collect::<Vec<_>>();
                    let pid_labels = glyphs.0.iter().filter(|glyph| glyph.3 == rgb(NOTE))
                        .collect::<Vec<_>>();
                    for title_glyph in &title {
                        for pid_glyph in &pid_labels {
                            assert!(title_glyph.0 != pid_glyph.0,
                                "{kind:?} {width} {pid}: {title_glyph:?} {pid_glyph:?}");
                        }
                    }
                    let buttons = Rect::new(width - 112, 0, 112, TITLE_HEIGHT);
                    assert!(title.iter().chain(&pid_labels).all(|glyph| {
                        !buttons.contains(glyph.0, glyph.1)
                    }), "{kind:?} {width} {pid}");
                }
            }
        }
        assert_eq!(
            title_bar_layout(384, "Calculator", "pid 4294967295").1,
            Some("pid 4294967295")
        );
        let (title, pid) = title_bar_layout(200, "Calculator", "pid 4294967295");
        assert_eq!(pid, None);
        assert!(title.len() < "Calculator".len());
    }

    #[test]
    fn nothing_overlaps_at_any_screen_size() {
        for (width, height) in SIZES.into_iter().chain([(800, 600)]) {
            let mut scene = scene();
            let screen = Rect::new(0, 0, width, height);
            scene.set_screen(screen);
            scene.system.process_count = 13;
            let status = "13 processes";
            let status_rect = Rect::new(
                scene.bar().right() - 24 - text_width(status),
                scene.bar().y,
                text_width(status),
                BAR_HEIGHT,
            );
            assert!(scene.status_button().encloses(status_rect));
            let mut parts = std::vec![scene.start_button()];
            parts.extend((0..MAX_WINDOWS).map(|place| scene.task_button(place)));
            parts.push(scene.status_button());
            assert!(parts.iter().all(|part| scene.bar().encloses(*part)));
            for pair in parts.windows(2) {
                assert!(pair[0].right() < pair[1].x, "{width}x{height}: {pair:?}");
            }
            // Room for the icon and the longest name.
            assert!(scene.task_button(0).width >= 18 + scene.icon_size() + text_width("Calculator") + 6);
            let hint = logo::hint(scene.area());
            assert!(scene.area().encloses(hint) && scene.area().encloses(scene.panel_rect()));
            for menu in [Menu::Main, Menu::Sizes] {
                assert!(scene.area().encloses(scene.menu_rect(menu)));
            }
        }
    }
}
