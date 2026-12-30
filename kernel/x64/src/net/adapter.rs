//! The PC side of [`mantos_core::net_adapter_abi`].

use mantos_core::net_adapter_abi::*;
use mantos_core::runtime::Target;
use mantos_core::switching::Threads;

use crate::process::Pc;

static mut BATCH: [u8; NET_ADAPTER_MAX_BATCH] = [0; NET_ADAPTER_MAX_BATCH];

fn deliver(request: &NetAdapterRequest) -> Result<i64, i64> {
    if !super::module_active() {
        return Err(NET_ADAPTER_NO_ADAPTER);
    }
    let length = usize::try_from(request.length).map_err(|_| NET_ADAPTER_INVALID)?;
    if length == 0 || length > NET_ADAPTER_MAX_BATCH {
        return Err(NET_ADAPTER_INVALID);
    }
    // SAFETY: The network lock and disabled interrupts keep this buffer private.
    let bytes = unsafe { &mut *core::ptr::addr_of_mut!(BATCH) };
    if !<Pc as Target>::copy_from_user(request.buffer, &mut bytes[..length]) {
        return Err(NET_ADAPTER_INVALID);
    }
    let count = batch_frames(&bytes[..length]).ok_or(NET_ADAPTER_INVALID)?;
    let mut offset = 0;
    for _ in 0..count {
        let frame_length = usize::from(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
        let start = offset + NET_ADAPTER_LENGTH_BYTES;
        let end = start + frame_length;
        super::with_stack(|stack| stack.receive_frame(&bytes[start..end]));
        offset = end;
    }
    Ok(count as i64)
}

fn take(request: &NetAdapterRequest) -> Result<i64, i64> {
    if !super::module_active() {
        return Err(NET_ADAPTER_NO_ADAPTER);
    }
    let capacity = usize::try_from(request.length).map_err(|_| NET_ADAPTER_INVALID)?;
    if capacity == 0
        || capacity > NET_ADAPTER_MAX_BATCH
        || !<Pc as Target>::writable(request.buffer, capacity)
    {
        return Err(NET_ADAPTER_INVALID);
    }
    super::with_stack(|stack| {
        let mut count = 0;
        let mut offset = 0usize;
        while count < NET_ADAPTER_MAX_FRAMES {
            let Some(frame) = stack.frame_to_send() else {
                break;
            };
            let mut encoded = [0; NET_ADAPTER_LENGTH_BYTES + NET_ADAPTER_MAX_FRAME];
            let Some(used) = encode_frame(&mut encoded, frame) else {
                if count == 0 {
                    return Err(NET_ADAPTER_INVALID);
                }
                break;
            };
            if used > capacity - offset {
                if count == 0 {
                    return Err(NET_ADAPTER_INVALID);
                }
                break;
            }
            let Some(destination) = request.buffer.checked_add(offset as u64) else {
                if count == 0 {
                    return Err(NET_ADAPTER_INVALID);
                }
                break;
            };
            if !<Pc as Target>::copy_to_user(destination, &encoded[..used]) {
                if count == 0 {
                    return Err(NET_ADAPTER_INVALID);
                }
                break;
            }
            stack.frame_sent();
            offset += used;
            count += 1;
        }
        Ok(count as i64)
    })
}

fn answer(address: u64) -> Result<i64, i64> {
    let mut record = [0u8; size_of::<NetAdapterRequest>()];
    if !<Pc as Target>::copy_from_user(address, &mut record) {
        return Err(NET_ADAPTER_INVALID);
    }
    // SAFETY: Every field of the record takes any bits.
    let request = unsafe { record.as_ptr().cast::<NetAdapterRequest>().read_unaligned() };
    if !valid_request(&request) {
        return Err(NET_ADAPTER_INVALID);
    }
    let pid = <Pc as Threads>::current_id();
    match request.operation {
        NET_ADAPTER_ATTACH => {
            if !super::authorized(pid) {
                return Err(NET_ADAPTER_NOT_YOURS);
            }
            super::attach_module(pid, request.mac).map(|_| 0)
        }
        NET_ADAPTER_LINK => super::set_module_link(pid, request.link == NET_ADAPTER_UP).map(|_| 0),
        NET_ADAPTER_DELIVER | NET_ADAPTER_TAKE => {
            if super::module_owner() != Some(pid) {
                return Err(NET_ADAPTER_NOT_YOURS);
            }
            if request.operation == NET_ADAPTER_DELIVER {
                deliver(&request)
            } else {
                take(&request)
            }
        }
        NET_ADAPTER_DETACH => super::detach_module(pid).map(|_| 0),
        _ => unreachable!(),
    }
}

/// Answers [`mantos_core::syscall::SYS_NET_ADAPTER`].
#[inline(never)]
pub fn call(address: u64) -> u64 {
    answer(address).unwrap_or_else(|error| error) as u64
}
