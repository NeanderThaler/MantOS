//! The fixed ABI between the kernel adapter and the user-mode network stack.

pub use super::stack::MAX_FRAME;

pub const SERVICE: &str = "netstack";
pub const FRAME_SLOTS: usize = 1;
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

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct FrameQueue {
    pub head: u32,
    pub count: u32,
    pub slots: [FrameSlot; FRAME_SLOTS],
}

impl FrameQueue {
    pub const EMPTY: Self = Self {
        head: 0,
        count: 0,
        slots: [FrameSlot::EMPTY; FRAME_SLOTS],
    };

    /// The other side changes the number at any time.
    fn count(&self) -> u32 {
        unsafe { core::ptr::addr_of!(self.count).read_volatile() }
    }

    fn set_count(&mut self, count: u32) {
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        unsafe { core::ptr::addr_of_mut!(self.count).write_volatile(count) };
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }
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
    };
}

pub const RING_BYTES: usize = size_of::<Ring>();

pub fn push(queue: &mut FrameQueue, frame: &[u8]) -> bool {
    if frame.len() > MAX_FRAME || queue.count() as usize >= FRAME_SLOTS {
        return false;
    }
    let index = queue.head as usize % FRAME_SLOTS;
    let slot = &mut queue.slots[index];
    slot.bytes[..frame.len()].copy_from_slice(frame);
    slot.length = frame.len() as u32;
    queue.set_count(1);
    true
}

pub fn peek(queue: &FrameQueue, output: &mut [u8]) -> Option<usize> {
    if queue.is_empty() {
        return None;
    }
    let index = queue.head as usize % FRAME_SLOTS;
    let length = queue.slots[index].length as usize;
    if length > MAX_FRAME || length > output.len() {
        return None;
    }
    output[..length].copy_from_slice(&queue.slots[index].bytes[..length]);
    Some(length)
}

pub fn pop(queue: &mut FrameQueue, output: &mut [u8]) -> Option<usize> {
    let length = peek(queue, output)?;
    discard(queue);
    Some(length)
}

pub fn discard(queue: &mut FrameQueue) {
    if !queue.is_empty() {
        queue.head = (queue.head + 1) % FRAME_SLOTS as u32;
        queue.set_count(0);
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

    #[test]
    fn a_frame_stays_queued_until_it_is_sent() {
        let mut queue = FrameQueue::EMPTY;
        assert!(push(&mut queue, b"frame"));
        let mut output = [0; 16];
        assert_eq!(peek(&queue, &mut output), Some(5));
        assert_eq!(&output[..5], b"frame");
        assert_eq!(queue.count, 1);
        discard(&mut queue);
        assert_eq!(queue.count, 0);
        assert_eq!(peek(&queue, &mut output), None);
    }
}
