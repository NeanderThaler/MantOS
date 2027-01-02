//! The fixed ABI between the kernel adapter and the user-mode network stack.

use core::sync::atomic::{compiler_fence, Ordering};

pub use super::stack::MAX_FRAME;

pub const PAGE_SIZE: u64 = 4096;

pub const SERVICE: &str = "netstack";
/// Frames that wait at most in each direction.
pub const FRAME_SLOTS: usize = 8;
const SLOTS_IN_PAGE: usize = 2;
/// The [`Ring`], and then the pages with the frames.
pub const RING_PAGES: usize = 1 + (2 * FRAME_SLOTS).div_ceil(SLOTS_IN_PAGE);
pub const MAX_IO: usize = 2048;
pub const MAX_LISTENERS: usize = 4;
pub const MAX_DEAD: usize = 64;
pub const REQUEST_HEADER: usize = 40;
pub const RESPONSE_HEADER: usize = 8;
pub const RELEASE: u64 = u64::MAX;
pub const RING_INACTIVE: u32 = 0;
pub const RING_ACTIVE: u32 = 1;
pub const RING_LOST: u32 = 2;

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct FrameSlot {
    pub length: u32,
    pub reserved: u32,
    pub bytes: [u8; MAX_FRAME],
}

impl FrameSlot {
    pub const EMPTY: Self = Self { length: 0, reserved: 0, bytes: [0; MAX_FRAME] };
}

/// Counts frames in one direction. Each side writes only its own number, because it can
/// interrupt the other one at any point.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameQueue {
    written: u32,
    read: u32,
}

impl FrameQueue {
    pub const EMPTY: Self = Self { written: 0, read: 0 };

    fn load(number: &u32) -> u32 {
        // SAFETY: A reference is valid. The other side may change the number.
        let value = unsafe { core::ptr::from_ref(number).read_volatile() };
        compiler_fence(Ordering::SeqCst);
        value
    }

    fn store(number: &mut u32, value: u32) {
        compiler_fence(Ordering::SeqCst);
        // SAFETY: A reference is valid.
        unsafe { core::ptr::from_mut(number).write_volatile(value) };
    }

    /// Never more than there are, even if the other side writes nonsense.
    fn waiting(&self) -> usize {
        let waiting = Self::load(&self.written).wrapping_sub(Self::load(&self.read)) as usize;
        if waiting > FRAME_SLOTS { 0 } else { waiting }
    }

    pub fn is_empty(&self) -> bool {
        self.waiting() == 0
    }

    pub fn is_full(&self) -> bool {
        self.waiting() == FRAME_SLOTS
    }
}

#[derive(Clone, Copy)]
pub enum Direction {
    ToModule,
    ToKernel,
}

/// Where a side finds the pages of the ring. For the kernel they are not in a row.
pub trait Pages {
    fn page(&self, number: usize) -> *mut u8;
}

fn slot(pages: &impl Pages, direction: Direction, number: u32) -> *mut FrameSlot {
    let index = direction as usize * FRAME_SLOTS + number as usize % FRAME_SLOTS;
    let page = pages.page(1 + index / SLOTS_IN_PAGE);
    // SAFETY: Each page holds this many slots.
    unsafe { page.cast::<FrameSlot>().add(index % SLOTS_IN_PAGE) }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Listener {
    pub owner: u32,
    pub fd: u64,
    pub port: u16,
    pub listening: u32,
}

impl Listener {
    pub const EMPTY: Self = Self { owner: 0, fd: 0, port: 0, listening: 0 };
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct Ring {
    pub state: u32,
    pub generation: u32,
    pub mac: [u8; 6],
    pub reserved: [u8; 2],
    pub event: u32,
    pub date_seconds: u64,
    pub date_micros: u64,
    pub to_module: FrameQueue,
    pub to_kernel: FrameQueue,
    pub listener_count: u32,
    pub listeners: [Listener; MAX_LISTENERS],
    pub dead_head: u32,
    pub dead_count: u32,
    pub dead_overflow: u32,
    pub dead: [u32; MAX_DEAD],
    /// A bit for each socket of the module which has a connection to accept.
    pub acceptable: u32,
}

impl Ring {
    pub const EMPTY: Self = Self {
        state: RING_INACTIVE,
        generation: 0,
        mac: [0; 6],
        reserved: [0; 2],
        event: 0,
        date_seconds: 0,
        date_micros: 0,
        to_module: FrameQueue::EMPTY,
        to_kernel: FrameQueue::EMPTY,
        listener_count: 0,
        listeners: [Listener::EMPTY; MAX_LISTENERS],
        dead_head: 0,
        dead_count: 0,
        dead_overflow: 0,
        dead: [0; MAX_DEAD],
        acceptable: 0,
    };
}

const _: () = {
    assert!(size_of::<Ring>() <= PAGE_SIZE as usize);
    assert!(SLOTS_IN_PAGE * size_of::<FrameSlot>() <= PAGE_SIZE as usize);
};

fn queue(ring: &mut Ring, direction: Direction) -> &mut FrameQueue {
    match direction {
        Direction::ToModule => &mut ring.to_module,
        Direction::ToKernel => &mut ring.to_kernel,
    }
}

pub fn push(ring: &mut Ring, pages: &impl Pages, direction: Direction, frame: &[u8]) -> bool {
    let queue = queue(ring, direction);
    if frame.len() > MAX_FRAME || queue.is_full() {
        return false;
    }
    // SAFETY: The other side does not look at this slot before the number changes.
    let slot = unsafe { &mut *slot(pages, direction, queue.written) };
    slot.bytes[..frame.len()].copy_from_slice(frame);
    slot.length = frame.len() as u32;
    let next = queue.written.wrapping_add(1);
    FrameQueue::store(&mut queue.written, next);
    true
}

/// Copies the next frame and keeps it in the queue. One that is too long is dropped.
pub fn peek(
    ring: &mut Ring,
    pages: &impl Pages,
    direction: Direction,
    output: &mut [u8],
) -> Option<usize> {
    loop {
        let queue = queue(ring, direction);
        if queue.is_empty() {
            return None;
        }
        // SAFETY: The other side has finished this slot.
        let slot = unsafe { &*slot(pages, direction, queue.read) };
        let length = FrameQueue::load(&slot.length) as usize;
        if length <= MAX_FRAME && length <= output.len() {
            output[..length].copy_from_slice(&slot.bytes[..length]);
            return Some(length);
        }
        discard(ring, direction);
    }
}

pub fn pop(
    ring: &mut Ring,
    pages: &impl Pages,
    direction: Direction,
    output: &mut [u8],
) -> Option<usize> {
    let length = peek(ring, pages, direction, output)?;
    discard(ring, direction);
    Some(length)
}

pub fn discard(ring: &mut Ring, direction: Direction) {
    let queue = queue(ring, direction);
    if !queue.is_empty() {
        let next = queue.read.wrapping_add(1);
        FrameQueue::store(&mut queue.read, next);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Request {
    pub number: u64,
    pub fd: u64,
    pub first: u64,
    pub second: u64,
    pub length: u32,
    pub reserved: u32,
}

pub fn request_bytes(request: &Request, payload: &[u8], output: &mut [u8]) -> Option<usize> {
    let end = REQUEST_HEADER.checked_add(payload.len())?;
    let destination = output.get_mut(..end)?;
    destination[..REQUEST_HEADER].fill(0);
    let header = unsafe {
        core::slice::from_raw_parts(
            (request as *const Request).cast::<u8>(),
            REQUEST_HEADER,
        )
    };
    destination[..REQUEST_HEADER].copy_from_slice(header);
    destination[REQUEST_HEADER..end].copy_from_slice(payload);
    Some(end)
}

pub fn parse_request(bytes: &[u8]) -> Option<(Request, &[u8])> {
    if bytes.len() < REQUEST_HEADER {
        return None;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<Request>()) };
    let length = usize::try_from(request.length).ok()?;
    if request.reserved != 0 || length > MAX_IO || bytes.len() != REQUEST_HEADER + length {
        return None;
    }
    Some((request, &bytes[REQUEST_HEADER..]))
}

pub fn response_bytes(result: i64, payload: &[u8], output: &mut [u8]) -> Option<usize> {
    let end = RESPONSE_HEADER.checked_add(payload.len())?;
    let destination = output.get_mut(..end)?;
    destination[..RESPONSE_HEADER].copy_from_slice(&result.to_ne_bytes());
    destination[RESPONSE_HEADER..end].copy_from_slice(payload);
    Some(end)
}

pub fn parse_response(bytes: &[u8]) -> Option<(i64, &[u8])> {
    if bytes.len() < RESPONSE_HEADER {
        return None;
    }
    let mut result = [0; 8];
    result.copy_from_slice(&bytes[..8]);
    Some((i64::from_ne_bytes(result), &bytes[8..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_response_keep_the_fixed_layout() {
        let request = Request { number: 30, fd: 3, first: 4, second: 5, length: 3, reserved: 0 };
        let mut bytes = [0; 128];
        let length = request_bytes(&request, b"abc", &mut bytes).unwrap();
        let (decoded, payload) = parse_request(&bytes[..length]).unwrap();
        assert_eq!(decoded.number, 30);
        assert_eq!(payload, b"abc");
        let length = response_bytes(-2, b"xyz", &mut bytes).unwrap();
        assert_eq!(parse_response(&bytes[..length]), Some((-2, &b"xyz"[..])));
    }

    #[test]
    fn rejects_bad_lengths() {
        let mut bytes = [0; 128];
        let request = Request { length: 4, ..Request::default() };
        let length = request_bytes(&request, b"abc", &mut bytes).unwrap();
        assert!(parse_request(&bytes[..length]).is_none());
        assert!(parse_response(&bytes[..7]).is_none());
    }

}

#[cfg(test)]
mod frame_tests {
    extern crate std;

    use super::*;
    use std::boxed::Box;
    use std::cell::UnsafeCell;

    struct Memory(Box<UnsafeCell<[[u64; 512]; RING_PAGES]>>);

    impl Pages for Memory {
        fn page(&self, number: usize) -> *mut u8 {
            unsafe { (self.0.get() as *mut [u64; 512]).add(number).cast() }
        }
    }

    #[test]
    fn frames_keep_their_order_when_the_numbers_wrap() {
        let memory = Memory(Box::new(UnsafeCell::new([[0; 512]; RING_PAGES])));
        let mut ring = Ring::EMPTY;
        for direction in [Direction::ToModule, Direction::ToKernel] {
            let queue = queue(&mut ring, direction);
            (queue.written, queue.read) = (u32::MAX - 2, u32::MAX - 2);
        }
        let mut output = [0; MAX_FRAME];
        for round in 0..3u8 {
            for direction in [Direction::ToModule, Direction::ToKernel] {
                for number in 0..FRAME_SLOTS as u8 {
                    let frame = [round * 50 + number + direction as u8 * 100; 60];
                    assert!(push(&mut ring, &memory, direction, &frame[..40 + number as usize]));
                }
                assert!(!push(&mut ring, &memory, direction, &[0; 60]), "it is full");
            }
            for direction in [Direction::ToModule, Direction::ToKernel] {
                for number in 0..FRAME_SLOTS as u8 {
                    let length = pop(&mut ring, &memory, direction, &mut output).unwrap();
                    assert_eq!(length, 40 + number as usize);
                    let byte = round * 50 + number + direction as u8 * 100;
                    assert!(output[..length].iter().all(|&found| found == byte));
                }
                assert_eq!(pop(&mut ring, &memory, direction, &mut output), None);
            }
        }
    }

    #[test]
    fn nonsense_from_the_other_side_does_no_harm() {
        let memory = Memory(Box::new(UnsafeCell::new([[0; 512]; RING_PAGES])));
        let mut ring = Ring::EMPTY;
        let mut output = [0; MAX_FRAME];
        ring.to_kernel.written = 1000;
        assert_eq!(peek(&mut ring, &memory, Direction::ToKernel, &mut output), None);
        ring.to_kernel = FrameQueue::EMPTY;
        assert!(push(&mut ring, &memory, Direction::ToKernel, b"damaged"));
        unsafe { (*slot(&memory, Direction::ToKernel, 0)).length = u32::MAX };
        assert!(push(&mut ring, &memory, Direction::ToKernel, b"good"));
        let length = peek(&mut ring, &memory, Direction::ToKernel, &mut output);
        assert_eq!(&output[..length.unwrap()], b"good");
    }
}
