//! Forwarding of the unchanged program network calls to the user module.

use super::module::{self, Request, RELEASE, RESPONSE_HEADER};
use super::module_kernel;
use crate::message_abi::Call;
use crate::messages;
use crate::runtime::Target;
use crate::syscall::*;

const TIMEOUT: u64 = 1000;
const SCRATCH_BYTES: usize = 2048 + module::REQUEST_HEADER + module::MAX_IO
    + module::RESPONSE_HEADER + module::MAX_IO;

const SCRATCH_SLOTS: usize = 8;

#[derive(Clone, Copy)]
struct ScratchSlot {
    used: bool,
    bytes: [u8; SCRATCH_BYTES],
}

impl ScratchSlot {
    const EMPTY: Self = Self { used: false, bytes: [0; SCRATCH_BYTES] };
}

static mut SCRATCH: [ScratchSlot; SCRATCH_SLOTS] = [ScratchSlot::EMPTY; SCRATCH_SLOTS];

struct Scratch<T: Target> {
    index: usize,
    target: core::marker::PhantomData<T>,
}

impl<T: Target> Scratch<T> {
    fn new() -> Option<Self> {
        let flags = T::interrupt_save();
        let index = unsafe { SCRATCH.iter().position(|slot| !slot.used) };
        if let Some(index) = index {
            unsafe { SCRATCH[index].used = true; }
        }
        T::interrupt_restore(flags);
        Some(Self { index: index?, target: core::marker::PhantomData })
    }

    fn parts(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        let memory = unsafe { core::ptr::addr_of_mut!(SCRATCH[self.index].bytes).cast::<u8>() };
        let payload = unsafe { core::slice::from_raw_parts_mut(memory, module::MAX_IO) };
        let request_at = module::MAX_IO;
        let response_at = request_at + module::REQUEST_HEADER + module::MAX_IO;
        let request = unsafe {
            core::slice::from_raw_parts_mut(
                memory.add(request_at),
                module::REQUEST_HEADER + module::MAX_IO,
            )
        };
        let response = unsafe {
            core::slice::from_raw_parts_mut(
                memory.add(response_at),
                module::RESPONSE_HEADER + module::MAX_IO,
            )
        };
        (payload, request, response)
    }
}

impl<T: Target> Drop for Scratch<T> {
    fn drop(&mut self) {
        let flags = T::interrupt_save();
        unsafe { SCRATCH[self.index].used = false; }
        T::interrupt_restore(flags);
    }
}
fn name() -> [u8; 32] {
    let mut name = [0; 32];
    name[..module::SERVICE.len()].copy_from_slice(module::SERVICE.as_bytes());
    name
}

#[inline(never)]
pub fn forward<T: Target>(number: u64, first: u64, second: u64, third: u64) -> Option<u64> {
    if !module_kernel::active() || !messages::service_available::<T>(module::SERVICE) {
        return None;
    }
    let known = matches!(number, SYS_NET_SOCKET | SYS_NET_BIND | SYS_NET_LISTEN | SYS_NET_ACCEPT
        | SYS_NET_RECV | SYS_NET_SEND | SYS_NET_CLOSE | SYS_NET_CONNECT | SYS_UDP_SOCKET
        | SYS_UDP_BIND | SYS_UDP_CONNECT | SYS_UDP_SEND | SYS_UDP_RECV | SYS_UDP_CLOSE
        | SYS_PING_SEND | SYS_PING_RECEIVE | SYS_NET_INFO | SYS_DNS_SERVER);
    if !known {
        return None;
    }
    // Programs look for connections after every news of the network.
    if number == SYS_NET_ACCEPT && module_kernel::nothing_to_accept(T::current_id(), first) {
        return Some(super::stack::WOULD_BLOCK as u64);
    }
    if number == SYS_NET_INFO
        && T::network(|stack| stack.info().link) != super::stack::Link::Up as u32
    {
        return None;
    }
    let Some(mut scratch) = Scratch::<T>::new() else {
        return Some((-5i64) as u64);
    };
    let (payload, request_storage, response) = scratch.parts();
    let (fd, a, b, input, output) = match number {
        SYS_NET_RECV | SYS_UDP_RECV => {
            if third > module::MAX_IO as u64 || (third != 0 && !T::writable(second, third as usize)) {
                return Some((-4i64) as u64);
            }
            (first, third, 0, &[][..], second)
        }
        SYS_NET_SEND | SYS_UDP_SEND => {
            if third > module::MAX_IO as u64 || (third != 0 && !T::user_memory(second, third as usize, false).is_some()) {
                return Some((-4i64) as u64);
            }
            let length = third as usize;
            if length != 0 && !T::copy_from_user(second, &mut payload[..length]) {
                return Some((-4i64) as u64);
            }
            (first, third, 0, &payload[..length], 0)
        }
        SYS_NET_INFO => {
            if !T::writable(first, size_of::<super::stack::Info>()) {
                return Some((-4i64) as u64);
            }
            (0, 0, 0, &[][..], first)
        }
        SYS_NET_BIND | SYS_UDP_BIND => (first, second, 0, &[][..], 0),
        SYS_NET_CONNECT | SYS_UDP_CONNECT => (first, second, third, &[][..], 0),
        SYS_PING_SEND => (0, first, second, &[][..], 0),
        _ => (first, 0, 0, &[][..], 0),
    };
    let request = Request {
        number,
        fd,
        first: a,
        second: b,
        length: input.len() as u32,
        reserved: 0,
    };
    let request_length = module::request_bytes(&request, input, &mut *request_storage)?;
    let call = Call {
        name: name(),
        input: 0,
        output: 0,
        capacity: response.len() as u64,
        length: request_length as u64,
        timeout: TIMEOUT,
        info: 0,
        share: 0,
        share_write: 0,
    };
    let answer = messages::call_forwarded::<T>(call, Some(&request_storage[..request_length]), Some(&mut *response));
    if answer < RESPONSE_HEADER as i64 {
        return Some((-1i64) as u64);
    }
    let (result, data) = module::parse_response(&response[..answer as usize])?;
    if output != 0 && !data.is_empty() && !T::copy_to_user(output, data) {
        return Some((-4i64) as u64);
    }
    if matches!(number, SYS_NET_BIND | SYS_UDP_BIND) && result == 0 {
        module_kernel::bind(T::current_id(), fd, a as u16);
    }
    if number == SYS_NET_LISTEN && result == 0 {
        module_kernel::listening(T::current_id(), fd);
    }
    if number == SYS_NET_CLOSE && result == 0 {
        module_kernel::closed(T::current_id(), fd);
    }
    Some(result as u64)
}

#[inline(never)]
pub fn release<T: Target>(pid: u32) {
    if !module_kernel::active() {
        return;
    }
    let request = Request { number: RELEASE, fd: 0, first: u64::from(pid), second: 0, length: 0, reserved: 0 };
    let mut bytes = [0; module::REQUEST_HEADER];
    let length = module::request_bytes(&request, &[], &mut bytes).unwrap();
    let mut response = [0; RESPONSE_HEADER];
    let call = Call {
        name: name(), input: 0, output: 0, capacity: response.len() as u64,
        length: length as u64, timeout: TIMEOUT, info: 0, share: 0, share_write: 0,
    };
    let _ = messages::call_forwarded::<T>(call, Some(&bytes[..length]), Some(&mut response));
    module_kernel::release::<T>(pid);
}
