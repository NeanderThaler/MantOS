//! The USB device which `/MantOS/conf/devices.yml` gives to a module, and the
//! call with which only that module uses it ([`mantos_core::usb_abi`]).
//!
//! No step here waits while it holds the controller, except to change what the
//! device is, so that the timer goes on reading keyboard and mouse. A process
//! may be stopped while it waits: it holds nothing then.

use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mantos_core::runtime::Target;
use mantos_core::sched::EVENT_OTHER;
use mantos_core::settings;
use mantos_core::switching::{Hardware, Threads};
use mantos_core::usb::Error;
use mantos_core::usb_abi::*;

use super::*;

struct Entry {
    module: [u8; 31],
    length: usize,
    vendor: u16,
    product: u16,
}

/// Written by [`configure`] before the controller is taken over, and only read
/// afterwards: `report` does both, once.
static mut ENTRY: Option<Entry> = None;
/// The process which has opened the device; 0 without one.
static OWNER: AtomicU32 = AtomicU32::new(0);
/// Counts the openings and unplugs, so that an old handle is not used again.
static HANDLE: AtomicU32 = AtomicU32::new(0);
/// The owner has ended; the device is released by [`service`] or the next open.
static ENDED: AtomicBool = AtomicBool::new(false);

/// Reads the entry. Only the shell thread may call this.
pub(super) fn configure() {
    // SAFETY: Only the shell thread reads settings once the system runs, and
    // nothing reads `ENTRY` before the controller is ready.
    unsafe {
        let entry = settings::load::<Pc, _>(settings::DEVICES, &mut Console, |text| {
            settings::device_entry(text).map(|entry| {
                let mut module = [0; 31];
                module[..entry.module.len()].copy_from_slice(entry.module.as_bytes());
                Entry {
                    module,
                    length: entry.module.len(),
                    vendor: entry.vendor,
                    product: entry.product,
                }
            })
        });
        *addr_of_mut!(ENTRY) = entry;
    }
}

fn entry() -> Option<&'static Entry> {
    // SAFETY: See `ENTRY`.
    unsafe { (*addr_of!(ENTRY)).as_ref() }
}

/// The module to which a device belongs, if any.
pub fn module() -> Option<&'static str> {
    entry().and_then(|entry| core::str::from_utf8(&entry.module[..entry.length]).ok())
}

/// Whether this is the device of the module.
pub(super) fn wanted(vendor: u16, product: u16) -> bool {
    entry().is_some_and(|entry| entry.vendor == vendor && entry.product == product)
}

/// Called while a process ends, with interrupts disabled. Nothing is waited for
/// here; the transfers are stopped later, and no buffer is used before.
pub fn process_ended(id: u32) {
    if id != 0 && OWNER.load(Ordering::Acquire) == id {
        ENDED.store(true, Ordering::Release);
        crate::sched::notify(EVENT_OTHER);
    }
}

/// Lets pending interrupts happen.
fn window() {
    let saved = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::enable_interrupts();
    for _ in 0..64 {
        core::hint::spin_loop();
    }
    let _ = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::interrupt_restore(saved);
}

/// The controller for a short step, with interrupts disabled.
fn with<R>(operation: impl FnOnce(&mut Controller) -> R) -> Result<R, i64> {
    if !READY.load(Ordering::Acquire) {
        return Err(USB_NO_DEVICE);
    }
    let saved = <Pc as Hardware>::interrupt_save();
    let start = timer::ticks();
    let guard = loop {
        match BusyGuard::new() {
            Ok(guard) => break Some(guard),
            Err(_) if timer::ticks().wrapping_sub(start) > TIME_LIMIT => break None,
            // Another thread has it; let it go on.
            Err(_) => {
                <Pc as Threads>::wait_event_kind(1, EVENT_OTHER);
            }
        }
    };
    let result = guard.map(|_busy| {
        // SAFETY: The guard is held, and no other thread runs.
        let controller = unsafe { &mut *addr_of_mut!(CONTROLLER) };
        controller.as_mut().map(operation)
    });
    <Pc as Hardware>::interrupt_restore(saved);
    result.ok_or(USB_BUSY)?.ok_or(USB_NO_DEVICE)
}

/// The controller for a change of the device, which waits for it. Interrupts
/// are enabled, so that its time limits work, but no other thread runs, as
/// storage on the same controller would fail meanwhile. The keyboard and the
/// mouse are read by the waits themselves.
fn exclusive<R>(operation: impl FnOnce(&mut Controller) -> R) -> Result<R, i64> {
    let saved = <Pc as Hardware>::interrupt_save();
    let result = with(|controller| {
        crate::sched::hold();
        <Pc as Hardware>::enable_interrupts();
        let result = operation(controller);
        let _ = <Pc as Hardware>::interrupt_save();
        result
    });
    if result.is_ok() {
        crate::sched::release();
    }
    <Pc as Hardware>::interrupt_restore(saved);
    result
}

fn runs(pid: u32) -> bool {
    module().is_some_and(|name| mantos_core::modules::runs::<Pc>(name, pid))
}

/// Releases the device of a process which has ended, and of one which was unplugged.
fn settle(controller: &mut Controller) {
    let owner = OWNER.load(Ordering::Acquire);
    if owner != 0 && (ENDED.load(Ordering::Acquire) || !runs(owner)) {
        controller.drop_device();
        OWNER.store(0, Ordering::Release);
        ENDED.store(false, Ordering::Release);
    }
    if controller.unplugged() {
        HANDLE.fetch_add(1, Ordering::AcqRel);
        controller.drop_device();
        let _ = writeln!(Console, "usb: the device of the module was unplugged");
    }
}

/// Called by the shell thread when something may have happened.
pub fn service() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    if entry().is_none() {
        let _ = exclusive(|controller| controller.hotplug());
        return;
    }
    let owner = OWNER.load(Ordering::Acquire);
    let gone = owner != 0 && (ENDED.load(Ordering::Acquire) || !runs(owner));
    if gone || with(|controller| controller.unplugged()) == Ok(true) {
        let _ = exclusive(settle);
    }
    let _ = exclusive(|controller| controller.hotplug());
}

fn open(pid: u32, request: &UsbRequest) -> Result<i64, i64> {
    let size = size_of::<UsbInfo>();
    if request.length < size as u64 || !<Pc as Target>::writable(request.buffer, size) {
        return Err(USB_INVALID);
    }
    let handle = exclusive(|controller| {
        settle(controller);
        let owner = OWNER.load(Ordering::Acquire);
        if owner != 0 && owner != pid {
            return Err(USB_BUSY);
        }
        if controller.device.is_none() {
            controller.attach();
        }
        let device = controller.device.as_ref().ok_or(USB_NO_DEVICE)?;
        if device.broken {
            return Err(USB_FAILED);
        }
        let mut info = UsbInfo {
            vendor: device.vendor,
            product: device.product,
            speed: device.speed as u8,
            ..UsbInfo::default()
        };
        for (index, endpoint) in device.endpoints.iter().flatten().enumerate() {
            info.endpoints[index] = UsbEndpoint {
                address: endpoint.address,
                reserved: 0,
                packet: endpoint.packet,
            };
            info.endpoint_count = index as u8 + 1;
        }
        // Handles are positive.
        let handle = (HANDLE.fetch_add(1, Ordering::AcqRel) + 1) & 0x7fff_ffff;
        HANDLE.store(handle, Ordering::Release);
        OWNER.store(pid, Ordering::Release);
        Ok((handle, info))
    })??;
    let (handle, info) = handle;
    // SAFETY: The record has no padding.
    let bytes = unsafe { core::slice::from_raw_parts(addr_of!(info).cast::<u8>(), size) };
    if !<Pc as Target>::copy_to_user(request.buffer, bytes) {
        return Err(USB_INVALID);
    }
    Ok(i64::from(handle))
}

/// The device of this handle, or why it cannot be used.
fn check(controller: &Controller, handle: u32) -> Result<(), i64> {
    if ENDED.load(Ordering::Acquire) || HANDLE.load(Ordering::Acquire) != handle {
        return Err(USB_GONE);
    }
    match controller.device.as_ref() {
        Some(device) if device.broken => Err(USB_FAILED),
        Some(_) if !controller.unplugged() => Ok(()),
        _ => Err(USB_GONE),
    }
}

/// One step with the device of this handle.
fn step<R>(
    handle: u32,
    operation: impl FnOnce(&mut Controller) -> Result<R, i64>,
) -> Result<R, i64> {
    with(|controller| {
        check(controller, handle)?;
        if controller.poll_inner() {
            crate::sched::notify(mantos_core::sched::EVENT_KEY);
        }
        operation(controller)
    })?
}

fn failed(error: Error) -> i64 {
    match error {
        Error::Stall => USB_STALL,
        Error::Unsupported => USB_INVALID,
        Error::Disconnected => USB_GONE,
        _ => USB_FAILED,
    }
}

/// Waits until `done` gives a result, at most for the time limit.
fn finished<R>(
    handle: u32,
    mut done: impl FnMut(&mut Controller) -> Result<Option<R>, i64>,
) -> Result<R, i64> {
    let start = timer::ticks();
    loop {
        if let Some(result) = step(handle, &mut done)? {
            return Ok(result);
        }
        let waited = timer::ticks().wrapping_sub(start);
        if waited > TIME_LIMIT {
            return Err(USB_TIMEOUT);
        }
        // Most transfers are done at once.
        if waited < 2 {
            window();
        } else {
            <Pc as Threads>::wait_event_kind(1, EVENT_OTHER);
        }
    }
}

/// The bytes of a buffer of the kernel's, to copy from or to the caller.
///
/// # Safety
/// `page` must be a page of the device, and the controller must be held.
unsafe fn bytes<'a>(page: u64, length: usize) -> &'a mut [u8] {
    core::slice::from_raw_parts_mut(pointer::<u8>(page, 0), length.min(USB_TRANSFER_BYTES))
}

fn control(request: &UsbRequest) -> Result<i64, i64> {
    let setup = request.setup;
    let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
    let input = setup[0] & 0x80 != 0;
    if !usb_request_allowed(setup)
        || length > USB_TRANSFER_BYTES
        || request.length != length as u64
        || (input && length != 0 && !<Pc as Target>::writable(request.buffer, length))
    {
        return Err(USB_INVALID);
    }
    step(request.handle, |controller| {
        let waiting = controller.device.as_ref().and_then(|device| device.waiting.as_ref());
        if waiting.is_some_and(|transfer| transfer.result.is_none()) {
            return Err(USB_BUSY);
        }
        let buffer = controller.control_buffer().ok_or(USB_GONE)?;
        // SAFETY: A page of the device, which no transfer uses now.
        let data = unsafe { bytes(buffer, length) };
        if !input && length != 0 && !<Pc as Target>::copy_from_user(request.buffer, data) {
            return Err(USB_INVALID);
        }
        controller.control_start(setup).map_err(failed)
    })?;
    let result = finished(request.handle, |controller| {
        let device = controller.device.as_mut().ok_or(USB_GONE)?;
        let Some(result) = device.waiting.as_ref().and_then(|transfer| transfer.result) else {
            return Ok(None);
        };
        device.waiting = None;
        let buffer = controller.control_buffer().ok_or(USB_GONE)?;
        let done = match result {
            Ok(actual) if input && actual != 0 => {
                // SAFETY: The transfer into the page is done.
                let data = unsafe { bytes(buffer, actual) };
                if <Pc as Target>::copy_to_user(request.buffer, data) {
                    Ok(Ok(actual as i64))
                } else {
                    Err(USB_INVALID)
                }
            }
            Ok(actual) => Ok(Ok(actual as i64)),
            Err(code) => Ok(Err(code)),
        };
        physical::zero_page(buffer);
        done.map(Some)
    });
    match result? {
        Ok(actual) => Ok(actual),
        Err(code) => {
            exclusive(|controller| controller.recover_control())?;
            Err(if code == STALLED { USB_STALL } else { USB_FAILED })
        }
    }
}

fn send(request: &UsbRequest) -> Result<i64, i64> {
    let address = u8::try_from(request.endpoint).map_err(|_| USB_INVALID)?;
    let length = usize::try_from(request.length).map_err(|_| USB_INVALID)?;
    if address & 0x80 != 0 || length == 0 || length > USB_TRANSFER_BYTES {
        return Err(USB_INVALID);
    }
    step(request.handle, |controller| {
        if controller.sending(address).map_err(failed)? {
            return Err(USB_BUSY);
        }
        // One which ran out of time before may have ended since.
        let _ = controller.take_sent(address);
        let buffer = controller.endpoint(address).map_err(failed)?.buffer;
        // SAFETY: A page of the device, which no transfer uses now.
        let data = unsafe { bytes(buffer, length) };
        if !<Pc as Target>::copy_from_user(request.buffer, data) {
            data.fill(0);
            return Err(USB_INVALID);
        }
        controller.queue_out(address, length).map_err(failed)
    })?;
    finished(request.handle, |controller| {
        let moved = controller.take_sent(address).map_err(failed)?;
        Ok(moved.map(|moved| moved as i64))
    })
}

fn listen(request: &UsbRequest) -> Result<i64, i64> {
    let address = u8::try_from(request.endpoint).map_err(|_| USB_INVALID)?;
    // The pages of the input buffers are allocated here.
    step(request.handle, |controller| controller.listen(address).map_err(failed))?;
    Ok(0)
}

fn receive(request: &UsbRequest) -> Result<i64, i64> {
    let address = u8::try_from(request.endpoint).map_err(|_| USB_INVALID)?;
    if request.length < USB_TRANSFER_BYTES as u64
        || !<Pc as Target>::writable(request.buffer, USB_TRANSFER_BYTES)
    {
        return Err(USB_INVALID);
    }
    step(request.handle, |controller| {
        if !controller.listening(address) {
            return Err(USB_INVALID);
        }
        let Some((index, buffer, result)) = controller.take_received() else {
            return Ok(0);
        };
        let moved = result.map_err(failed)?;
        // SAFETY: The controller has finished with this buffer until it is queued.
        let data = unsafe { bytes(buffer, moved) };
        let copied = moved == 0 || <Pc as Target>::copy_to_user(request.buffer, data);
        data.fill(0);
        controller.post(index).map_err(failed)?;
        if copied {
            Ok(moved as i64)
        } else {
            Err(USB_INVALID)
        }
    })
}

fn answer(address: u64) -> Result<i64, i64> {
    let mut record = [0u8; size_of::<UsbRequest>()];
    if !<Pc as Target>::copy_from_user(address, &mut record) {
        return Err(USB_INVALID);
    }
    // SAFETY: Every field of the record takes any bits.
    let request = unsafe { record.as_ptr().cast::<UsbRequest>().read_unaligned() };
    if request.version != USB_VERSION {
        return Err(USB_INVALID);
    }
    let pid = <Pc as Threads>::current_id();
    if !runs(pid) {
        return Err(USB_NOT_YOURS);
    }
    if request.operation == USB_OPEN {
        return open(pid, &request);
    }
    if OWNER.load(Ordering::Acquire) != pid {
        return Err(USB_NOT_YOURS);
    }
    match request.operation {
        USB_CONTROL => control(&request),
        USB_SEND => send(&request),
        USB_LISTEN => listen(&request),
        USB_RECEIVE => receive(&request),
        // Stops everything, resets the port and reads the device again. The
        // handle stays.
        USB_RESET => exclusive(|controller| {
            check(controller, request.handle)?;
            controller.drop_device();
            if controller.device.is_none() {
                controller.attach();
            }
            match controller.device.as_ref() {
                Some(device) if !device.broken => Ok(0),
                _ => Err(USB_NO_DEVICE),
            }
        })?,
        USB_CLOSE => exclusive(|controller| {
            if HANDLE.load(Ordering::Acquire) != request.handle {
                return Err(USB_GONE);
            }
            controller.drop_device();
            OWNER.store(0, Ordering::Release);
            Ok(0)
        })?,
        _ => Err(USB_INVALID),
    }
}

/// Answers [`mantos_core::syscall::SYS_USB`], with interrupts disabled.
#[inline(never)]
pub fn call(address: u64) -> u64 {
    answer(address).unwrap_or_else(|error| error) as u64
}
