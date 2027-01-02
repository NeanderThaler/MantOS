//! Hardware-independent USB HID boot-protocol input decoding.
//!
//! The boot keyboard report contains a modifier bitmap and six usage IDs. The
//! boot mouse report contains three buttons and signed X/Y displacements.

use crate::usb::Descriptors;

pub const BOOT_KEYBOARD_REPORT_LEN: usize = 8;
pub const BOOT_MOUSE_REPORT_LEN: usize = 3;
/// Eight modifier changes, six released keys, and six pressed keys at most.
pub const MAX_KEY_EVENTS: usize = 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HidError {
    InvalidReport,
    InvalidDescriptor,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyEvent {
    /// PS/2 set-1 scancode, without an extended prefix.
    pub scancode: u8,
    /// Whether the consumer must emit 0xE0 before this scancode.
    pub extended: bool,
    pub pressed: bool,
}

impl KeyEvent {
    pub const fn new(scancode: u8, extended: bool, pressed: bool) -> Self {
        Self {
            scancode,
            extended,
            pressed,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyEvents {
    events: [KeyEvent; MAX_KEY_EVENTS],
    len: usize,
}

impl KeyEvents {
    const EMPTY: Self = Self {
        events: [KeyEvent::new(0, false, false); MAX_KEY_EVENTS],
        len: 0,
    };

    pub fn as_slice(&self) -> &[KeyEvent] {
        &self.events[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push(&mut self, event: KeyEvent) {
        // Validation limits a diff to 8 + 6 + 6 events. Keep the write bounded
        // even if a new report format is added without updating this invariant.
        if self.len < MAX_KEY_EVENTS {
            self.events[self.len] = event;
            self.len += 1;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MouseEvent {
    pub dx: i16,
    /// Positive is upward, matching the existing PS/2 mouse interface.
    pub dy: i16,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
    pub overflow: bool,
    /// Positive is away from the user.
    pub wheel: i16,
}

impl MouseEvent {
    pub const EMPTY: Self = Self {
        dx: 0,
        dy: 0,
        left: false,
        right: false,
        middle: false,
        overflow: false,
        wheel: 0,
    };

    pub fn from_boot_report(report: &[u8]) -> Result<Self, HidError> {
        if report.len() < BOOT_MOUSE_REPORT_LEN {
            return Err(HidError::InvalidReport);
        }
        // The first three bytes are the boot mouse format. Some devices append
        // wheel or vendor bytes even in boot mode; those are separate work.
        Ok(Self {
            dx: i16::from(report[1] as i8),
            // USB boot mice report positive Y downward; PS/2 reports it upward.
            dy: -i16::from(report[2] as i8),
            left: report[0] & 0x01 != 0,
            right: report[0] & 0x02 != 0,
            middle: report[0] & 0x04 != 0,
            overflow: false,
            wheel: 0,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndpointKind {
    Control,
    Isochronous,
    Bulk,
    Interrupt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub number: u8,
    pub direction_in: bool,
    pub kind: EndpointKind,
    pub max_packet_size: u16,
    pub interval: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HidInterface {
    Keyboard,
    Mouse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HidConfiguration {
    pub configuration: u8,
    pub interface: u8,
    pub alternate: u8,
    pub hid: HidInterface,
    pub protocol: u8,
    pub input: Endpoint,
    pub output: Option<Endpoint>,
}

pub const MAX_HID_INTERFACES: usize = 8;

/// A bounded collection of boot HID interfaces in one configuration.
/// Keeping the storage inline makes this usable in the `no_std` kernel.
pub struct HidConfigurations {
    entries: [Option<HidConfiguration>; MAX_HID_INTERFACES],
    len: usize,
}

impl HidConfigurations {
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_HID_INTERFACES],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, index: usize) -> Option<HidConfiguration> {
        self.entries.get(index).copied().flatten()
    }

    fn push(&mut self, configuration: HidConfiguration) -> Result<(), HidError> {
        if self.len == MAX_HID_INTERFACES {
            return Err(HidError::Unsupported);
        }
        self.entries[self.len] = Some(configuration);
        self.len += 1;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    interface: u8,
    alternate: u8,
    hid: HidInterface,
    protocol: u8,
    input: Endpoint,
    output: Option<Endpoint>,
}

impl Candidate {
    fn finish(self, configuration: u8, output: &mut HidConfigurations) -> Result<(), HidError> {
        output.push(HidConfiguration {
            configuration,
            interface: self.interface,
            alternate: self.alternate,
            hid: self.hid,
            protocol: self.protocol,
            input: self.input,
            output: self.output,
        })
    }
}

/// Finds every boot keyboard or mouse interface in a configuration descriptor.
/// Endpoint zero is reserved for control transfers.
pub fn find_boot_hids(configuration: &[u8]) -> Result<HidConfigurations, HidError> {
    if configuration.len() < 9
        || configuration[0] != 9
        || configuration[1] != 2
        || !(9..=configuration.len()).contains(&usize::from(word(configuration, 2)))
        || configuration[4] == 0
    {
        return Err(HidError::InvalidDescriptor);
    }
    let total = usize::from(word(configuration, 2));
    let mut descriptors = Descriptors::new(&configuration[9..total]);
    let mut found = HidConfigurations::new();
    let mut current: Option<(u8, u8, u8, u8, u8)> = None;
    let mut candidate: Option<Candidate> = None;
    let mut input = None;
    let mut output = None;

    while let Some(descriptor) = descriptors.next() {
        let descriptor = descriptor.map_err(|_| HidError::InvalidDescriptor)?;
        let length = descriptor.len();
        match descriptor[1] {
            4 if length == 9 => {
                if let Some(candidate) = candidate.take() {
                    candidate.finish(configuration[5], &mut found)?;
                }
                current = Some((
                    descriptor[2],
                    descriptor[3],
                    descriptor[5],
                    descriptor[6],
                    descriptor[7],
                ));
                input = None;
                output = None;
            }
            5 if length == 7 => {
                let Some((_, _, class, subclass, protocol)) = current else {
                    continue;
                };
                if class != 3 {
                    continue;
                }
                let endpoint = Endpoint {
                    number: descriptor[2] & 0x0f,
                    direction_in: descriptor[2] & 0x80 != 0,
                    kind: endpoint_kind(descriptor[3]),
                    max_packet_size: word(descriptor, 4) & 0x07ff,
                    interval: descriptor[6],
                };
                if endpoint.number == 0 || endpoint.max_packet_size == 0 {
                    return Err(HidError::InvalidDescriptor);
                }
                match endpoint.kind {
                    EndpointKind::Interrupt if endpoint.direction_in && input.is_none() => {
                        input = Some(endpoint);
                    }
                    EndpointKind::Interrupt if !endpoint.direction_in && output.is_none() => {
                        output = Some(endpoint);
                        if let Some(candidate) = candidate.as_mut() {
                            candidate.output = Some(endpoint);
                        }
                    }
                    _ => {}
                }
                if subclass == 1 && input.is_some() && candidate.is_none() {
                    let hid = match protocol {
                        1 => Some(HidInterface::Keyboard),
                        2 => Some(HidInterface::Mouse),
                        _ => None,
                    };
                    if let (Some((interface, alternate, _, _, _)), Some(hid)) = (current, hid) {
                        if alternate == 0 {
                            candidate = Some(Candidate {
                                interface,
                                alternate,
                                hid,
                                protocol,
                                input: input.unwrap(),
                                output,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(candidate) = candidate {
        candidate.finish(configuration[5], &mut found)?;
    }
    if found.is_empty() {
        Err(HidError::Unsupported)
    } else {
        Ok(found)
    }
}

/// Finds the first boot keyboard or mouse interface in a configuration
/// descriptor. Endpoint zero is reserved for control transfers.
pub fn find_boot_hid(configuration: &[u8]) -> Result<HidConfiguration, HidError> {
    let configurations = find_boot_hids(configuration)?;
    configurations.get(0).ok_or(HidError::Unsupported)
}

fn endpoint_kind(attributes: u8) -> EndpointKind {
    match attributes & 0x03 {
        0 => EndpointKind::Control,
        1 => EndpointKind::Isochronous,
        2 => EndpointKind::Bulk,
        _ => EndpointKind::Interrupt,
    }
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BootKeyboard {
    previous: [u8; BOOT_KEYBOARD_REPORT_LEN],
    repeat_ms: u64,
    repeated: u8,
}

impl BootKeyboard {
    pub const fn new() -> Self {
        Self {
            previous: [0; BOOT_KEYBOARD_REPORT_LEN],
            repeat_ms: 0,
            repeated: 0,
        }
    }

    pub fn reset(&mut self) {
        self.previous = [0; BOOT_KEYBOARD_REPORT_LEN];
        self.repeat_ms = 0;
        self.repeated = 0;
    }

    /// Returns release events for keys held when a device is disconnected.
    pub fn release_all(&mut self) -> KeyEvents {
        let previous = self.previous;
        let events = Self::diff(&previous, &[0; BOOT_KEYBOARD_REPORT_LEN]);
        self.reset();
        events
    }

    /// Decodes one boot report and returns only state changes.
    ///
    /// Invalid reports leave the previous state untouched. Unknown but valid
    /// usage IDs are retained in the state and ignored by the event translator.
    pub fn decode(&mut self, report: &[u8], now_ms: u64) -> Result<KeyEvents, HidError> {
        if report.len() != BOOT_KEYBOARD_REPORT_LEN || report[1] != 0 {
            return Err(HidError::InvalidReport);
        }
        validate_keys(&report[2..])?;
        let current: [u8; BOOT_KEYBOARD_REPORT_LEN] =
            report.try_into().map_err(|_| HidError::InvalidReport)?;
        let events = Self::diff(&self.previous, &current);
        for &usage in &current[2..] {
            if usage != 0 && !self.previous[2..].contains(&usage) {
                self.repeat_ms = now_ms + 500;
                self.repeated = usage;
            }
        }
        if !current[2..].contains(&self.repeated) {
            self.repeated = 0;
            self.repeat_ms = 0;
        }
        self.previous = current;
        Ok(events)
    }

    /// Emits the most recently pressed non-modifier key like PC typematic input.
    pub fn repeat(&mut self, now_ms: u64) -> KeyEvents {
        let mut events = KeyEvents::EMPTY;
        if self.repeated != 0
            && self.previous[2..].contains(&self.repeated)
            && now_ms >= self.repeat_ms
        {
            if let Some(key) = usage_key(self.repeated) {
                events.push(KeyEvent::new(key.0, key.1, true));
            }
            // From the planned time, so that a caller which looks a little early or
            // late keeps the rate. After a longer pause the rhythm starts again.
            let next = self.repeat_ms + 40;
            self.repeat_ms = if next > now_ms { next } else { now_ms + 40 };
        }
        events
    }

    fn diff(
        previous: &[u8; BOOT_KEYBOARD_REPORT_LEN],
        current: &[u8; BOOT_KEYBOARD_REPORT_LEN],
    ) -> KeyEvents {
        let mut events = KeyEvents::EMPTY;
        let changed_modifiers = previous[0] ^ current[0];
        for bit in 0..8 {
            if changed_modifiers & (1 << bit) != 0 {
                if let Some(key) = modifier_key(bit) {
                    events.push(KeyEvent::new(key.0, key.1, current[0] & (1 << bit) != 0));
                }
            }
        }

        for &usage in &previous[2..] {
            if usage != 0 && !current[2..].contains(&usage) {
                if let Some(key) = usage_key(usage) {
                    events.push(KeyEvent::new(key.0, key.1, false));
                }
            }
        }
        for &usage in &current[2..] {
            if usage != 0 && !previous[2..].contains(&usage) {
                if let Some(key) = usage_key(usage) {
                    events.push(KeyEvent::new(key.0, key.1, true));
                }
            }
        }
        events
    }
}

fn validate_keys(keys: &[u8]) -> Result<(), HidError> {
    for (index, &usage) in keys.iter().enumerate() {
        if usage == 0 {
            continue;
        }
        // ErrorRollOver, POSTFail, ErrorUndefined, and modifier usages do not
        // belong in the six-key array.
        if (1..=3).contains(&usage) || (0xe0..=0xe7).contains(&usage) {
            return Err(HidError::InvalidReport);
        }
        if keys[..index].contains(&usage) {
            return Err(HidError::InvalidReport);
        }
    }
    Ok(())
}

fn modifier_key(bit: usize) -> Option<(u8, bool)> {
    match bit {
        0 => Some((0x1d, false)), // Left Ctrl
        1 => Some((0x2a, false)), // Left Shift
        2 => Some((0x38, false)), // Left Alt
        3 => Some((0x5b, true)),  // Left GUI
        4 => Some((0x1d, true)),  // Right Ctrl
        5 => Some((0x36, false)), // Right Shift
        6 => Some((0x38, true)),  // Right Alt / AltGr
        7 => Some((0x5c, true)),  // Right GUI
        _ => None,
    }
}

fn usage_key(usage: u8) -> Option<(u8, bool)> {
    const LETTERS: [u8; 26] = [
        0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18,
        0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
    ];
    const FUNCTION: [u8; 12] = [
        0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58,
    ];
    const KEYPAD: [u8; 9] = [0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49];

    if (0x04..=0x1d).contains(&usage) {
        return Some((LETTERS[usize::from(usage - 0x04)], false));
    }
    if (0x1e..=0x27).contains(&usage) {
        return Some((0x02 + usage - 0x1e, false));
    }
    if (0x3a..=0x45).contains(&usage) {
        return Some((FUNCTION[usize::from(usage - 0x3a)], false));
    }
    if (0x59..=0x61).contains(&usage) {
        return Some((KEYPAD[usize::from(usage - 0x59)], false));
    }

    Some(match usage {
        0x28 => (0x1c, false), // Enter
        0x29 => (0x01, false), // Escape
        0x2a => (0x0e, false), // Backspace
        0x2b => (0x0f, false), // Tab
        0x2c => (0x39, false), // Space
        0x2d => (0x0c, false), // - and _
        0x2e => (0x0d, false), // = and +
        0x2f => (0x1a, false), // [ and {
        0x30 => (0x1b, false), // ] and }
        0x31 => (0x2b, false), // \ and |
        0x32 => (0x2b, false), // Non-US # and ~
        0x33 => (0x27, false), // ; and :
        0x34 => (0x28, false), // ' and "
        0x35 => (0x29, false), // ` and ~
        0x36 => (0x33, false), // , and <
        0x37 => (0x34, false), // . and >
        0x38 => (0x35, false), // / and ?
        0x39 => (0x3a, false), // Caps Lock
        0x46 => return None,   // Print Screen needs a multi-byte sequence
        0x47 => (0x46, false), // Scroll Lock
        0x48 => return None,   // Pause needs a multi-byte sequence
        0x49 => (0x52, true),  // Insert
        0x4a => (0x47, true),  // Home
        0x4b => (0x49, true),  // Page Up
        0x4c => (0x53, true),  // Delete
        0x4d => (0x4f, true),  // End
        0x4e => (0x51, true),  // Page Down
        0x4f => (0x4d, true),  // Right
        0x50 => (0x4b, true),  // Left
        0x51 => (0x50, true),  // Down
        0x52 => (0x48, true),  // Up
        0x53 => (0x45, false), // Num Lock
        0x54 => (0x35, true),  // Keypad /
        0x55 => (0x37, false), // Keypad *
        0x56 => (0x4a, false), // Keypad -
        0x57 => (0x4e, false), // Keypad +
        0x58 => (0x1c, true),  // Keypad Enter
        0x62 => (0x52, false), // Keypad 0
        0x63 => (0x53, false), // Keypad .
        0x64 => (0x56, false), // Non-US \ and |
        0x65 => (0x5d, true),  // Application
        0x66 => (0x5e, true),  // Power
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(scancode: u8, extended: bool, pressed: bool) -> KeyEvent {
        KeyEvent::new(scancode, extended, pressed)
    }

    fn report(modifiers: u8, keys: [u8; 6]) -> [u8; 8] {
        let mut report = [0; 8];
        report[0] = modifiers;
        report[2..].copy_from_slice(&keys);
        report
    }

    #[test]
    fn keyboard_emits_presses_releases_and_modifiers() {
        let mut keyboard = BootKeyboard::new();
        let pressed = keyboard
            .decode(&report(0x02, [0x04, 0, 0, 0, 0, 0]), 1000)
            .unwrap();
        assert_eq!(
            pressed.as_slice(),
            &[key(0x2a, false, true), key(0x1e, false, true)]
        );

        let released = keyboard.decode(&report(0, [0; 6]), 1001).unwrap();
        assert_eq!(
            released.as_slice(),
            &[key(0x2a, false, false), key(0x1e, false, false)]
        );
        assert!(keyboard.decode(&report(0, [0; 6]), 1002).unwrap().is_empty());
    }

    #[test]
    fn held_keys_repeat_after_500_ms_then_every_40_ms() {
        let mut keyboard = BootKeyboard::new();
        keyboard.decode(&report(0, [0x04, 0, 0, 0, 0, 0]), 1000).unwrap();
        assert!(keyboard.repeat(1499).is_empty());
        assert_eq!(keyboard.repeat(1500).as_slice(), &[key(0x1e, false, true)]);
        assert!(keyboard.repeat(1539).is_empty());
        assert_eq!(keyboard.repeat(1540).as_slice(), &[key(0x1e, false, true)]);
        keyboard.decode(&report(0, [0; 6]), 1541).unwrap();
        assert!(keyboard.repeat(2000).is_empty());

        keyboard.decode(&report(0, [0x04, 0x05, 0, 0, 0, 0]), 3000).unwrap();
        keyboard.decode(&report(0, [0x04, 0, 0, 0, 0, 0]), 3001).unwrap();
        assert!(keyboard.repeat(4000).is_empty());
    }

    #[test]
    fn keyboard_translates_extended_and_altgr_keys() {
        let mut keyboard = BootKeyboard::new();
        let events = keyboard
            .decode(&report(0x40, [0x52, 0x58, 0x64, 0, 0, 0]), 1000)
            .unwrap();
        assert_eq!(
            events.as_slice(),
            &[
                key(0x38, true, true),
                key(0x48, true, true),
                key(0x1c, true, true),
                key(0x56, false, true),
            ]
        );
        let released = keyboard.decode(&report(0, [0; 6]), 1001).unwrap();
        assert!(released.as_slice().contains(&key(0x38, true, false)));
    }

    #[test]
    fn keyboard_handles_the_worst_valid_diff_without_overflow() {
        let mut keyboard = BootKeyboard::new();
        let old = report(0, [0x04, 0x05, 0x06, 0x07, 0x08, 0x09]);
        keyboard.decode(&old, 1000).unwrap();
        let new = report(0xff, [0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f]);
        let events = keyboard.decode(&new, 1001).unwrap();
        assert_eq!(events.len(), MAX_KEY_EVENTS);
        assert_eq!(events.as_slice().len(), 20);
    }

    #[test]
    fn invalid_reports_do_not_change_keyboard_state() {
        let mut keyboard = BootKeyboard::new();
        assert_eq!(keyboard.decode(&[0; 7], 1000), Err(HidError::InvalidReport));
        let mut reserved = report(0, [0x04, 0, 0, 0, 0, 0]);
        reserved[1] = 1;
        assert_eq!(keyboard.decode(&reserved, 1000), Err(HidError::InvalidReport));
        assert_eq!(
            keyboard.decode(&report(0, [1, 0, 0, 0, 0, 0]), 1000),
            Err(HidError::InvalidReport)
        );
        assert_eq!(
            keyboard.decode(&report(0, [0x04, 0x04, 0, 0, 0, 0]), 1000),
            Err(HidError::InvalidReport)
        );
        let events = keyboard.decode(&report(0, [0x04, 0, 0, 0, 0, 0]), 1000).unwrap();
        assert_eq!(events.as_slice(), &[key(0x1e, false, true)]);
    }

    #[test]
    fn disconnect_releases_held_keys_and_resets_state() {
        let mut keyboard = BootKeyboard::new();
        keyboard
            .decode(&report(0x03, [0x04, 0x05, 0, 0, 0, 0]), 1000)
            .unwrap();
        let released = keyboard.release_all();
        assert!(released.as_slice().contains(&key(0x1d, false, false)));
        assert!(released.as_slice().contains(&key(0x2a, false, false)));
        assert!(released.as_slice().contains(&key(0x1e, false, false)));
        assert!(released.as_slice().contains(&key(0x30, false, false)));
        assert!(keyboard.release_all().is_empty());
    }

    #[test]
    fn mouse_decodes_signed_movement_buttons_and_y_direction() {
        let event = MouseEvent::from_boot_report(&[0x07, 0xfe, 0xff]).unwrap();
        assert_eq!(event.dx, -2);
        assert_eq!(event.dy, 1);
        assert!(event.left && event.right && event.middle);
        assert!(!event.overflow);
        assert_eq!(event.wheel, 0);

        let event = MouseEvent::from_boot_report(&[0, 0x80, 0x80]).unwrap();
        assert_eq!(event.dx, -128);
        assert_eq!(event.dy, 128);
        assert_eq!(
            MouseEvent::from_boot_report(&[0, 0, 0, 0xff])
                .unwrap()
                .wheel,
            0
        );
        assert_eq!(
            MouseEvent::from_boot_report(&[0, 0]),
            Err(HidError::InvalidReport)
        );
    }

    const KEYBOARD_CONFIGURATION: [u8; 34] = [
        9, 2, 34, 0, 1, 1, 0, 0x80, 50, // Configuration
        9, 4, 0, 0, 1, 3, 1, 1, 0, // Boot keyboard interface
        9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0, // HID descriptor
        7, 5, 0x81, 3, 8, 0, 10, // Interrupt IN endpoint
    ];

    #[test]
    fn descriptor_parser_finds_boot_keyboard_and_mouse() {
        let keyboard = find_boot_hid(&KEYBOARD_CONFIGURATION).unwrap();
        assert_eq!(keyboard.configuration, 1);
        assert_eq!(keyboard.interface, 0);
        assert_eq!(keyboard.hid, HidInterface::Keyboard);
        assert_eq!(keyboard.protocol, 1);
        assert_eq!(keyboard.input.number, 1);
        assert!(keyboard.input.direction_in);
        assert_eq!(keyboard.input.kind, EndpointKind::Interrupt);
        assert_eq!(keyboard.input.max_packet_size, 8);
        assert_eq!(keyboard.input.interval, 10);
        assert!(keyboard.output.is_none());

        let mut mouse = KEYBOARD_CONFIGURATION;
        mouse[16] = 2; // Boot mouse interface protocol
        let mouse = find_boot_hid(&mouse).unwrap();
        assert_eq!(mouse.hid, HidInterface::Mouse);
        assert_eq!(mouse.protocol, 2);
    }

    #[test]
    fn descriptor_parser_returns_all_boot_interfaces() {
        let mut composite = [0u8; 59];
        composite[..34].copy_from_slice(&KEYBOARD_CONFIGURATION);
        composite[34..43].copy_from_slice(&[9, 4, 1, 0, 1, 3, 1, 2, 0]);
        composite[43..52].copy_from_slice(&[9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0]);
        composite[52..59].copy_from_slice(&[7, 5, 0x82, 3, 3, 0, 10]);
        composite[..9].copy_from_slice(&[9, 2, 59, 0, 2, 1, 0, 0x80, 50]);
        let found = find_boot_hids(&composite).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found.get(0).unwrap().hid, HidInterface::Keyboard);
        assert_eq!(found.get(1).unwrap().hid, HidInterface::Mouse);
        assert_eq!(found.get(1).unwrap().interface, 1);
    }

    #[test]
    fn consumer_control_interface_does_not_hide_boot_keyboard() {
        let mut composite = [0u8; 59];
        composite[..34].copy_from_slice(&KEYBOARD_CONFIGURATION);
        composite[34..43].copy_from_slice(&[9, 4, 1, 0, 1, 3, 0, 0, 0]);
        composite[43..52].copy_from_slice(&[9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0]);
        composite[52..59].copy_from_slice(&[7, 5, 0x82, 3, 3, 0, 10]);
        composite[..9].copy_from_slice(&[9, 2, 59, 0, 2, 1, 0, 0x80, 50]);
        let found = find_boot_hids(&composite).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found.get(0).unwrap().interface, 0);
        assert_eq!(found.get(0).unwrap().hid, HidInterface::Keyboard);
    }

    #[test]
    fn descriptor_parser_rejects_truncation_and_unsupported_interfaces() {
        assert_eq!(
            find_boot_hid(&KEYBOARD_CONFIGURATION[..20]),
            Err(HidError::InvalidDescriptor)
        );
        let mut wrong_length = KEYBOARD_CONFIGURATION;
        wrong_length[2] = 255;
        assert_eq!(
            find_boot_hid(&wrong_length),
            Err(HidError::InvalidDescriptor)
        );
        let mut no_endpoint = KEYBOARD_CONFIGURATION;
        no_endpoint[29] = 0;
        assert_eq!(
            find_boot_hid(&no_endpoint),
            Err(HidError::InvalidDescriptor)
        );
        let mut no_interrupt = KEYBOARD_CONFIGURATION;
        no_interrupt[30] = 2; // Bulk instead of interrupt
        assert_eq!(find_boot_hid(&no_interrupt), Err(HidError::Unsupported));
        let mut wrong_protocol = KEYBOARD_CONFIGURATION;
        wrong_protocol[16] = 0;
        assert_eq!(find_boot_hid(&wrong_protocol), Err(HidError::Unsupported));
        let mut wrong_subclass = KEYBOARD_CONFIGURATION;
        wrong_subclass[15] = 0;
        assert_eq!(find_boot_hid(&wrong_subclass), Err(HidError::Unsupported));
    }

    #[test]
    fn function_and_keypad_usages_have_ps2_scancodes() {
        let mut keyboard = BootKeyboard::new();
        let events = keyboard
            .decode(&report(0, [0x3a, 0x45, 0x59, 0x61, 0x62, 0x63]), 1000)
            .unwrap();
        assert_eq!(
            events.as_slice(),
            &[
                key(0x3b, false, true),
                key(0x58, false, true),
                key(0x4f, false, true),
                key(0x49, false, true),
                key(0x52, false, true),
                key(0x53, false, true),
            ]
        );
    }
}
