use core::sync::atomic::{AtomicUsize, Ordering};

use crate::drivers::port::{inb, outb};

pub const IRQ: u8 = 12;

const DATA_PORT: u16 = 0x60;
const STATUS_PORT: u16 = 0x64;
const COMMAND_PORT: u16 = 0x64;
const STATUS_OUTPUT_FULL: u8 = 0x01;
const STATUS_INPUT_FULL: u8 = 0x02;
const STATUS_MOUSE_DATA: u8 = 0x20;
const CONTROLLER_READ_CONFIG: u8 = 0x20;
const CONTROLLER_WRITE_CONFIG: u8 = 0x60;
const CONTROLLER_ENABLE_SECOND_PORT: u8 = 0xa8;
const CONTROLLER_WRITE_SECOND_PORT: u8 = 0xd4;
const CONFIG_SECOND_PORT_IRQ: u8 = 0x02;
const CONFIG_SECOND_PORT_CLOCK_DISABLED: u8 = 0x20;
const PACKET_SYNC: u8 = 0x08;
const PACKET_SIZE: usize = 3;
/// A mouse in wheel mode appends the wheel movement.
const WHEEL_PACKET_SIZE: usize = 4;
const QUEUE_CAPACITY: usize = 64;
const POLL_LIMIT: usize = 100_000;
const ACK: u8 = 0xfa;
const RESEND: u8 = 0xfe;
const SET_DEFAULTS: u8 = 0xf6;
const ENABLE_REPORTING: u8 = 0xf4;
const SET_SAMPLE_RATE: u8 = 0xf3;
const READ_ID: u8 = 0xf2;
const WHEEL_ID: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
    pub overflow: bool,
    /// Wheel steps; positive is away from the user.
    pub wheel: i16,
}

impl MouseEvent {
    const EMPTY: Self = Self {
        dx: 0,
        dy: 0,
        left: false,
        right: false,
        middle: false,
        overflow: false,
        wheel: 0,
    };
}

static mut PACKET: [u8; WHEEL_PACKET_SIZE] = [0; WHEEL_PACKET_SIZE];
static PACKET_LENGTH: AtomicUsize = AtomicUsize::new(PACKET_SIZE);
static mut EVENTS: [MouseEvent; QUEUE_CAPACITY] = [MouseEvent::EMPTY; QUEUE_CAPACITY];
static PACKET_INDEX: AtomicUsize = AtomicUsize::new(0);
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);

fn wait_for_input_empty() -> bool {
    for _ in 0..POLL_LIMIT {
        if inb(STATUS_PORT) & STATUS_INPUT_FULL == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn controller_command(command: u8) -> bool {
    if !wait_for_input_empty() {
        return false;
    }
    outb(COMMAND_PORT, command);
    true
}

fn controller_data(value: u8) -> bool {
    if !wait_for_input_empty() {
        return false;
    }
    outb(DATA_PORT, value);
    true
}

fn read_controller_response() -> Option<u8> {
    for _ in 0..POLL_LIMIT {
        let status = inb(STATUS_PORT);
        if status & STATUS_OUTPUT_FULL != 0 && status & STATUS_MOUSE_DATA == 0 {
            return Some(inb(DATA_PORT));
        }
        core::hint::spin_loop();
    }
    None
}

fn read_mouse_response() -> Option<u8> {
    for _ in 0..POLL_LIMIT {
        let status = inb(STATUS_PORT);
        if status & STATUS_OUTPUT_FULL != 0 && status & STATUS_MOUSE_DATA != 0 {
            return Some(inb(DATA_PORT));
        }
        core::hint::spin_loop();
    }
    None
}

fn flush_output() {
    for _ in 0..16 {
        if inb(STATUS_PORT) & STATUS_OUTPUT_FULL == 0 {
            break;
        }
        let _ = inb(DATA_PORT);
    }
}

fn send_mouse_byte(value: u8) -> bool {
    if !controller_command(CONTROLLER_WRITE_SECOND_PORT) {
        return false;
    }
    controller_data(value)
}

fn mouse_command(command: u8) -> Option<u8> {
    for _ in 0..3 {
        if !send_mouse_byte(command) {
            return None;
        }
        match read_mouse_response() {
            Some(ACK) => return Some(ACK),
            Some(RESEND) => continue,
            _ => return None,
        }
    }
    None
}

/// Asks for packets with wheel movement. A mouse with a wheel switches to them
/// after three particular sample rates and then reports another ID.
fn enable_wheel() -> bool {
    for rate in [200, 100, 80] {
        if mouse_command(SET_SAMPLE_RATE).is_none() || mouse_command(rate).is_none() {
            return false;
        }
    }
    let found = mouse_command(READ_ID).is_some() && read_mouse_response() == Some(WHEEL_ID);
    let _ = mouse_command(SET_SAMPLE_RATE).and_then(|_| mouse_command(100));
    found
}

fn decode_packet(packet: &[u8]) -> Option<MouseEvent> {
    if packet[0] & PACKET_SYNC == 0 {
        return None;
    }

    let x_sign = if packet[0] & 0x10 != 0 { 0x100i16 } else { 0 };
    let y_sign = if packet[0] & 0x20 != 0 { 0x100i16 } else { 0 };
    Some(MouseEvent {
        dx: i16::from(packet[1]) - x_sign,
        dy: i16::from(packet[2]) - y_sign,
        left: packet[0] & 0x01 != 0,
        right: packet[0] & 0x02 != 0,
        middle: packet[0] & 0x04 != 0,
        overflow: packet[0] & 0xc0 != 0,
        // The mouse counts movement towards the user as positive.
        wheel: packet.get(3).map_or(0, |steps| -i16::from(*steps as i8)),
    })
}

pub(crate) fn enqueue(event: MouseEvent) {
    let head = HEAD.load(Ordering::Relaxed);
    let tail = TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= QUEUE_CAPACITY {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }

    let events = core::ptr::addr_of_mut!(EVENTS) as *mut MouseEvent;
    unsafe {
        events.add(head % QUEUE_CAPACITY).write(event);
    }
    HEAD.store(head.wrapping_add(1), Ordering::Release);
}

pub fn init() -> bool {
    TAIL.store(0, Ordering::Relaxed);
    HEAD.store(0, Ordering::Relaxed);
    PACKET_INDEX.store(0, Ordering::Relaxed);
    DROPPED.store(0, Ordering::Relaxed);

    if !controller_command(CONTROLLER_ENABLE_SECOND_PORT) {
        return false;
    }
    flush_output();

    if !controller_command(CONTROLLER_READ_CONFIG) {
        return false;
    }
    let config = match read_controller_response() {
        Some(config) => config,
        None => return false,
    };
    let config = (config & !CONFIG_SECOND_PORT_CLOCK_DISABLED) | CONFIG_SECOND_PORT_IRQ;
    if !controller_command(CONTROLLER_WRITE_CONFIG) || !controller_data(config) {
        return false;
    }

    if mouse_command(SET_DEFAULTS) != Some(ACK) {
        return false;
    }
    let length = if enable_wheel() { WHEEL_PACKET_SIZE } else { PACKET_SIZE };
    PACKET_LENGTH.store(length, Ordering::Relaxed);
    let ready = mouse_command(ENABLE_REPORTING) == Some(ACK);
    for _ in 0..16 {
        let status = inb(STATUS_PORT);
        if status & STATUS_OUTPUT_FULL == 0 || status & STATUS_MOUSE_DATA == 0 {
            break;
        }
        let _ = inb(DATA_PORT);
    }
    PACKET_INDEX.store(0, Ordering::Relaxed);
    ready
}

pub(crate) fn process_byte(byte: u8) {
    let index = PACKET_INDEX.load(Ordering::Relaxed);
    if index == 0 && byte & PACKET_SYNC == 0 {
        return;
    }

    let packet = core::ptr::addr_of_mut!(PACKET) as *mut u8;
    unsafe {
        packet.add(index).write(byte);
    }
    let next = index + 1;
    let length = PACKET_LENGTH.load(Ordering::Relaxed);
    if next < length {
        PACKET_INDEX.store(next, Ordering::Relaxed);
        return;
    }

    PACKET_INDEX.store(0, Ordering::Relaxed);
    let packet = unsafe { &*core::ptr::addr_of!(PACKET) };
    if let Some(event) = decode_packet(&packet[..length]) {
        enqueue(event);
    }
}

pub fn read() -> Option<MouseEvent> {
    let tail = TAIL.load(Ordering::Relaxed);
    let head = HEAD.load(Ordering::Acquire);
    if tail == head {
        return None;
    }

    let events = core::ptr::addr_of!(EVENTS) as *const MouseEvent;
    let event = unsafe { events.add(tail % QUEUE_CAPACITY).read() };
    TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(event)
}

pub fn dropped() -> usize {
    DROPPED.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    /// The queue and the packet state exist once: one test at a time uses them.
    static QUEUE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn use_queue() -> std::sync::MutexGuard<'static, ()> {
        QUEUE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn decodes_positive_movement_and_buttons() {
        let event = decode_packet(&[0x0f, 5, 3]).unwrap();
        assert_eq!(event.dx, 5);
        assert_eq!(event.dy, 3);
        assert!(event.left);
        assert!(event.right);
        assert!(event.middle);
        assert!(!event.overflow);
        assert_eq!(event.wheel, 0);
    }

    #[test]
    fn sign_extends_nine_bit_movement() {
        let event = decode_packet(&[0x38, 0xfe, 0xff]).unwrap();
        assert_eq!(event.dx, -2);
        assert_eq!(event.dy, -1);
    }

    #[test]
    fn decodes_wheel_steps_in_both_directions() {
        assert_eq!(decode_packet(&[0x08, 0, 0, 0xff]).unwrap().wheel, 1);
        assert_eq!(decode_packet(&[0x08, 0, 0, 2]).unwrap().wheel, -2);
        assert_eq!(decode_packet(&[0x08, 0, 0, 0x80]).unwrap().wheel, 128);
    }

    #[test]
    fn reports_overflow_without_losing_buttons() {
        let event = decode_packet(&[0x4f, 1, 2]).unwrap();
        assert!(event.overflow);
        assert!(event.left);
        assert!(event.right);
        assert!(event.middle);
    }

    #[test]
    fn rejects_a_packet_without_the_sync_bit() {
        assert!(decode_packet(&[0x00, 1, 2]).is_none());
    }

    #[test]
    fn assembles_packets_and_resynchronizes() {
        let _queue = use_queue();
        TAIL.store(0, Ordering::Relaxed);
        HEAD.store(0, Ordering::Relaxed);
        PACKET_INDEX.store(0, Ordering::Relaxed);

        process_byte(0x00);
        process_byte(0x08);
        process_byte(5);
        process_byte(3);
        assert_eq!(read().unwrap().dx, 5);
        assert_eq!(read().is_none(), true);

        process_byte(0x38);
        process_byte(0xfe);
        process_byte(0xff);
        let event = read().unwrap();
        assert_eq!(event.dx, -2);
        assert_eq!(event.dy, -1);

        PACKET_LENGTH.store(WHEEL_PACKET_SIZE, Ordering::Relaxed);
        for byte in [0x08, 1, 0, 0xff, 0x08, 2, 0, 0] {
            process_byte(byte);
        }
        PACKET_LENGTH.store(PACKET_SIZE, Ordering::Relaxed);
        let (first, second) = (read().unwrap(), read().unwrap());
        assert_eq!((first.dx, first.wheel), (1, 1));
        assert_eq!((second.dx, second.wheel), (2, 0));
    }

    #[test]
    fn bounds_the_event_queue() {
        let _queue = use_queue();
        TAIL.store(0, Ordering::Relaxed);
        HEAD.store(0, Ordering::Relaxed);
        DROPPED.store(0, Ordering::Relaxed);

        for index in 0..QUEUE_CAPACITY {
            enqueue(MouseEvent {
                dx: index as i16,
                ..MouseEvent::EMPTY
            });
        }
        enqueue(MouseEvent::EMPTY);
        assert_eq!(dropped(), 1);

        for index in 0..QUEUE_CAPACITY {
            assert_eq!(read().unwrap().dx, index as i16);
        }
        assert!(read().is_none());
    }
}
