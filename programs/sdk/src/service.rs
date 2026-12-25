//! Named services and shared pages, without an allocator.

use crate::message_abi::{result, Call, MessageInfo, Receive, Reply, SharedInfo};
use crate::{call_raw, receive_raw, register_raw, reply_raw, unregister_raw};
#[cfg(not(test))]
use crate::{share_create_raw, share_discard_raw, share_map_raw, share_unmap_raw};
#[cfg(test)]
use self::service_tests::{share_create_raw, share_discard_raw, share_map_raw, share_unmap_raw};

pub use crate::message_abi::Error;

fn name(text: &str) -> Result<[u8; 32], Error> {
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 31
        || !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(Error::InvalidArgument);
    }
    let mut name = [0; 32];
    name[..bytes.len()].copy_from_slice(bytes);
    Ok(name)
}

fn attached(info: &MessageInfo) -> Option<SharedMemory> {
    (info.share != 0).then(|| SharedMemory {
        handle: info.share,
        address: 0,
        length: info.shared_length as usize,
        writable: info.share_write != 0,
    })
}

pub struct Service {
    name: [u8; 32],
    registered: bool,
}

impl Service {
    pub fn register(text: &str) -> Result<Self, Error> {
        let name = name(text)?;
        let value = register_raw(name.as_ptr());
        result(value)?;
        Ok(Self { name, registered: true })
    }

    /// Registers a managed service and marks it ready to the module manager.
    pub fn register_module(text: &str) -> Result<Self, Error> {
        let name = name(text)?;
        result(crate::module::register(&name))?;
        Ok(Self { name, registered: true })
    }

    /// Opens an existing service without taking ownership of its registration.
    pub fn open(text: &str) -> Result<Self, Error> {
        let name = name(text)?;
        Ok(Self { name, registered: false })
    }

    /// Reports that this managed service is still alive.
    pub fn alive(&self) -> Result<(), Error> {
        result(crate::module::heartbeat(&self.name)).map(|_| ())
    }

    pub fn receive(&self, buffer: &mut [u8], timeout: u64) -> Result<Request<'_>, Error> {
        if buffer.len() > 4096 {
            return Err(Error::InvalidArgument);
        }
        let mut info = MessageInfo::default();
        let call = Receive {
            name: self.name,
            output: buffer.as_mut_ptr() as u64,
            capacity: buffer.len() as u64,
            timeout,
            info: &mut info as *mut _ as u64,
        };
        result(receive_raw((&call as *const Receive).cast()))?;
        Ok(Request {
            service: self,
            number: info.number,
            caller: info.caller as u32,
            length: info.length as usize,
            shared: attached(&info),
        })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.registered {
            let _ = unregister_raw(self.name.as_ptr());
        }
    }
}

pub struct Request<'a> {
    service: &'a Service,
    number: u64,
    caller: u32,
    length: usize,
    shared: Option<SharedMemory>,
}

impl Request<'_> {
    pub fn caller(&self) -> u32 {
        self.caller
    }
    pub fn len(&self) -> usize {
        self.length
    }
    pub fn take_shared(&mut self) -> Option<SharedMemory> {
        self.shared.take()
    }

    pub fn reply(self, answer: &[u8]) -> Result<(), Error> {
        self.reply_inner(answer, 0, false)
    }

    pub fn reply_shared(
        self,
        answer: &[u8],
        shared: &SharedMemory,
        writable: bool,
    ) -> Result<(), Error> {
        self.reply_inner(answer, shared.handle, writable)
    }

    fn reply_inner(self, answer: &[u8], share: u64, writable: bool) -> Result<(), Error> {
        if answer.len() > 4096 {
            return Err(Error::InvalidArgument);
        }
        let call = Reply {
            name: self.service.name,
            request: self.number,
            input: answer.as_ptr() as u64,
            length: answer.len() as u64,
            share,
            share_write: writable as u64,
        };
        result(reply_raw((&call as *const Reply).cast())).map(|_| ())
    }
}

pub struct CallResult {
    pub length: usize,
    pub shared: Option<SharedMemory>,
}

pub fn call(
    name: &str,
    request: &[u8],
    answer: &mut [u8],
    timeout: u64,
) -> Result<CallResult, Error> {
    call_inner(name, request, answer, timeout, 0, false)
}

pub fn call_shared(
    name: &str,
    request: &[u8],
    answer: &mut [u8],
    timeout: u64,
    shared: &SharedMemory,
    writable: bool,
) -> Result<CallResult, Error> {
    call_inner(name, request, answer, timeout, shared.handle, writable)
}

fn call_inner(
    text: &str,
    request: &[u8],
    answer: &mut [u8],
    timeout: u64,
    share: u64,
    writable: bool,
) -> Result<CallResult, Error> {
    if request.len() > 4096 || answer.len() > 4096 {
        return Err(Error::InvalidArgument);
    }
    let mut info = MessageInfo::default();
    let call = Call {
        name: name(text)?,
        input: request.as_ptr() as u64,
        output: answer.as_mut_ptr() as u64,
        capacity: answer.len() as u64,
        length: request.len() as u64,
        timeout,
        info: &mut info as *mut _ as u64,
        share,
        share_write: writable as u64,
    };
    let length = result(call_raw((&call as *const Call).cast()))?;
    Ok(CallResult {
        length: length as usize,
        shared: attached(&info),
    })
}

pub struct SharedMemory {
    handle: u64,
    address: u64,
    length: usize,
    writable: bool,
}

fn discard(handle: u64) {
    let _ = share_discard_raw(handle);
}

impl SharedMemory {
    pub fn create(length: usize) -> Result<Self, Error> {
        if length == 0 || length > 16 * 1024 * 1024 {
            return Err(Error::InvalidArgument);
        }
        let mut info = SharedInfo::default();
        let status = share_create_raw(length, &mut info);
        if status == Error::Busy as i64 && info.handle != 0 {
            discard(info.handle);
            return Err(Error::Busy);
        }
        result(status)?;
        Ok(Self {
            handle: info.handle,
            address: info.address,
            length: info.length as usize,
            writable: true,
        })
    }

    pub fn map(&mut self) -> Result<(), Error> {
        if self.handle == 0 || self.address != 0 {
            return Err(Error::InvalidHandle);
        }
        let address = result(share_map_raw(self.handle))?;
        self.address = address as u64;
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.length
    }
    pub fn as_slice(&self) -> &[u8] {
        if self.address == 0 {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.address as *const u8, self.length) }
    }
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        if self.address == 0 || !self.writable {
            return None;
        }
        Some(unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, self.length) })
    }

    pub fn close(&mut self) -> Result<(), Error> {
        if self.handle == 0 {
            self.address = 0;
            return Ok(());
        }
        result(share_unmap_raw(self.handle))?;
        self.handle = 0;
        self.address = 0;
        Ok(())
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        if self.handle != 0 {
            discard(self.handle);
        }
    }
}

#[cfg(test)]
mod service_tests {
    use super::SharedMemory;
    use crate::message_abi::{Error, SharedInfo};
    use std::cell::Cell;
    use std::thread_local;

    thread_local! {
        static CREATE_STATUS: Cell<i64> = Cell::new(0);
        static CREATE_HANDLE: Cell<u64> = Cell::new(1);
        static MAP_STATUS: Cell<i64> = Cell::new(0x2000);
        static UNMAP_STATUS: Cell<i64> = Cell::new(0);
        static DISCARD_STATUS: Cell<i64> = Cell::new(0);
        static UNMAP_CALLS: Cell<usize> = Cell::new(0);
        static DISCARD_CALLS: Cell<usize> = Cell::new(0);
    }

    fn reset() {
        CREATE_STATUS.with(|value| value.set(0));
        CREATE_HANDLE.with(|value| value.set(1));
        MAP_STATUS.with(|value| value.set(0x2000));
        UNMAP_STATUS.with(|value| value.set(0));
        DISCARD_STATUS.with(|value| value.set(0));
        UNMAP_CALLS.with(|value| value.set(0));
        DISCARD_CALLS.with(|value| value.set(0));
    }

    pub(super) fn share_create_raw(length: usize, output: *mut SharedInfo) -> i64 {
        let status = CREATE_STATUS.with(Cell::get);
        unsafe {
            output.write(SharedInfo {
                handle: CREATE_HANDLE.with(Cell::get),
                address: 0x1000,
                length: length as u64,
            });
        }
        status
    }

    pub(super) fn share_map_raw(_handle: u64) -> i64 {
        MAP_STATUS.with(Cell::get)
    }

    pub(super) fn share_unmap_raw(_handle: u64) -> i64 {
        UNMAP_CALLS.with(|value| value.set(value.get() + 1));
        UNMAP_STATUS.with(Cell::get)
    }

    pub(super) fn share_discard_raw(_handle: u64) -> i64 {
        DISCARD_CALLS.with(|value| value.set(value.get() + 1));
        DISCARD_STATUS.with(Cell::get)
    }

    #[test]
    fn close_invalidates_address_and_preserves_busy_retry() {
        reset();
        let mut shared = SharedMemory::create(4096).unwrap();
        assert_eq!(shared.as_slice().len(), 4096);
        assert!(shared.as_mut_slice().is_some());

        UNMAP_STATUS.with(|value| value.set(Error::Busy as i64));
        assert_eq!(shared.close(), Err(Error::Busy));
        assert_eq!(shared.as_slice().len(), 4096);

        UNMAP_STATUS.with(|value| value.set(0));
        shared.close().unwrap();
        assert!(shared.as_slice().is_empty());
        assert!(shared.as_mut_slice().is_none());
        assert_eq!(shared.map(), Err(Error::InvalidHandle));
        shared.close().unwrap();
    }

    #[test]
    fn drop_and_failed_create_make_one_discard_attempt() {
        reset();
        UNMAP_STATUS.with(|value| value.set(Error::Busy as i64));
        DISCARD_STATUS.with(|value| value.set(Error::Busy as i64));
        let shared = SharedMemory::create(4096).unwrap();
        drop(shared);
        assert_eq!(DISCARD_CALLS.with(Cell::get), 1);
        assert_eq!(UNMAP_CALLS.with(Cell::get), 0);

        reset();
        CREATE_STATUS.with(|value| value.set(Error::Busy as i64));
        DISCARD_STATUS.with(|value| value.set(Error::Busy as i64));
        assert!(matches!(SharedMemory::create(4096), Err(Error::Busy)));
        assert_eq!(DISCARD_CALLS.with(Cell::get), 1);
        assert_eq!(UNMAP_CALLS.with(Cell::get), 0);
    }
}
