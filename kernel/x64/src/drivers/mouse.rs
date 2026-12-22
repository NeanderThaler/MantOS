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
const QUEUE_CAPACITY: usize = 64;
const POLL_LIMIT: usize = 100_000;
const ACK: u8 = 0xfa;
const RESEND: u8 = 0xfe;
const SET_DEFAULTS: u8 = 0xf6;
const ENABLE_REPORTING: u8 = 0xf4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
    pub overflow: bool,
}

impl MouseEvent {
    const EMPTY: Self = Self {
        dx: 0,
        dy: 0,
        left: false,
        right: false,
        middle: false,
        overflow: false,
    };
}

static mut PACKET: [u8; PACKET_SIZE] = [0; PACKET_SIZE];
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

fn decode_packet(packet: &[u8; PACKET_SIZE]) -> Option<MouseEvent> {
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
    })
}

fn enqueue(event: MouseEvent) {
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

fn process_byte(byte: u8) {
    let index = PACKET_INDEX.load(Ordering::Relaxed);
    if index == 0 && byte & PACKET_SYNC == 0 {
        return;
    }

    let packet = core::ptr::addr_of_mut!(PACKET) as *mut u8;
    unsafe {
        packet.add(index).write(byte);
    }
    let next = index + 1;
    if next < PACKET_SIZE {
        PACKET_INDEX.store(next, Ordering::Relaxed);
        return;
    }

    PACKET_INDEX.store(0, Ordering::Relaxed);
    let packet = unsafe { &*(core::ptr::addr_of!(PACKET) as *const [u8; PACKET_SIZE]) };
    if let Some(event) = decode_packet(packet) {
        enqueue(event);
    }
}

pub fn on_irq() {
    for _ in 0..16 {
        let status = inb(STATUS_PORT);
        if status & STATUS_OUTPUT_FULL == 0 || status & STATUS_MOUSE_DATA == 0 {
            break;
        }
        process_byte(inb(DATA_PORT));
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
    use super::*;

    #[test]
    fn decodes_positive_movement_and_buttons() {
        let event = decode_packet(&[0x0f, 5, 3]).unwrap();
        assert_eq!(event.dx, 5);
        assert_eq!(event.dy, 3);
        assert!(event.left);
        assert!(event.right);
        assert!(event.middle);
        assert!(!event.overflow);
    }

    #[test]
    fn sign_extends_nine_bit_movement() {
        let event = decode_packet(&[0x38, 0xfe, 0xff]).unwrap();
        assert_eq!(event.dx, -2);
        assert_eq!(event.dy, -1);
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
    }

    #[test]
    fn bounds_the_event_queue() {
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
