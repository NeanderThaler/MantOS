use mantos_gui::{
    encode_frame, Canvas, FrameWriter, Input, InputDecoder, Key, KeyDecoder, Rect, COMMAND_SIZE,
    FRAME_HEADER_SIZE, LARGE_FRAME_SIZE, MAX_FRAME_SIZE,
};
use mantos_sdk as sdk;

use mantos_wifi::model::{
    format_details, UiState, PASSWORD_CAPACITY, VISIBLE_ROWS,
};
#[cfg(target_arch = "arm")]
use mantos_wifi::model::{Network, MAX_NETWORKS};

const DEFAULT_WIDTH: i32 = 640;
const DEFAULT_HEIGHT: i32 = 466;
const MARGIN: i32 = 10;
const TITLE_Y: i32 = 10;
const STATUS_Y: i32 = 44;
const LIST_HEADER_Y: i32 = 72;
const LIST_Y: i32 = 92;
const ROW_HEIGHT: i32 = 30;
const BOTTOM_SPACE: i32 = 122;
const IO_CHUNK: usize = 1024;
const POLL_INTERVAL_TICKS: u64 = 25;
const MAX_CANVAS_COMMANDS: usize = 1024;

const BACKGROUND: [u8; 3] = [0x07, 0x11, 0x0f];
const SURFACE: [u8; 3] = [0x0d, 0x25, 0x1e];
const SELECTED: [u8; 3] = [0x17, 0x45, 0x34];
const BUTTON: [u8; 3] = [0x17, 0x45, 0x34];
const BUTTON_ACTIVE: [u8; 3] = [0x2b, 0x63, 0x49];
const INK: [u8; 3] = [0xf1, 0xf7, 0xee];
const QUIET: [u8; 3] = [0xa4, 0xb8, 0xaf];
const LIME: [u8; 3] = [0xbc, 0xfa, 0x73];
const ERROR: [u8; 3] = [0xff, 0x9d, 0x8a];

static mut CANVAS: Canvas<MAX_CANVAS_COMMANDS> = Canvas::with_capacity();
static mut FRAME: [u8; LARGE_FRAME_SIZE] = [0; LARGE_FRAME_SIZE];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Control {
    Scan,
    Connect,
    Password,
    Network(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Scan,
    Connect,
}

pub struct App {
    state: UiState,
    width: i32,
    height: i32,
    mouse_x: i16,
    mouse_y: i16,
    left: bool,
    pressed: Option<Control>,
    keys: KeyDecoder,
    password_focus: bool,
    dirty: bool,
    next_poll: u64,
}

impl App {
    fn new() -> Self {
        Self {
            state: UiState::new(),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            mouse_x: -1,
            mouse_y: -1,
            left: false,
            pressed: None,
            keys: KeyDecoder::new(),
            password_focus: false,
            dirty: true,
            next_poll: 0,
        }
    }

    fn scan_rect(&self) -> Rect {
        Rect::new(self.width - MARGIN - 112, 8, 112, 28)
    }

    fn password_rect(&self) -> Rect {
        Rect::new(MARGIN, self.height - 92, self.width - 2 * MARGIN, 32)
    }

    fn connect_rect(&self) -> Rect {
        Rect::new(MARGIN, self.height - 44, self.width - 2 * MARGIN, 32)
    }

    fn network_rect(&self, slot: usize) -> Rect {
        Rect::new(
            MARGIN,
            LIST_Y + slot as i32 * ROW_HEIGHT,
            self.width - 2 * MARGIN,
            ROW_HEIGHT - 2,
        )
    }

    fn visible_rows(&self) -> usize {
        let available = self.height - LIST_Y - BOTTOM_SPACE;
        if available <= 0 {
            0
        } else {
            core::cmp::min((available / ROW_HEIGHT) as usize, VISIBLE_ROWS)
        }
    }

    fn update_layout(&mut self) {
        if self.state.set_visible_rows(self.visible_rows()) {
            self.dirty = true;
        }
    }

    fn control_at(&self, x: i16, y: i16) -> Option<Control> {
        let point = (i32::from(x), i32::from(y));
        if self.scan_rect().contains(point.0, point.1) {
            return Some(Control::Scan);
        }
        if self.connect_rect().contains(point.0, point.1) {
            return Some(Control::Connect);
        }
        if self.password_rect().contains(point.0, point.1) {
            return Some(Control::Password);
        }
        let rows = self.visible_rows();
        for slot in 0..rows {
            if self.network_rect(slot).contains(point.0, point.1) {
                let index = self.state.scroll() + slot;
                if index < self.state.network_count() {
                    return Some(Control::Network(index));
                }
            }
        }
        None
    }

    fn mouse(&mut self, x: i16, y: i16, buttons: u8) -> Option<Action> {
        let left = buttons & 1 != 0;
        let mut action = None;
        if left && !self.left {
            self.pressed = self.control_at(x, y);
            if self.pressed == Some(Control::Password) {
                self.password_focus = true;
                self.dirty = true;
            }
        } else if !left && self.left {
            if let Some(pressed) = self.pressed.take() {
                if self.control_at(x, y) == Some(pressed) {
                    match pressed {
                        Control::Scan => action = Some(Action::Scan),
                        Control::Connect => action = Some(Action::Connect),
                        Control::Password => {
                            self.password_focus = true;
                            self.dirty = true;
                        }
                        Control::Network(index) => {
                            self.state.select(index);
                            self.password_focus = true;
                            self.dirty = true;
                        }
                    }
                }
            }
        }
        self.mouse_x = x;
        self.mouse_y = y;
        self.left = left;
        action
    }

    fn key(&mut self, scancode: u8) -> Option<Action> {
        let event = self.keys.push(scancode)?;
        if !event.pressed || event.control || event.alt {
            return None;
        }
        if event.key == Key::Tab {
            self.password_focus = !self.password_focus;
            self.dirty = true;
            return None;
        }
        if event.key == Key::F(5) {
            return Some(Action::Scan);
        }
        if self.password_focus {
            match event.key {
                Key::Enter => return Some(Action::Connect),
                Key::Escape => {
                    self.password_focus = false;
                    self.dirty = true;
                    return None;
                }
                Key::Up | Key::Down => {
                    let delta = if event.key == Key::Up { -1 } else { 1 };
                    self.state.move_selection(delta);
                    self.dirty = true;
                    return None;
                }
                key => {
                    if self.state.edit_password(key) {
                        self.dirty = true;
                    }
                    return None;
                }
            }
        }
        match event.key {
            Key::Up => {
                self.state.move_selection(-1);
                self.dirty = true;
            }
            Key::Down => {
                self.state.move_selection(1);
                self.dirty = true;
            }
            Key::Enter => return Some(Action::Connect),
            Key::Char(' ') => {
                self.password_focus = true;
                self.dirty = true;
            }
            _ => {}
        }
        None
    }

    fn handle(&mut self, input: Input) -> Option<Action> {
        match input {
            Input::Mouse { x, y, buttons } => self.mouse(x, y, buttons),
            Input::Key(scancode) => self.key(scancode),
            Input::Resize { width, height } => {
                self.width = i32::from(width).max(1);
                self.height = i32::from(height).max(1);
                self.update_layout();
                self.dirty = true;
                None
            }
            Input::Focus(_) => {
                self.dirty = true;
                None
            }
            Input::Wheel(steps) => {
                self.state.move_selection(-i32::from(steps));
                self.dirty = true;
                None
            }
        }
    }

    fn perform(&mut self, action: Action) {
        #[cfg(not(target_arch = "arm"))]
        {
            let _ = action;
            self.state.set_message("Wi-Fi is available only on the Galaxy Tab");
            self.dirty = true;
            return;
        }
        #[cfg(target_arch = "arm")]
        match action {
            Action::Scan => {
                if sdk::wifi_scan() == 0 {
                    self.state.set_message("Scan started");
                } else {
                    self.state.set_message("Wi-Fi scan failed");
                }
                self.dirty = true;
            }
            Action::Connect => self.connect(),
        }
    }

    #[cfg(target_arch = "arm")]
    fn connect(&mut self) {
        if let Err(error) = self.state.validate_connection() {
            self.state.set_message(error.message());
            self.dirty = true;
            return;
        }
        let network = self.state.selected_network().copied().unwrap();
        let password = self.state.password().as_bytes();
        let mut credentials: sdk::WifiCredentials = unsafe { core::mem::zeroed() };
        credentials.ssid = network.ssid;
        credentials.ssid_length = core::cmp::min(network.ssid_length as usize, 32) as u8;
        credentials.password[..password.len()].copy_from_slice(password);
        credentials.password_length = password.len() as u8;
        credentials.security = network.security;
        let result = sdk::wifi_connect(&credentials);
        credentials.password.fill(0);
        if result == 0 {
            self.state.clear_password();
            self.state.set_message("Connecting...");
        } else {
            self.state.set_message("Connection request failed");
        }
        self.dirty = true;
    }

    fn poll(&mut self) -> bool {
        #[cfg(not(target_arch = "arm"))]
        {
            self.state.apply_status(sdk::WIFI_STATE_UNAVAILABLE, 0, u32::MAX);
            self.state.set_message("Wi-Fi is available only on the Galaxy Tab");
            return false;
        }
        #[cfg(target_arch = "arm")]
        {
        let mut changed = false;
        let mut status: sdk::WifiStatus = unsafe { core::mem::zeroed() };
        if sdk::wifi_status(&mut status) == 0 {
            let old_state = self.state.state();
            let old_error = self.state.error();
            let old_active = self.state.active();
            if self
                .state
                .apply_status(status.state, status.error, status.active)
            {
                changed = true;
                if old_state != self.state.state()
                    || old_error != self.state.error()
                    || old_active != self.state.active()
                {
                    self.update_status_message();
                }
            }
        }

        let mut raw: [sdk::WifiNetwork; MAX_NETWORKS] = unsafe { core::mem::zeroed() };
        let count = sdk::wifi_networks(&mut raw);
        if count >= 0 {
            let count = core::cmp::min(count as usize, MAX_NETWORKS);
            let mut networks = [Network::new(); MAX_NETWORKS];
            for (destination, source) in networks.iter_mut().zip(raw.iter()).take(count) {
                *destination = Network {
                    ssid: source.ssid,
                    bssid: source.bssid,
                    ssid_length: source.ssid_length,
                    channel: source.channel,
                    rssi: source.rssi,
                    security: source.security,
                };
            }
            changed |= self.state.replace_networks(&networks[..count]);
        }
        changed
        }
    }

    #[cfg(target_arch = "arm")]
    fn update_status_message(&mut self) {
        let message = match self.state.state() {
            mantos_wifi::model::ConnectionState::Idle => "Wi-Fi idle",
            mantos_wifi::model::ConnectionState::Scanning => "Scanning for networks...",
            mantos_wifi::model::ConnectionState::Connecting => "Connecting...",
            mantos_wifi::model::ConnectionState::Connected => "Connected",
            mantos_wifi::model::ConnectionState::Error => "Wi-Fi connection error",
            mantos_wifi::model::ConnectionState::Unavailable => "Wi-Fi unavailable",
        };
        self.state.set_message(message);
    }

    fn draw(&mut self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>) -> bool {
        canvas.clear();
        canvas.rect(0, 0, self.width, self.height, BACKGROUND);
        canvas.rect(0, 0, self.width, 64, SURFACE);
        canvas.text(MARGIN, TITLE_Y + 4, b"Wi-Fi settings", INK);
        let scan = self.scan_rect();
        let scan_active = self.pressed == Some(Control::Scan)
            || scan.contains(i32::from(self.mouse_x), i32::from(self.mouse_y));
        canvas.button(
            scan,
            b"Scan",
            if scan_active { BUTTON_ACTIVE } else { BUTTON },
            INK,
        );

        let status_color = if self.state.state() == mantos_wifi::model::ConnectionState::Error {
            ERROR
        } else {
            QUIET
        };
        let mut status_bytes = [0u8; 128];
        let status = printable(
            fit(
                self.state.message().as_bytes(),
                self.text_columns(self.width - 2 * MARGIN),
            ),
            &mut status_bytes,
        );
        canvas.text(MARGIN, STATUS_Y, status, status_color);
        canvas.text(
            MARGIN,
            LIST_HEADER_Y,
            b"SSID / signal / channel / security",
            QUIET,
        );

        let rows = self.visible_rows();
        for slot in 0..rows {
            let index = self.state.scroll() + slot;
            let Some(network) = self.state.network(index) else {
                break;
            };
            let area = self.network_rect(slot);
            let selected = self.state.selected() == Some(index);
            let hovered = area.contains(i32::from(self.mouse_x), i32::from(self.mouse_y));
            canvas.rect(
                area.x,
                area.y,
                area.width,
                area.height,
                if selected {
                    SELECTED
                } else if hovered {
                    SURFACE
                } else {
                    BACKGROUND
                },
            );
            let ssid: &[u8] = if network.is_hidden() {
                b"<hidden>"
            } else {
                network.ssid()
            };
            let ssid = fit(ssid, self.text_columns(area.width - 16));
            let mut ssid_bytes = [0u8; 32];
            let ssid = printable(ssid, &mut ssid_bytes);
            canvas.text(
                area.x + 8,
                area.y + 3,
                ssid,
                if selected { LIME } else { INK },
            );
            let mut details = [0u8; 96];
            let length = format_details(network, &mut details);
            let details = fit(&details[..length], self.text_columns(area.width - 16));
            canvas.text(area.x + 8, area.y + 17, details, QUIET);
        }
        if self.state.network_count() == 0 {
            canvas.text(MARGIN, LIST_Y + 8, b"No networks. Press Scan or F5.", QUIET);
        }

        canvas.text(
            MARGIN,
            self.height - 110,
            b"Password (WPA2-PSK only)",
            QUIET,
        );
        let password_area = self.password_rect();
        canvas.rect(
            password_area.x,
            password_area.y,
            password_area.width,
            password_area.height,
            if self.password_focus {
                SELECTED
            } else {
                SURFACE
            },
        );
        self.draw_password(canvas, password_area);
        let connect = self.connect_rect();
        let connect_active = self.pressed == Some(Control::Connect)
            || connect.contains(i32::from(self.mouse_x), i32::from(self.mouse_y));
        canvas.button(
            connect,
            b"Connect",
            if connect_active {
                BUTTON_ACTIVE
            } else {
                BUTTON
            },
            INK,
        );
        !canvas.overflow()
    }

    fn text_columns(&self, width: i32) -> usize {
        (width / 8).max(0) as usize
    }

    fn draw_password(&self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>, area: Rect) {
        let password = self.state.password();
        let columns = self.text_columns(area.width - 16);
        if columns == 0 {
            return;
        }
        let cursor = password.cursor();
        let start = if self.password_focus && cursor >= columns {
            cursor + 1 - columns
        } else {
            0
        };
        let end = core::cmp::min(password.len(), start + columns);
        let mut masked = [b'*'; PASSWORD_CAPACITY];
        for byte in &mut masked[..password.len()] {
            *byte = b'*';
        }
        if end > start {
            canvas.text(area.x + 8, area.y + 8, &masked[start..end], INK);
        }
        if self.password_focus {
            let cursor_column = cursor.saturating_sub(start).min(columns - 1);
            canvas.rect(
                area.x + 8 + cursor_column as i32 * 8,
                area.y + 6,
                1,
                18,
                LIME,
            );
        }
    }
}

fn fit(bytes: &[u8], columns: usize) -> &[u8] {
    &bytes[..core::cmp::min(bytes.len(), columns)]
}

fn printable<'a>(bytes: &[u8], output: &'a mut [u8]) -> &'a [u8] {
    let length = core::cmp::min(bytes.len(), output.len());
    for (destination, source) in output.iter_mut().zip(bytes).take(length) {
        *destination = match *source {
            0x20..=0x7e | 0xa0..=0xff => *source,
            _ => b'?',
        };
    }
    &output[..length]
}

fn encode_canvas_frame(
    canvas: &Canvas<MAX_CANVAS_COMMANDS>,
    output: &mut [u8; LARGE_FRAME_SIZE],
) -> Option<usize> {
    let small_size = canvas
        .commands()
        .len()
        .checked_mul(COMMAND_SIZE)?
        .checked_add(FRAME_HEADER_SIZE)?;
    if small_size <= MAX_FRAME_SIZE {
        encode_frame(canvas.commands(), output)
    } else {
        let mut writer = FrameWriter::new(output);
        if !writer.canvas(canvas) {
            return None;
        }
        writer.finish()
    }
}

fn send_frame(id: u64, bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        let count = rest.len().min(IO_CHUNK);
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

pub fn run(id: u64) -> ! {
    let mut app = App::new();
    let mut decoder = InputDecoder::new();
    let mut dirty = true;
    loop {
        let mut input = [0u8; 128];
        let count = sdk::terminal_read(id, &mut input);
        if count < 0 {
            sdk::exit(1);
        }
        for &byte in &input[..count as usize] {
            if let Some(event) = decoder.push(byte) {
                if let Some(action) = app.handle(event) {
                    app.perform(action);
                    dirty = true;
                } else if app.dirty {
                    dirty = true;
                }
            }
        }
        let now = sdk::ticks();
        if now.wrapping_sub(app.next_poll) < (1u64 << 63) {
            dirty |= app.poll();
            app.next_poll = now.wrapping_add(POLL_INTERVAL_TICKS);
        }
        app.update_layout();
        if dirty || app.dirty {
            let canvas = unsafe { &mut *core::ptr::addr_of_mut!(CANVAS) };
            let frame = unsafe { &mut *core::ptr::addr_of_mut!(FRAME) };
            if !app.draw(canvas) {
                sdk::exit(1);
            }
            let Some(length) = encode_canvas_frame(canvas, frame) else {
                sdk::exit(1);
            };
            if !send_frame(id, &frame[..length]) {
                sdk::exit(1);
            }
            dirty = false;
            app.dirty = false;
        }
        let remaining = app.next_poll.wrapping_sub(sdk::ticks());
        let timeout = if remaining == 0 || remaining >= POLL_INTERVAL_TICKS {
            POLL_INTERVAL_TICKS as u32
        } else {
            remaining as u32
        };
        sdk::wait_event(timeout.max(1));
    }
}
