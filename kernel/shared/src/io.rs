//! Standard input, output and error streams for processes.
//!
//! A pipe and a redirected file each occupy one allocator page. Pipe data is a
//! ring in the rest of that page. Handles are transferred by the new start call;
//! ordinary child processes retain the streams they inherit.

use crate::console;
use crate::console::Console;
use crate::process::Streams;
use crate::runtime::{
    self, Target, ERROR_FULL, ERROR_INVALID, ERROR_NO_MEMORY, ERROR_NOT_FOUND,
};
use crate::sched::EVENT_KEY;
use crate::syscall::{self, PATH_CAPACITY};
use crate::terminal_calls;

#[cfg(test)]
extern crate std;

use crate::pages::PAGE_SIZE;

const PAGE: usize = PAGE_SIZE as usize;
const IO_CHUNK: usize = 1024;
pub const FILE_CHUNK: usize = 1024 * 1024;
const PIPE_FLAG: u32 = 0x8000_0000;
const FILE_FLAG: u32 = 0x4000_0000;
const FLAG_MASK: u32 = 0xf000_0000;
const PIPE_ID_MASK: u32 = 0x00ff_ffff;
const FILE_ID_MASK: u32 = 0x0fff_ffff;
const WRITE_END: u32 = 1;
const MAX_OPEN_FILES: usize = 64;

pub const FILE_OPEN_READ: u64 = 1;
pub const FILE_OPEN_WRITE: u64 = 2;
pub const FILE_OPEN_CREATE: u64 = 4;
pub const FILE_OPEN_EXCLUSIVE: u64 = 8;
pub const FILE_OPEN_TRUNCATE: u64 = 16;
pub const FILE_OPEN_APPEND: u64 = 32;
const FILE_OPEN_FLAGS: u64 = FILE_OPEN_READ | FILE_OPEN_WRITE | FILE_OPEN_CREATE
    | FILE_OPEN_EXCLUSIVE | FILE_OPEN_TRUNCATE | FILE_OPEN_APPEND;
pub const FILE_STATUS_FILE: u64 = 1;
pub const FILE_STATUS_DIRECTORY: u64 = 2;

pub const STREAM_CONSOLE: u64 = 0;
pub const STREAM_PIPE: u64 = 1;
pub const STREAM_FILE_INPUT: u64 = 2;
pub const STREAM_FILE_OUTPUT: u64 = 3;
pub const STREAM_FILE_APPEND: u64 = 4;
pub const STREAM_NULL: u64 = 5;
const NULL_HANDLE: u32 = u32::MAX;

const ERROR_WOULD_BLOCK: i64 = -2;
const ERROR_IO: i64 = -3;
const ERROR_PIPE_INVALID: i64 = -1;
const ERROR_PIPE_CLOSED: i64 = -3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StreamSpec {
    pub kind: u64,
    pub handle: u64,
    pub path: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StartOptions {
    pub path: u64,
    pub argv: u64,
    pub argc: u64,
    pub input: StreamSpec,
    pub output: StreamSpec,
    pub error: StreamSpec,
    pub group: u64,
}

#[repr(C)]
pub struct StartResult {
    pub pid: u32,
    pub error: i32,
    pub group: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FileRequest {
    pub position: u64,
    pub length: u64,
}

#[repr(C)]
pub struct FileStatus {
    pub size: u64,
    pub kind: u64,
    pub time: u64,
}

#[repr(C)]
struct Pipe {
    next: *mut Pipe,
    page: u64,
    id: u32,
    read_owner: u32,
    write_owner: u32,
    readers: u32,
    writers: u32,
    head: u32,
    tail: u32,
    len: u32,
}

impl Pipe {
    const fn new(id: u32, owner: u32) -> Self {
        Self {
            next: core::ptr::null_mut(),
            page: 0,
            id,
            read_owner: owner,
            write_owner: owner,
            readers: 1,
            writers: 1,
            head: 0,
            tail: 0,
            len: 0,
        }
    }
}

#[repr(C)]
struct File {
    next: *mut File,
    page: u64,
    id: u32,
    refs: u32,
    owner: u32,
    mode: u32,
    access: u32,
    offset: u64,
    identity: u64,
    opened: bool,
    valid: bool,
    path_length: u32,
    path: [u8; PATH_CAPACITY],
}

impl File {
    fn new(id: u32, path: &str, mode: u32) -> Self {
        let mut stored = [0; PATH_CAPACITY];
        stored[..path.len()].copy_from_slice(path.as_bytes());
        Self {
            next: core::ptr::null_mut(),
            page: 0,
            id,
            refs: 1,
            owner: 0,
            mode,
            access: 0,
            offset: 0,
            identity: 0,
            opened: false,
            valid: true,
            path_length: path.len() as u32,
            path: stored,
        }
    }
}

pub struct Io {
    pipes: *mut Pipe,
    files: *mut File,
    next_id: u32,
    changed: bool,
}

impl Io {
    pub const fn new() -> Self {
        Self {
            pipes: core::ptr::null_mut(),
            files: core::ptr::null_mut(),
            next_id: 0,
            changed: false,
        }
    }
}

#[cfg(not(test))]
static mut IO: Io = Io::new();

#[cfg(test)]
std::thread_local! {
    static IO: *mut Io = std::boxed::Box::into_raw(std::boxed::Box::new(Io::new()));
}

fn io() -> *mut Io {
    #[cfg(not(test))]
    {
        core::ptr::addr_of_mut!(IO)
    }
    #[cfg(test)]
    {
        IO.with(|io| *io)
    }
}

fn locked<T: Target, R>(operation: impl FnOnce(&mut Io) -> R) -> R {
    let saved = T::interrupt_save();
    let result = operation(unsafe { &mut *io() });
    let changed = unsafe { (*io()).changed };
    unsafe { (*io()).changed = false };
    if changed {
        T::notify(EVENT_KEY);
    }
    T::interrupt_restore(saved);
    result
}

fn id_in_use(io: &Io, id: u32) -> bool {
    let mut pipe = io.pipes;
    while !pipe.is_null() {
        if unsafe { (*pipe).id } == id {
            return true;
        }
        pipe = unsafe { (*pipe).next };
    }
    let mut file = io.files;
    while !file.is_null() {
        if unsafe { (*file).id } == id {
            return true;
        }
        file = unsafe { (*file).next };
    }
    false
}

fn next_id(io: &mut Io, mask: u32) -> Option<u32> {
    let first = if io.next_id == 0 || io.next_id >= mask {
        1
    } else {
        io.next_id + 1
    };
    let mut id = first;
    loop {
        if !id_in_use(io, id) {
            io.next_id = id;
            return Some(id);
        }
        id = if id >= mask { 1 } else { id + 1 };
        if id == first {
            return None;
        }
    }
}

fn pipe_handle(id: u32, end: u32) -> u32 {
    PIPE_FLAG | (id << 1) | end
}

fn file_handle(id: u32) -> u32 {
    FILE_FLAG | id
}

fn pipe_id(handle: u32) -> Option<usize> {
    (handle & FLAG_MASK == PIPE_FLAG).then_some(((handle & PIPE_ID_MASK) >> 1) as usize)
}

fn file_id(handle: u32) -> Option<usize> {
    (handle & FLAG_MASK == FILE_FLAG).then_some((handle & FILE_ID_MASK) as usize)
}

fn find_pipe(io: &mut Io, handle: u32) -> Option<*mut Pipe> {
    let id = pipe_id(handle)? as u32;
    let mut place = io.pipes;
    while !place.is_null() {
        if unsafe { (*place).id } == id {
            return Some(place);
        }
        place = unsafe { (*place).next };
    }
    None
}

fn find_file(io: &mut Io, handle: u32) -> Option<*mut File> {
    let id = file_id(handle)? as u32;
    let mut place = io.files;
    while !place.is_null() {
        if unsafe { (*place).id } == id {
            return Some(place);
        }
        place = unsafe { (*place).next };
    }
    None
}

fn pipe_data(pipe: *mut Pipe) -> *mut u8 {
    unsafe { (pipe as *mut u8).add(size_of::<Pipe>()) }
}

fn pipe_capacity() -> usize {
    PAGE - size_of::<Pipe>()
}

fn free_pipe<T: Target>(io: &mut Io, pipe: *mut Pipe) {
    let mut link = &mut io.pipes as *mut *mut Pipe;
    while !unsafe { *link }.is_null() {
        if unsafe { *link } == pipe {
            unsafe { *link = (*pipe).next };
            T::free_page(unsafe { (*pipe).page });
            return;
        }
        link = unsafe { &mut (**link).next };
    }
}

fn free_file<T: Target>(io: &mut Io, file: *mut File) {
    let mut link = &mut io.files as *mut *mut File;
    while !unsafe { *link }.is_null() {
        if unsafe { *link } == file {
            unsafe { *link = (*file).next };
            T::free_page(unsafe { (*file).page });
            return;
        }
        link = unsafe { &mut (**link).next };
    }
}

fn maybe_free_pipe<T: Target>(io: &mut Io, pipe: *mut Pipe) {
    if unsafe { (*pipe).readers == 0 && (*pipe).writers == 0 } {
        free_pipe::<T>(io, pipe);
    }
}

fn create_pipe<T: Target>() -> Option<[u32; 2]> {
    let owner = T::current_id();
    let page = T::allocate_page()?;
    if !T::zero_page(page) {
        T::free_page(page);
        return None;
    }
    let Some(pipe) = T::page_pointer(page).map(|pointer| pointer as *mut Pipe) else {
        T::free_page(page);
        return None;
    };
    let handles = locked::<T, _>(|io| {
        let id = next_id(io, PIPE_ID_MASK >> 1)?;
        unsafe {
            pipe.write(Pipe::new(id, owner));
            (*pipe).page = page;
            (*pipe).next = io.pipes;
            io.pipes = pipe;
            (*io).changed = true;
        }
        Some([pipe_handle(id, 0), pipe_handle(id, WRITE_END)])
    });
    if handles.is_none() {
        T::free_page(page);
    }
    handles
}

fn create_file<T: Target>(path: &str, mode: u32) -> Option<u32> {
    let page = T::allocate_page()?;
    if !T::zero_page(page) {
        T::free_page(page);
        return None;
    }
    let Some(file) = T::page_pointer(page).map(|pointer| pointer as *mut File) else {
        T::free_page(page);
        return None;
    };
    let handle = locked::<T, _>(|io| {
        let id = next_id(io, FILE_ID_MASK)?;
        unsafe {
            file.write(File::new(id, path, mode));
            (*file).page = page;
            (*file).next = io.files;
            io.files = file;
            (*io).changed = true;
        }
        Some(file_handle(id))
    });
    if handle.is_none() {
        T::free_page(page);
    }
    handle
}

fn retain_handle(io: &mut Io, handle: u32) {
    if let Some(pipe) = find_pipe(io, handle) {
        if handle & WRITE_END != 0 {
            unsafe { (*pipe).writers = (*pipe).writers.saturating_add(1) };
        } else {
            unsafe { (*pipe).readers = (*pipe).readers.saturating_add(1) };
        }
    } else if let Some(file) = find_file(io, handle) {
        unsafe { (*file).refs = (*file).refs.saturating_add(1) };
    }
}

fn release_handle<T: Target>(io: &mut Io, handle: u32, owner: u32) {
    if let Some(pipe) = find_pipe(io, handle) {
        let write = handle & WRITE_END != 0;
        if write {
            if unsafe { (*pipe).write_owner == owner } {
                unsafe { (*pipe).write_owner = 0 };
            }
            unsafe { (*pipe).writers = (*pipe).writers.saturating_sub(1) };
            if unsafe { (*pipe).writers == 0 } {
                unsafe { (*pipe).write_owner = 0 };
            }
        } else {
            if unsafe { (*pipe).read_owner == owner } {
                unsafe { (*pipe).read_owner = 0 };
            }
            unsafe { (*pipe).readers = (*pipe).readers.saturating_sub(1) };
            if unsafe { (*pipe).readers == 0 } {
                unsafe { (*pipe).read_owner = 0 };
            }
        }
        io.changed = true;
        maybe_free_pipe::<T>(io, pipe);
        return;
    }
    if let Some(file) = find_file(io, handle) {
        unsafe { (*file).refs = (*file).refs.saturating_sub(1) };
        if unsafe { (*file).refs == 0 } {
            free_file::<T>(io, file);
        }
    }
}

fn release_creators<T: Target>(io: &mut Io, owner: u32) {
    loop {
        let mut place = io.pipes;
        let mut found = None;
        while !place.is_null() {
            let id = unsafe { (*place).id };
            let read = unsafe { (*place).read_owner == owner };
            let write = unsafe { (*place).write_owner == owner };
            if read || write {
                found = Some((id, read, write));
                break;
            }
            place = unsafe { (*place).next };
        }
        let Some((id, read, write)) = found else {
            break;
        };
        if read {
            release_handle::<T>(io, pipe_handle(id, 0), owner);
        }
        if write && find_pipe(io, pipe_handle(id, WRITE_END)).is_some() {
            release_handle::<T>(io, pipe_handle(id, WRITE_END), owner);
        }
    }
}

pub fn retain_process<T: Target>(pid: u32) {
    let streams = runtime::locked::<T, _>(|table| {
        table.find(pid).map(|index| {
            let process = table.get(index);
            (process.input, process.output, process.error)
        })
    });
    if let Some((input, output, error)) = streams {
        locked::<T, _>(|io| {
            let handles = [input, output, error];
            for (index, &handle) in handles.iter().enumerate() {
                if handle != 0 && !handles[..index].contains(&handle) {
                    retain_handle(io, handle);
                }
            }
        });
    }
}

pub fn release_process<T: Target>(pid: u32) {
    let streams = runtime::locked::<T, _>(|table| {
        table.find(pid).map(|index| {
            let process = table.get(index);
            (process.input, process.output, process.error)
        })
    });
    locked::<T, _>(|io| {
        if let Some((input, output, error)) = streams {
            let handles = [input, output, error];
            for (index, &handle) in handles.iter().enumerate() {
                if handle != 0 && !handles[..index].contains(&handle) {
                    release_handle::<T>(io, handle, pid);
                }
            }
        }
        release_creators::<T>(io, pid);
        loop {
            let mut place = io.files;
            let mut found = None;
            while !place.is_null() {
                if unsafe { (*place).opened && (*place).owner == pid } {
                    found = Some(unsafe { (*place).id });
                    break;
                }
                place = unsafe { (*place).next };
            }
            let Some(id) = found else { break };
            release_handle::<T>(io, file_handle(id), pid);
        }
    });
}

fn valid_transfer<T: Target>(handle: u32) -> bool {
    if handle == NULL_HANDLE {
        return true;
    }
    let owner = T::current_id();
    locked::<T, _>(|io| {
        if let Some(pipe) = find_pipe(io, handle) {
            if handle & WRITE_END != 0 {
                unsafe { (*pipe).write_owner == owner && (*pipe).writers != 0 }
            } else {
                unsafe { (*pipe).read_owner == owner && (*pipe).readers != 0 }
            }
        } else if let Some(file) = find_file(io, handle) {
            unsafe { (*file).owner == 0 && (*file).refs == 1 }
        } else {
            false
        }
    })
}

fn attach_handle(io: &mut Io, handle: u32, child: u32) -> bool {
    if handle == NULL_HANDLE {
        return true;
    }
    if let Some(pipe) = find_pipe(io, handle) {
        if handle & WRITE_END != 0 {
            if unsafe { (*pipe).write_owner == 0 } {
                return false;
            }
            unsafe { (*pipe).write_owner = child };
        } else {
            if unsafe { (*pipe).read_owner == 0 } {
                return false;
            }
            unsafe { (*pipe).read_owner = child };
        }
        // The owner becomes the child; its number is no longer a creator owner.
        if handle & WRITE_END != 0 {
            unsafe { (*pipe).write_owner = child };
        } else {
            unsafe { (*pipe).read_owner = child };
        }
        return true;
    }
    if let Some(file) = find_file(io, handle) {
        if unsafe { (*file).owner != 0 || (*file).refs != 1 } {
            return false;
        }
        unsafe { (*file).owner = child };
        return true;
    }
    false
}

pub fn attach_process<T: Target>(index: usize, child: u32, streams: Streams) -> Result<u32, i32> {
    let handles = [streams.input, streams.output, streams.error];
    for (index, &handle) in handles.iter().enumerate() {
        if handle == 0 || handle == NULL_HANDLE {
            continue;
        }
        let write = index != 0;
        if pipe_id(handle).is_some() && (handle & WRITE_END != 0) != write {
            return Err(ERROR_INVALID);
        }
        if handles[..index].contains(&handle) || !valid_transfer::<T>(handle) {
            return Err(ERROR_INVALID);
        }
    }
    let group = if streams.pipeline == 0 { child } else { streams.pipeline };
    runtime::locked::<T, _>(|table| {
        let process = unsafe { &mut *table.record(index) };
        process.input = streams.input;
        process.output = streams.output;
        process.error = streams.error;
        process.pipeline = group;
    });
    locked::<T, _>(|io| {
        for handle in [streams.input, streams.output, streams.error] {
            if handle != 0 && !attach_handle(io, handle, child) {
                // Validation above and the disabled interrupt section make this
                // unreachable unless a handle was malformed.
                continue;
            }
        }
    });
    Ok(group)
}

pub fn abort_streams<T: Target>(streams: Streams) {
    let owner = T::current_id();
    locked::<T, _>(|io| {
        let handles = [streams.input, streams.output, streams.error];
        for (index, &handle) in handles.iter().enumerate() {
            if handle == 0 || handle == NULL_HANDLE || handles[..index].contains(&handle) {
                continue;
            }
            if let Some(pipe) = find_pipe(io, handle) {
                let write = handle & WRITE_END != 0;
                let owned = if write {
                    unsafe { (*pipe).write_owner == owner && (*pipe).writers != 0 }
                } else {
                    unsafe { (*pipe).read_owner == owner && (*pipe).readers != 0 }
                };
                if owned {
                    release_handle::<T>(io, handle, owner);
                }
            } else if let Some(file) = find_file(io, handle) {
                if unsafe { (*file).owner == 0 } {
                    release_handle::<T>(io, handle, owner);
                }
            }
        }
    });
}

/// A place in the ring, for a position less than one round too far. The ARM1176 cannot
/// divide, so this is no remainder.
fn around(position: usize, capacity: usize) -> u32 {
    (if position >= capacity { position - capacity } else { position }) as u32
}

fn pipe_write<T: Target>(handle: u32, bytes: &[u8]) -> Result<usize, i64> {
    pipe_write_owned::<T>(handle, bytes, true, None)
}

#[inline(never)]
fn pipe_write_owned<T: Target>(
    handle: u32,
    bytes: &[u8],
    wait: bool,
    owner: Option<u32>,
) -> Result<usize, i64> {
    if owner.is_some_and(|owner| owner != T::current_id())
        || owner.is_some() && handle & WRITE_END == 0
    {
        return Err(ERROR_PIPE_INVALID);
    }
    let mut rest = bytes;
    let mut written = 0;
    let mut event = false;
    while !rest.is_empty() {
        let mut buffer = [0; IO_CHUNK];
        let count = rest.len().min(buffer.len());
        buffer[..count].copy_from_slice(&rest[..count]);
        let result = locked::<T, _>(|io| {
            let Some(pipe) = find_pipe(io, handle) else {
                return Err(if owner.is_some() { ERROR_PIPE_INVALID } else { ERROR_IO });
            };
            if let Some(owner) = owner {
                if unsafe { (*pipe).write_owner != owner || (*pipe).writers == 0 } {
                    return Err(ERROR_PIPE_INVALID);
                }
            }
            if unsafe { (*pipe).readers == 0 || (*pipe).writers == 0 } {
                return if owner.is_some() && unsafe { (*pipe).readers == 0 } {
                    Err(ERROR_PIPE_CLOSED)
                } else {
                    Err(ERROR_IO)
                };
            }
            let capacity = pipe_capacity();
            let free = capacity - unsafe { (*pipe).len } as usize;
            let count = count.min(free);
            let ring = unsafe { core::slice::from_raw_parts_mut(pipe_data(pipe), capacity) };
            let head = unsafe { (*pipe).head } as usize;
            let (before, behind) = buffer[..count].split_at(count.min(capacity - head));
            ring[head..head + before.len()].copy_from_slice(before);
            ring[..behind.len()].copy_from_slice(behind);
            unsafe { (*pipe).head = around(head + count, capacity) };
            unsafe { (*pipe).len += count as u32 };
            io.changed |= count != 0;
            Ok(count)
        });
        match result {
            Ok(0) if !wait => {
                if event {
                    T::return_event(EVENT_KEY);
                }
                return if written == 0 { Err(ERROR_WOULD_BLOCK) } else { Ok(written) };
            }
            Ok(0) => {
                event |= T::wait_event_kind(u32::MAX, EVENT_KEY);
            }
            Ok(count) => {
                written += count;
                rest = &rest[count..];
            }
            Err(error) => {
                if event {
                    T::return_event(EVENT_KEY);
                }
                return if written == 0 { Err(error) } else { Ok(written) };
            }
        }
    }
    if event {
        T::return_event(EVENT_KEY);
    }
    Ok(written)
}

fn pipe_read<T: Target>(handle: u32, output: &mut [u8], wait: bool) -> i64 {
    pipe_read_owned::<T>(handle, output, wait, None)
}

fn owned_pipe_end_valid<T: Target>(handle: u32, write: bool) -> bool {
    if pipe_id(handle).is_none() || (handle & WRITE_END != 0) != write {
        return false;
    }
    let owner = T::current_id();
    locked::<T, _>(|io| {
        let Some(pipe) = find_pipe(io, handle) else { return false };
        if write {
            unsafe { (*pipe).write_owner == owner && (*pipe).writers != 0 }
        } else {
            unsafe { (*pipe).read_owner == owner && (*pipe).readers != 0 }
        }
    })
}

fn pipe_read_owned<T: Target>(
    handle: u32,
    output: &mut [u8],
    wait: bool,
    owner: Option<u32>,
) -> i64 {
    if owner.is_some_and(|owner| owner != T::current_id())
        || owner.is_some() && handle & WRITE_END != 0
    {
        return ERROR_PIPE_INVALID;
    }
    if output.is_empty() {
        return 0;
    }
    let mut event = false;
    loop {
        let result = locked::<T, _>(|io| {
            let Some(pipe) = find_pipe(io, handle) else {
                return Err(if owner.is_some() { ERROR_PIPE_INVALID } else { ERROR_IO });
            };
            if let Some(owner) = owner {
                if unsafe { (*pipe).read_owner != owner || (*pipe).readers == 0 } {
                    return Err(ERROR_PIPE_INVALID);
                }
            }
            if unsafe { (*pipe).readers == 0 } {
                return Err(ERROR_IO);
            }
            if unsafe { (*pipe).len == 0 } {
                if unsafe { (*pipe).writers == 0 } {
                    return Ok(0);
                }
                if !wait {
                    return Err(ERROR_WOULD_BLOCK);
                }
                return Err(0);
            }
            let capacity = pipe_capacity();
            let count = output.len().min(unsafe { (*pipe).len } as usize);
            let ring = unsafe { core::slice::from_raw_parts(pipe_data(pipe), capacity) };
            let tail = unsafe { (*pipe).tail } as usize;
            let (before, behind) = output[..count].split_at_mut(count.min(capacity - tail));
            before.copy_from_slice(&ring[tail..tail + before.len()]);
            behind.copy_from_slice(&ring[..behind.len()]);
            unsafe { (*pipe).tail = around(tail + count, capacity) };
            unsafe { (*pipe).len -= count as u32 };
            io.changed = true;
            Ok(count)
        });
        match result {
            Ok(count) => {
                if event {
                    T::return_event(EVENT_KEY);
                }
                return count as i64;
            }
            Err(0) => {
                event |= T::wait_event_kind(u32::MAX, EVENT_KEY);
            }
            Err(error) => {
                if event {
                    T::return_event(EVENT_KEY);
                }
                return error;
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipeRequest {
    pub length: u64,
    pub wait: u64,
}

fn pipe_request<T: Target>(address: u64) -> Option<PipeRequest> {
    let mut request = PipeRequest { length: 0, wait: 0 };
    T::copy_from_user(address, unsafe {
        core::slice::from_raw_parts_mut(
            (&mut request as *mut PipeRequest).cast::<u8>(),
            size_of::<PipeRequest>(),
        )
    }).then_some(request)
}

fn pipe_call_error(error: i64) -> u64 {
    error as u64
}

#[inline(never)]
pub fn pipe_read_call<T: Target>(handle: u64, output: u64, request: u64) -> u64 {
    let Ok(handle) = u32::try_from(handle) else { return pipe_call_error(ERROR_PIPE_INVALID) };
    let Some(request) = pipe_request::<T>(request) else {
        return pipe_call_error(ERROR_PIPE_INVALID);
    };
    if request.length > 64 * 1024 || request.wait > 1
        || T::current_process().is_none()
        || !owned_pipe_end_valid::<T>(handle, false)
    {
        return pipe_call_error(ERROR_PIPE_INVALID);
    }
    let length = request.length as usize;
    if length == 0 {
        return 0;
    }
    // Validate the whole range before the first read consumes any bytes.
    if T::user_memory(output, length, true).is_none() {
        return pipe_call_error(ERROR_PIPE_INVALID);
    }
    let owner = T::current_id();
    let mut total = 0usize;
    let mut buffer = [0; IO_CHUNK];
    while total < length {
        let wanted = (length - total).min(IO_CHUNK);
        let result = pipe_read_owned::<T>(
            handle,
            &mut buffer[..wanted],
            request.wait != 0 && total == 0,
            Some(owner),
        );
        if result < 0 {
            return if total == 0 { pipe_call_error(result) } else { total as u64 };
        }
        if result == 0 {
            return total as u64;
        }
        let count = result as usize;
        if !T::copy_to_user(output + total as u64, &buffer[..count]) {
            return pipe_call_error(ERROR_PIPE_INVALID);
        }
        total += count;
        if count < wanted {
            break;
        }
    }
    total as u64
}

#[inline(never)]
pub fn pipe_write_call<T: Target>(handle: u64, input: u64, request: u64) -> u64 {
    let Ok(handle) = u32::try_from(handle) else { return pipe_call_error(ERROR_PIPE_INVALID) };
    let Some(request) = pipe_request::<T>(request) else {
        return pipe_call_error(ERROR_PIPE_INVALID);
    };
    if request.length > 64 * 1024 || request.wait > 1
        || T::current_process().is_none()
        || !owned_pipe_end_valid::<T>(handle, true)
    {
        return pipe_call_error(ERROR_PIPE_INVALID);
    }
    let length = request.length as usize;
    if length == 0 {
        return 0;
    }
    // Keep the range mapped: the write may wait while another thread runs.
    let Some(input) = T::user_buffer(input, length, false) else {
        return pipe_call_error(ERROR_PIPE_INVALID);
    };
    let owner = T::current_id();
    let mut total = 0usize;
    while total < length {
        let count = (length - total).min(IO_CHUNK);
        match pipe_write_owned::<T>(
            handle,
            &input[total..total + count],
            request.wait != 0,
            Some(owner),
        ) {
            Ok(written) => {
                if written == 0 {
                    return if total == 0 { pipe_call_error(ERROR_WOULD_BLOCK) } else { total as u64 };
                }
                total += written;
            }
            Err(error) => {
                return if total == 0 { pipe_call_error(error) } else { total as u64 };
            }
        }
    }
    total as u64
}

/// What a file operation needs, copied so that interrupts can stay on during it. The
/// stream of the running program keeps the entry until the program ends.
struct FilePlace {
    path: [u8; PATH_CAPACITY],
    path_length: usize,
    mode: u32,
    access: u32,
    offset: u64,
    identity: u64,
    opened: bool,
    valid: bool,
    owner: u32,
}

impl FilePlace {
    fn of<T: Target>(handle: u32) -> Option<Self> {
        locked::<T, _>(|io| {
            let file = unsafe { &*find_file(io, handle)? };
            Some(Self {
                path: file.path,
                path_length: file.path_length as usize,
                mode: file.mode,
                access: file.access,
                offset: file.offset,
                identity: file.identity,
                opened: file.opened,
                valid: file.valid,
                owner: file.owner,
            })
        })
    }

    fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_length]).unwrap_or("")
    }
}

#[inline(never)]
fn normalize_path(path: &str, output: &mut [u8]) -> Option<usize> {
    let mut length = 0usize;
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                length = output[..length].iter().rposition(|byte| *byte == b'/').unwrap_or(0);
            }
            _ => {
                if length != 0 {
                    output[length] = b'/';
                    length += 1;
                }
                let end = length.checked_add(component.len())?;
                if end > output.len() {
                    return None;
                }
                output[length..end].copy_from_slice(component.as_bytes());
                length = end;
            }
        }
    }
    Some(length)
}

#[inline(never)]
fn same_or_below(
    path: &str,
    changed: &str,
    path_buffer: &mut [u8],
    changed_buffer: &mut [u8],
) -> bool {
    let Some(path_length) = normalize_path(path, path_buffer) else {
        return false;
    };
    let Some(changed_length) = normalize_path(changed, changed_buffer) else {
        return false;
    };
    let path = &path_buffer[..path_length];
    let changed = &changed_buffer[..changed_length];
    changed.is_empty()
        || (path.len() >= changed.len()
        && path[..changed.len()].eq_ignore_ascii_case(changed)
        && (path.len() == changed.len() || path[changed.len()] == b'/'))
}

pub fn invalidate_paths<T: Target>(paths: &[&str]) {
    let mut path_buffer = [0; PATH_CAPACITY];
    let mut changed_buffer = [0; PATH_CAPACITY];
    locked::<T, _>(|io| {
        let mut file = io.files;
        while !file.is_null() {
            if unsafe { (*file).opened && (*file).valid } {
                let stored = unsafe {
                    core::str::from_utf8(&(&(*file).path)[..(*file).path_length as usize])
                };
                if let Ok(stored) = stored {
                    if paths.iter().any(|path| {
                        same_or_below(stored, path, &mut path_buffer, &mut changed_buffer)
                    }) {
                        unsafe { (*file).valid = false };
                        (*io).changed = true;
                    }
                }
            }
            file = unsafe { (*file).next };
        }
    });
}

fn opened_place<T: Target>(handle: u32) -> Option<FilePlace> {
    let place = FilePlace::of::<T>(handle)?;
    (place.opened && place.valid && place.owner == T::current_id()).then_some(place)
}

fn file_read<T: Target>(handle: u32, output: &mut [u8]) -> i64 {
    if output.is_empty() {
        return 0;
    }
    let Some(place) = FilePlace::of::<T>(handle).filter(|place| {
        if place.opened {
            place.valid && place.access & FILE_OPEN_READ as u32 != 0
        } else {
            place.mode == 2
        }
    }) else {
        return ERROR_IO;
    };
    let count = T::files_at(place.path(), |files| {
        #[cfg(test)]
        T::observe_file_operation();
        if place.opened && files.identity(place.path()) != Some(place.identity) {
            return None;
        }
        files.read_range(place.path(), place.offset, output)
    });
    let Some(count) = count.flatten() else {
        return ERROR_IO;
    };
    locked::<T, _>(|io| {
        if let Some(file) = find_file(io, handle) {
            unsafe { (*file).offset += count as u64 };
        }
    });
    count as i64
}

fn file_write<T: Target>(handle: u32, bytes: &[u8], time: u64) -> Result<usize, i64> {
    let Some(place) = FilePlace::of::<T>(handle).filter(|place| {
        if place.opened {
            place.valid && place.access & FILE_OPEN_WRITE as u32 != 0
        } else {
            place.mode >= 3
        }
    }) else {
        return Err(ERROR_IO);
    };
    // The start of the program has emptied or created the file.
    let written = T::files_at(place.path(), |files| {
        #[cfg(test)]
        T::observe_file_operation();
        files.set_time(time);
        files.append(place.path(), bytes)
    });
    if written == Some(true) { Ok(bytes.len()) } else { Err(ERROR_IO) }
}

fn create_open_file<T: Target>(
    path: &str,
    access: u64,
    identity: u64,
    offset: u64,
) -> Result<u32, i64> {
    let owner = T::current_id();
    let page = T::allocate_page().ok_or(i64::from(ERROR_NO_MEMORY))?;
    if !T::zero_page(page) {
        T::free_page(page);
        return Err(i64::from(ERROR_NO_MEMORY));
    }
    let Some(file) = T::page_pointer(page).map(|pointer| pointer as *mut File) else {
        T::free_page(page);
        return Err(i64::from(ERROR_NO_MEMORY));
    };
    let result = locked::<T, _>(|io| {
        let count = {
            let mut place = io.files;
            let mut count = 0;
            while !place.is_null() {
                if unsafe { (*place).opened && (*place).owner == owner } {
                    count += 1;
                }
                place = unsafe { (*place).next };
            }
            count
        };
        if count >= MAX_OPEN_FILES {
            return Err(i64::from(ERROR_FULL));
        }
        let Some(id) = next_id(io, FILE_ID_MASK) else {
            return Err(i64::from(ERROR_FULL));
        };
        unsafe {
            file.write(File::new(id, path, 0));
            (*file).page = page;
            (*file).owner = owner;
            (*file).access = access as u32;
            (*file).offset = offset;
            (*file).identity = identity;
            (*file).opened = true;
            (*file).next = io.files;
            io.files = file;
            (*io).changed = true;
        }
        Ok(file_handle(id))
    });
    if result.is_err() {
        T::free_page(page);
    }
    result
}

fn copy_file_request<T: Target>(address: u64) -> Option<FileRequest> {
    let mut request = FileRequest { position: 0, length: 0 };
    T::copy_from_user(address, unsafe {
        core::slice::from_raw_parts_mut(
            (&mut request as *mut FileRequest).cast::<u8>(),
            size_of::<FileRequest>(),
        )
    })
    .then_some(request)
}

fn file_read_at<T: Target>(handle: u32, position: u64, output: &mut [u8]) -> i64 {
    if position.checked_add(output.len() as u64).is_none() {
        return ERROR_INVALID as i64;
    }
    let Some(place) = opened_place::<T>(handle).filter(|place| {
        place.access & FILE_OPEN_READ as u32 != 0
    }) else {
        return ERROR_IO;
    };
    let count = T::files_at(place.path(), |files| {
        if files.identity(place.path()) != Some(place.identity) {
            return None;
        }
        #[cfg(test)]
        T::observe_file_operation();
        files.read_range(place.path(), position, output)
    });
    let Some(count) = count.flatten() else {
        return ERROR_IO;
    };
    locked::<T, _>(|io| {
        if let Some(file) = find_file(io, handle) {
            if unsafe { (*file).opened && (*file).owner == T::current_id() } {
                unsafe { (*file).offset = position + count as u64 };
            }
        }
    });
    count as i64
}

fn file_write_at<T: Target>(handle: u32, position: u64, input: &[u8], time: u64) -> Result<usize, i64> {
    if position.checked_add(input.len() as u64).is_none() {
        return Err(ERROR_INVALID as i64);
    }
    let Some(place) = opened_place::<T>(handle).filter(|place| {
        place.access & FILE_OPEN_WRITE as u32 != 0
    }) else {
        return Err(ERROR_IO);
    };
    let append = place.access & FILE_OPEN_APPEND as u32 != 0;
    let result = T::files_at(place.path(), |files| {
        if files.identity(place.path()) != Some(place.identity) {
            return None;
        }
        #[cfg(test)]
        T::observe_file_operation();
        let position = if append {
            files.file_size(place.path())?
        } else {
            position
        };
        files.set_time(time);
        Some((files.write_at(place.path(), position, input), position))
    });
    let Some(Some((true, position))) = result else {
        return Err(ERROR_IO);
    };
    locked::<T, _>(|io| {
        if let Some(file) = find_file(io, handle) {
            if unsafe { (*file).opened && (*file).owner == T::current_id() } {
                unsafe { (*file).offset = position + input.len() as u64 };
            }
        }
    });
    Ok(input.len())
}

#[inline(never)]
pub fn open_file_call<T: Target>(path_address: u64, flags: u64) -> u64 {
    if flags & !FILE_OPEN_FLAGS != 0
        || flags & (FILE_OPEN_READ | FILE_OPEN_WRITE) == 0
        || flags & (FILE_OPEN_CREATE | FILE_OPEN_TRUNCATE) != 0
            && flags & FILE_OPEN_WRITE == 0
        || flags & FILE_OPEN_EXCLUSIVE != 0 && flags & FILE_OPEN_CREATE == 0
        || flags & FILE_OPEN_APPEND != 0 && flags & FILE_OPEN_WRITE == 0
    {
        return i64::from(ERROR_INVALID) as u64;
    }
    let mut path_buffer = [0; PATH_CAPACITY];
    let Some(path) = syscall::copy_path::<T>(path_address, &mut path_buffer) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let time = if flags & FILE_OPEN_WRITE != 0 {
        T::date().unwrap_or(0)
    } else {
        0
    };
    let prepared = T::files_at(path, |files| {
        if files.is_directory(path) {
            return None;
        }
        let exists = files.is_file(path);
        files.set_time(time);
        if !exists {
            if flags & FILE_OPEN_CREATE == 0 || !files.write(path, &[]) {
                return None;
            }
        } else if flags & (FILE_OPEN_CREATE | FILE_OPEN_EXCLUSIVE)
            == (FILE_OPEN_CREATE | FILE_OPEN_EXCLUSIVE)
        {
            return None;
        }
        if flags & FILE_OPEN_TRUNCATE != 0 && !files.write(path, &[]) {
            return None;
        }
        let identity = files.identity(path)?;
        let offset = if flags & FILE_OPEN_APPEND != 0 {
            files.file_size(path)?
        } else {
            0
        };
        Some((identity, offset))
    });
    let Some(Some((identity, offset))) = prepared else {
        return i64::from(ERROR_NOT_FOUND) as u64;
    };
    match create_open_file::<T>(path, flags, identity, offset) {
        Ok(handle) => u64::from(handle),
        Err(error) => error as u64,
    }
}

#[inline(never)]
pub fn read_file_call<T: Target>(handle: u64, output: u64, request: u64) -> u64 {
    let Ok(handle) = u32::try_from(handle) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let Some(request) = copy_file_request::<T>(request) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    if request.length > crate::syscall::READ_CAPACITY as u64 {
        return i64::from(ERROR_INVALID) as u64;
    }
    if request.length == 0 {
        let valid = opened_place::<T>(handle)
            .is_some_and(|place| place.access & FILE_OPEN_READ as u32 != 0);
        return if valid { 0 } else { i64::from(ERROR_INVALID) as u64 };
    }
    let Some(mut output) = T::user_buffer(output, request.length as usize, true) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    file_read_at::<T>(handle, request.position, &mut *output) as u64
}

#[inline(never)]
pub fn write_file_call<T: Target>(handle: u64, input: u64, request: u64) -> u64 {
    let Ok(handle) = u32::try_from(handle) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let Some(request) = copy_file_request::<T>(request) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    if request.length > crate::syscall::READ_CAPACITY as u64
        || request.position.checked_add(request.length).is_none()
    {
        return i64::from(ERROR_INVALID) as u64;
    }
    if request.length == 0 {
        let valid = opened_place::<T>(handle)
            .is_some_and(|place| place.access & FILE_OPEN_WRITE as u32 != 0);
        return if valid { 0 } else { i64::from(ERROR_INVALID) as u64 };
    }
    let Some(input) = T::user_buffer(input, request.length as usize, false) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let time = T::date().unwrap_or(0);
    match file_write_at::<T>(handle, request.position, &*input, time) {
        Ok(count) => count as u64,
        Err(error) => error as u64,
    }
}

#[inline(never)]
pub fn seek_file_call<T: Target>(handle: u64, request_address: u64) -> u64 {
    let Ok(handle) = u32::try_from(handle) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let Some(request) = copy_file_request::<T>(request_address) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let Some(place) = opened_place::<T>(handle) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let base = match request.length {
        0 => 0,
        1 => place.offset,
        2 => {
            let size = T::files_at(place.path(), |files| {
                (files.identity(place.path()) == Some(place.identity))
                    .then(|| files.file_size(place.path()))
                    .flatten()
            });
            let Some(Some(size)) = size else {
                return i64::from(ERROR_NOT_FOUND) as u64;
            };
            size
        }
        _ => return i64::from(ERROR_INVALID) as u64,
    };
    let position = base
        .checked_add_signed(request.position as i64)
        .filter(|&position| position <= i64::MAX as u64);
    let Some(position) = position else {
        return i64::from(ERROR_INVALID) as u64;
    };
    // The result of a call has only 32 bits on ARM.
    if !T::copy_to_user(request_address, &position.to_ne_bytes()) {
        return i64::from(ERROR_INVALID) as u64;
    }
    let changed = locked::<T, _>(|io| {
        let Some(file) = find_file(io, handle) else {
            return false;
        };
        if !unsafe { (*file).opened } || unsafe { (*file).owner } != T::current_id() {
            return false;
        }
        unsafe { (*file).offset = position };
        true
    });
    if changed { 0 } else { i64::from(ERROR_INVALID) as u64 }
}

#[inline(never)]
pub fn close_file_call<T: Target>(handle: u64) -> u64 {
    let Ok(handle) = u32::try_from(handle) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let owner = T::current_id();
    let closed = locked::<T, _>(|io| {
        let Some(file) = find_file(io, handle) else {
            return false;
        };
        if !unsafe { (*file).opened } || unsafe { (*file).owner } != owner {
            return false;
        }
        release_handle::<T>(io, handle, owner);
        true
    });
    if closed { 0 } else { i64::from(ERROR_INVALID) as u64 }
}

#[inline(never)]
pub fn file_status_call<T: Target>(path: u64, output: u64) -> u64 {
    let mut path_buffer = [0; PATH_CAPACITY];
    let Some(path) = syscall::copy_path::<T>(path, &mut path_buffer) else {
        return i64::from(ERROR_INVALID) as u64;
    };
    let status = T::files_at(path, |files| {
        if files.is_file(path) {
            Some(FileStatus {
                size: files.file_size(path)?,
                kind: FILE_STATUS_FILE,
                time: files.file_time(path).unwrap_or(0),
            })
        } else if files.is_directory(path) {
            Some(FileStatus {
                size: 0,
                kind: FILE_STATUS_DIRECTORY,
                time: files.file_time(path).unwrap_or(0),
            })
        } else {
            None
        }
    });
    let Some(Some(status)) = status else {
        return i64::from(ERROR_NOT_FOUND) as u64;
    };
    if !T::copy_to_user(output, unsafe {
        core::slice::from_raw_parts(
            (&status as *const FileStatus).cast::<u8>(),
            size_of::<FileStatus>(),
        )
    }) {
        return i64::from(ERROR_INVALID) as u64;
    }
    0
}

fn read_console<T: Target>(wait: bool) -> i64 {
    let terminal = runtime::current_terminal::<T>();
    let mut event = false;
    loop {
        let key = if terminal == 0 {
            T::Console::read_key()
        } else {
            terminal_calls::read_key::<T>(terminal)
        };
        if let Some(key) = key {
            if event {
                T::return_event(EVENT_KEY);
            }
            return key as i64;
        }
        if !wait {
            return ERROR_WOULD_BLOCK;
        }
        event |= T::wait_event_kind(u32::MAX, EVENT_KEY);
    }
}

pub fn read_handle<T: Target>(handle: u32, output: &mut [u8], wait: bool) -> i64 {
    if handle == NULL_HANDLE {
        return 0;
    }
    if handle == 0 {
        return read_console::<T>(wait);
    }
    if pipe_id(handle).is_some() {
        if handle & WRITE_END != 0 {
            return ERROR_PIPE_INVALID;
        }
        pipe_read::<T>(handle, output, wait)
    } else if file_id(handle).is_some() {
        file_read::<T>(handle, output)
    } else {
        ERROR_IO
    }
}

pub fn write_handle<T: Target>(handle: u32, bytes: &[u8]) -> Result<usize, i64> {
    if handle == NULL_HANDLE {
        return Ok(bytes.len());
    }
    if handle == 0 || pipe_id(handle).is_none() && file_id(handle).is_none() {
        return Err(ERROR_IO);
    }
    if pipe_id(handle).is_some() {
        if handle & WRITE_END == 0 {
            return Err(ERROR_PIPE_INVALID);
        }
        return pipe_write::<T>(handle, bytes);
    }
    let time = T::date().unwrap_or(0);
    let mut rest = bytes;
    let mut written = 0;
    while !rest.is_empty() {
        let count = rest.len().min(FILE_CHUNK);
        match file_write::<T>(handle, &rest[..count], time) {
            Ok(count) => {
                written += count;
                rest = &rest[count..];
            }
            Err(error) => {
                return if written == 0 { Err(error) } else { Ok(written) };
            }
        }
    }
    Ok(written)
}

pub(crate) fn current_streams<T: Target>() -> Option<Streams> {
    runtime::locked::<T, _>(|table| {
        T::current_process().map(|index| {
            let process = table.get(index);
            Streams {
                input: process.input,
                output: process.output,
                error: process.error,
                pipeline: process.pipeline,
            }
        })
    })
}

fn prepare_stream<T: Target>(spec: StreamSpec, time: u64, write: bool) -> Result<u32, i32> {
    match spec.kind {
        STREAM_CONSOLE => Ok(0),
        STREAM_NULL => Ok(NULL_HANDLE),
        STREAM_PIPE => {
            let handle = u32::try_from(spec.handle).map_err(|_| ERROR_INVALID)?;
            if handle == 0
                || !valid_transfer::<T>(handle)
                || pipe_id(handle).is_some() && (handle & WRITE_END != 0) != write
            {
                return Err(ERROR_INVALID);
            }
            Ok(handle)
        }
        STREAM_FILE_INPUT | STREAM_FILE_OUTPUT | STREAM_FILE_APPEND => {
            let mut path = [0; PATH_CAPACITY];
            let path = syscall::copy_path::<T>(spec.path, &mut path).ok_or(ERROR_INVALID)?;
            let mode = spec.kind as u32;
            let ready = match spec.kind {
                STREAM_FILE_OUTPUT => T::files_at(path, |files| {
                    files.set_time(time);
                    files.write(path, &[])
                }),
                STREAM_FILE_APPEND => T::files_at(path, |files| {
                    files.set_time(time);
                    files.append(path, &[])
                }),
                _ => Some(true),
            };
            if ready != Some(true) {
                return Err(ERROR_INVALID);
            }
            create_file::<T>(path, mode).ok_or(ERROR_NO_MEMORY)
        }
        _ => Err(ERROR_INVALID),
    }
}

fn write_start_result<T: Target>(address: u64, pid: u32, error: i32, group: u32) {
    let result = StartResult { pid, error, group };
    let _ = T::copy_to_user(address, unsafe {
        core::slice::from_raw_parts(
            (&result as *const StartResult).cast::<u8>(),
            size_of::<StartResult>(),
        )
    });
}

pub fn pipe_create_call<T: Target>(address: u64, close: u64) -> u64 {
    if close != 0 {
        let Ok(handle) = u32::try_from(close) else {
            return u64::MAX;
        };
        if pipe_id(handle).is_none() {
            return u64::MAX;
        }
        let owner = T::current_id();
        let closed = locked::<T, _>(|io| {
            let Some(pipe) = find_pipe(io, handle) else {
                return false;
            };
            let owned = if handle & WRITE_END != 0 {
                unsafe { (*pipe).write_owner == owner && (*pipe).writers != 0 }
            } else {
                unsafe { (*pipe).read_owner == owner && (*pipe).readers != 0 }
            };
            if owned {
                release_handle::<T>(io, handle, owner);
            }
            owned
        });
        return if closed { 0 } else { u64::MAX };
    }
    if !T::writable(address, 8) {
        return u64::MAX - 1;
    }
    let Some(handles) = create_pipe::<T>() else {
        return i64::from(ERROR_NO_MEMORY) as u64;
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            handles.as_ptr().cast::<u8>(),
            size_of::<[u32; 2]>(),
        )
    };
    if T::copy_to_user(address, bytes) {
        0
    } else {
        let owner = T::current_id();
        locked::<T, _>(|io| {
            for handle in handles {
                release_handle::<T>(io, handle, owner);
            }
        });
        u64::MAX - 1
    }
}

#[inline(never)]
pub fn run_stream_call<T: Target>(options_address: u64, result_address: u64) -> u64 {
    if !T::writable(result_address, size_of::<StartResult>()) {
        return u64::MAX - 1;
    }
    let mut options = StartOptions {
        path: 0,
        argv: 0,
        argc: 0,
        input: StreamSpec { kind: 0, handle: 0, path: 0 },
        output: StreamSpec { kind: 0, handle: 0, path: 0 },
        error: StreamSpec { kind: 0, handle: 0, path: 0 },
        group: 0,
    };
    if !T::copy_from_user(options_address, unsafe {
        core::slice::from_raw_parts_mut((&mut options as *mut StartOptions).cast::<u8>(), size_of::<StartOptions>())
    }) {
        return u64::MAX - 1;
    }
    let Some(launch) = syscall::copy_run::<T>(options.path, options.argv, options.argc) else {
        write_start_result::<T>(result_address, 0, ERROR_INVALID, 0);
        return 0;
    };
    run_stream_options::<T>(options, launch.path(), &launch, None, None, result_address)
}

pub fn run_stream_options<T: Target>(
    options: StartOptions,
    path: &str,
    launch: &dyn runtime::TextSource,
    environment: Option<&dyn runtime::TextSource>,
    directory: Option<&str>,
    result_address: u64,
) -> u64 {
    if !T::writable(result_address, size_of::<StartResult>()) {
        return u64::MAX - 1;
    }
    let time = if [options.input, options.output, options.error]
        .iter()
        .any(|spec| matches!(spec.kind, STREAM_FILE_OUTPUT | STREAM_FILE_APPEND))
    {
        T::date().unwrap_or(0)
    } else {
        0
    };
    if options.group > u64::from(u32::MAX) {
        write_start_result::<T>(result_address, 0, ERROR_INVALID, 0);
        return 0;
    }
    let input = match prepare_stream::<T>(options.input, time, false) {
        Ok(handle) => handle,
        Err(error) => {
            write_start_result::<T>(result_address, 0, error, 0);
            return 0;
        }
    };
    let output = match prepare_stream::<T>(options.output, time, true) {
        Ok(handle) => handle,
        Err(error) => {
            abort_streams::<T>(Streams { input, output: 0, error: 0, pipeline: 0 });
            write_start_result::<T>(result_address, 0, error, 0);
            return 0;
        }
    };
    let error = match prepare_stream::<T>(options.error, time, true) {
        Ok(handle) => handle,
        Err(error) => {
            abort_streams::<T>(Streams { input, output, error: 0, pipeline: 0 });
            write_start_result::<T>(result_address, 0, error, 0);
            return 0;
        }
    };
    let streams = Streams { input, output, error, pipeline: options.group as u32 };
    let started = if environment.is_none() && directory.is_none() {
        runtime::start_with_streams::<T>(path, launch, streams)
    } else {
        let empty: [&str; 0] = [];
        runtime::start_with_streams_context::<T>(
            path,
            launch,
            environment.unwrap_or(&empty),
            streams,
            directory,
        )
    };
    match started {
        Ok((pid, group)) => write_start_result::<T>(result_address, pid, 0, group),
        Err(error) => {
            abort_streams::<T>(streams);
            write_start_result::<T>(result_address, 0, error, 0);
        }
    }
    0
}

#[inline(never)]
pub fn read_stdin_call<T: Target>(address: u64, length: u64, wait: u64) -> u64 {
    if length == 0 {
        return 0;
    }
    if length > FILE_CHUNK as u64 {
        return u64::MAX - 1;
    }
    let Some(streams) = current_streams::<T>() else {
        return i64::from(ERROR_INVALID) as u64;
    };
    if file_id(streams.input).is_some() {
        let Some(mut output) = T::user_buffer(address, length as usize, true) else {
            return u64::MAX - 1;
        };
        return read_handle::<T>(streams.input, &mut *output, wait != 0) as u64;
    }
    let mut total = 0usize;
    let mut buffer = [0; IO_CHUNK];
    while total < length as usize {
        let wanted = (length as usize - total).min(IO_CHUNK);
        let result = read_handle::<T>(
            streams.input,
            &mut buffer[..wanted],
            wait != 0 && total == 0,
        );
        if result <= 0 {
            return if total == 0 { result as u64 } else { total as u64 };
        }
        let count = result as usize;
        if !T::copy_to_user(address + total as u64, &buffer[..count]) {
            return u64::MAX - 1;
        }
        total += count;
        if count < wanted {
            break;
        }
    }
    total as u64
}

#[inline(never)]
pub fn write_error_call<T: Target>(address: u64, length: u64) -> u64 {
    if length > IO_CHUNK as u64 {
        return u64::MAX;
    }
    let Some(streams) = current_streams::<T>() else {
        return u64::MAX;
    };
    if streams.error == 0 {
        return console::write_error_bytes::<T>(address, length);
    }
    let mut buffer = [0; IO_CHUNK];
    if !T::copy_from_user(address, &mut buffer[..length as usize]) {
        return u64::MAX - 1;
    }
    match write_handle::<T>(streams.error, &buffer[..length as usize]) {
        Ok(count) => count as u64,
        Err(_) => u64::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tests::{
        block_count, reset_processes, set_current_id, set_running, user_memory, Machine,
    };
    use std::vec;
    use std::vec::Vec;

    fn owner() -> u32 {
        <Machine as crate::switching::Threads>::current_id()
    }

    fn close(handle: u32) {
        let owner = owner();
        locked::<Machine, _>(|io| {
            release_handle::<Machine>(io, handle, owner);
        });
    }

    #[test]
    fn handles_have_distinct_kinds_and_ends() {
        let read = pipe_handle(7, 0);
        let write = pipe_handle(7, WRITE_END);
        assert_ne!(read, write);
        assert_eq!(pipe_id(read), Some(7));
        assert_eq!(pipe_id(write), Some(7));
        assert_eq!(file_id(file_handle(7)), Some(7));
        assert_eq!(pipe_id(file_handle(7)), None);
    }

    #[test]
    fn a_full_ring_keeps_every_byte_in_order() {
        reset_processes();
        let ends = create_pipe::<Machine>().unwrap();
        let input: Vec<u8> = (0..pipe_capacity()).map(|at| (at % 251) as u8).collect();
        assert_eq!(pipe_write::<Machine>(ends[1], &input), Ok(input.len()));
        let mut output = vec![0; input.len()];
        assert_eq!(pipe_read::<Machine>(ends[0], &mut output, false), input.len() as i64);
        assert_eq!(output, input);
        close(ends[0]);
        close(ends[1]);
        assert!(unsafe { (*io()).pipes }.is_null());
    }

    #[test]
    fn bytes_stay_in_order_around_the_end_of_the_ring() {
        reset_processes();
        let ends = create_pipe::<Machine>().unwrap();
        let (mut next, mut expected) = (0u8, 0u8);
        for length in [1000, 3000, 7, 2048, 4000, 1, 3999].repeat(3) {
            let input: Vec<u8> = (0..length).map(|_| { next = next.wrapping_add(1); next }).collect();
            assert_eq!(pipe_write::<Machine>(ends[1], &input), Ok(length));
            let mut output = vec![0; length];
            assert_eq!(pipe_read::<Machine>(ends[0], &mut output, false), length as i64);
            for byte in output {
                expected = expected.wrapping_add(1);
                assert_eq!(byte, expected);
            }
        }
        close(ends[0]);
        close(ends[1]);
    }

    #[test]
    fn empty_pipe_waits_then_reports_end() {
        reset_processes();
        let ends = create_pipe::<Machine>().unwrap();
        let mut byte = [0];
        assert_eq!(pipe_read::<Machine>(ends[0], &mut byte, false), ERROR_WOULD_BLOCK);
        close(ends[1]);
        assert_eq!(pipe_read::<Machine>(ends[0], &mut byte, false), 0);
        close(ends[0]);
        assert!(unsafe { (*io()).pipes }.is_null());
    }

    #[test]
    fn a_closed_reader_makes_writes_fail() {
        reset_processes();
        let ends = create_pipe::<Machine>().unwrap();
        close(ends[0]);
        assert!(pipe_write::<Machine>(ends[1], b"x").is_err());
        close(ends[1]);
        assert!(unsafe { (*io()).pipes }.is_null());
    }

    #[test]
    fn only_the_owner_can_close_an_untransferred_pipe_end() {
        reset_processes();
        set_running(None, b"");
        let ends = create_pipe::<Machine>().unwrap();
        set_current_id(99);
        assert_eq!(pipe_create_call::<Machine>(0, u64::from(ends[0])), u64::MAX);
        assert_eq!(pipe_create_call::<Machine>(0, u64::from(ends[1])), u64::MAX);
        set_current_id(7);
        assert_eq!(pipe_create_call::<Machine>(0, u64::from(ends[0])), 0);
        assert_eq!(pipe_create_call::<Machine>(0, u64::from(ends[1])), 0);
        assert!(unsafe { (*io()).pipes }.is_null());
    }

    #[test]
    fn pipe_ids_wrap_and_skip_active_numbers() {
        let mask = PIPE_ID_MASK >> 1;
        let mut table = Io::new();
        let mut active = Pipe::new(1, 7);
        table.pipes = &mut active;
        table.next_id = mask - 1;
        assert_eq!(next_id(&mut table, mask), Some(mask));
        assert_eq!(next_id(&mut table, mask), Some(2));
    }

    #[test]
    fn opened_handles_reject_foreign_close_and_exit_releases_them() {
        reset_processes();
        set_running(None, b"");
        let handle = create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).unwrap();
        set_current_id(99);
        assert_eq!(close_file_call::<Machine>(u64::from(handle)), i64::from(ERROR_INVALID) as u64);
        set_current_id(7);
        assert_eq!(close_file_call::<Machine>(u64::from(handle)), 0);
        assert!(unsafe { (*io()).files }.is_null());
        let handle = create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).unwrap();
        release_process::<Machine>(7);
        assert!(unsafe { (*io()).files }.is_null());
        assert_ne!(handle, 0);
    }

    #[test]
    fn renamed_or_deleted_paths_invalidate_open_handles() {
        reset_processes();
        set_running(None, b"");
        let handle = create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).unwrap();
        assert!(opened_place::<Machine>(handle).is_some());
        invalidate_paths::<Machine>(&["/HELLO.TXT"]);
        assert!(opened_place::<Machine>(handle).is_none());
        assert_eq!(close_file_call::<Machine>(u64::from(handle)), 0);
    }

    #[test]
    fn path_invalidation_normalizes_spelling_and_parent_folders() {
        let mut path = [0; PATH_CAPACITY];
        let mut changed = [0; PATH_CAPACITY];
        for (file, entry, expected) in [
            ("/a.txt", "a.txt", true),
            ("a.txt", "//A.TXT", true),
            ("/tmp/a.txt", "/TMP//a.txt", true),
            ("/usb/a.txt", "/USB/a.txt", true),
            ("/parent/file", "/PARENT", true),
            ("/parent/file", "/other", false),
            ("/a/b/../file", "/a/file", true),
        ] {
            assert_eq!(same_or_below(file, entry, &mut path, &mut changed), expected, "{file} {entry}");
        }
    }

    #[test]
    fn positions_move_in_both_directions_and_come_back_in_the_record() {
        reset_processes();
        set_running(None, b"");
        let handle = create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 100).unwrap();
        let seek = |displacement: i64, from: u64| {
            set_running(None, &[displacement.to_ne_bytes(), from.to_ne_bytes()].concat());
            let result = seek_file_call::<Machine>(u64::from(handle), 0) as i64;
            (result, i64::from_ne_bytes(user_memory()[..8].try_into().unwrap()))
        };
        assert_eq!(seek(-40, 1), (0, 60));
        assert_eq!(seek(5 << 32, 0), (0, 5 << 32), "more than 32 bits");
        assert_eq!(seek(-1, 0).0, i64::from(ERROR_INVALID));
        assert_eq!(seek(i64::MAX, 1).0, i64::from(ERROR_INVALID));
        assert_eq!(seek(0, 1), (0, 5 << 32), "a refused one changes nothing");
        assert_eq!(close_file_call::<Machine>(u64::from(handle)), 0);
    }

    #[test]
    fn open_file_limit_recovers_after_close() {
        reset_processes();
        set_running(None, b"");
        let mut handles = Vec::new();
        for _ in 0..MAX_OPEN_FILES {
            handles.push(create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).unwrap());
        }
        assert_eq!(
            create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).unwrap_err(),
            i64::from(ERROR_FULL)
        );
        assert_eq!(close_file_call::<Machine>(u64::from(handles[0])), 0);
        assert!(create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).is_ok());
        release_process::<Machine>(7);
    }

    #[test]
    fn another_thread_uses_the_programs_open_file() {
        reset_processes();
        let pid = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let program = runtime::locked::<Machine, _>(|table| table.find(pid).unwrap());
        let (thread, _) = runtime::locked::<Machine, _>(|table| table.add_thread(program));
        set_running(Some(thread), b"/hello.txt\0");
        set_current_id(pid);
        let handle = open_file_call::<Machine>(0, FILE_OPEN_READ) as u32;
        let mut output = [0; 32];
        assert!(file_read::<Machine>(handle, &mut output) > 0);
        assert_eq!(close_file_call::<Machine>(u64::from(handle)), 0);
        reset_processes();
    }

    #[test]
    fn killed_program_releases_open_file_pages() {
        reset_processes();
        set_running(None, b"");
        let pid = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let before = block_count();
        set_current_id(pid);
        assert!(create_open_file::<Machine>("/hello.txt", FILE_OPEN_READ, 1, 0).is_ok());
        assert_eq!(block_count(), before + 1);
        assert_eq!(runtime::kill::<Machine>(pid), Ok(()));
        assert_eq!(block_count(), before);
    }

    #[test]
    fn file_operations_run_with_interrupts_enabled() {
        reset_processes();
        set_running(None, b"");
        let input = create_file::<Machine>("/hello.txt", STREAM_FILE_INPUT as u32).unwrap();
        let mut output = [0; 32];
        assert!(file_read::<Machine>(input, &mut output) > 0);
        assert!(runtime::tests::file_interrupts_enabled());
        close(input);
        let output_file = create_file::<Machine>("/hello.txt", 3).unwrap();
        assert!(file_write::<Machine>(output_file, b"x", 0).is_err());
        assert!(runtime::tests::file_interrupts_enabled());
        close(output_file);
    }

    fn process_pair() -> (u32, u32, [u32; 2]) {
        reset_processes();
        let ends = create_pipe::<Machine>().unwrap();
        let first = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let second = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        locked::<Machine, _>(|io| {
            assert!(attach_handle(io, ends[0], first));
            assert!(attach_handle(io, ends[1], second));
        });
        runtime::locked::<Machine, _>(|table| {
            let first_index = table.find(first).unwrap();
            let second_index = table.find(second).unwrap();
            unsafe { (*table.record(first_index)).input = ends[0] };
            unsafe { (*table.record(second_index)).output = ends[1] };
        });
        (first, second, ends)
    }

    #[test]
    fn process_exit_frees_pipes_in_either_order() {
        for reverse in [false, true] {
            let (first, second, _) = process_pair();
            if reverse {
                assert_eq!(runtime::kill::<Machine>(second), Ok(()));
                assert_eq!(runtime::kill::<Machine>(first), Ok(()));
            } else {
                assert_eq!(runtime::kill::<Machine>(first), Ok(()));
                assert_eq!(runtime::kill::<Machine>(second), Ok(()));
            }
            assert!(unsafe { (*io()).pipes }.is_null());
        }
        reset_processes();
    }

    #[test]
    fn an_inherited_second_writer_keeps_the_pipe_alive() {
        reset_processes();
        let ends = create_pipe::<Machine>().unwrap();
        let first = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let first_index = runtime::locked::<Machine, _>(|table| table.find(first).unwrap());
        locked::<Machine, _>(|io| assert!(attach_handle(io, ends[1], first)));
        runtime::locked::<Machine, _>(|table| unsafe {
            (*table.record(first_index)).output = ends[1]
        });
        set_running(Some(first_index), b"");
        set_current_id(first);
        let second = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        runtime::finish_busy::<Machine>();
        set_running(None, b"");
        set_current_id(7);
        let writers = || locked::<Machine, _>(|io| unsafe { (*find_pipe(io, ends[1]).unwrap()).writers });
        assert_eq!(writers(), 2);
        assert_eq!(runtime::kill::<Machine>(first), Ok(()));
        assert_eq!(writers(), 1);
        assert_eq!(pipe_write::<Machine>(ends[1], b"ok"), Ok(2));
        assert_eq!(runtime::kill::<Machine>(second), Ok(()));
        assert_eq!(writers(), 0);
        close(ends[0]);
        assert!(unsafe { (*io()).pipes }.is_null());
        reset_processes();
    }

    #[test]
    fn duplicate_stream_handles_are_rejected_before_ownership_changes() {
        reset_processes();
        set_running(None, b"");
        let ends = create_pipe::<Machine>().unwrap();
        locked::<Machine, _>(|io| retain_handle(io, ends[1]));
        let options = StartOptions {
            path: 0,
            argv: 0,
            argc: 0,
            input: StreamSpec { kind: 0, handle: 0, path: 0 },
            output: StreamSpec {
                kind: STREAM_PIPE,
                handle: u64::from(ends[1]),
                path: 0,
            },
            error: StreamSpec {
                kind: STREAM_PIPE,
                handle: u64::from(ends[1]),
                path: 0,
            },
            group: 0,
        };
        let memory = vec![0; 512];
        set_running(None, &memory);
        let arguments = ["/bin/good"];
        let launch = runtime::SliceText(&arguments);
        assert_eq!(
            run_stream_options::<Machine>(options, "/bin/good", &launch, None, None, 256),
            0
        );
        let result = user_memory();
        let error = i32::from_le_bytes(result[260..264].try_into().unwrap());
        let state = locked::<Machine, _>(|io| {
            let pipe = find_pipe(io, ends[1]).unwrap();
            unsafe { ((*pipe).read_owner, (*pipe).write_owner, (*pipe).writers) }
        });
        assert_eq!(error, ERROR_INVALID);
        assert_eq!(state, (7, 0, 1));
        close(ends[1]);
        close(ends[0]);
        assert!(unsafe { (*io()).pipes }.is_null());
        reset_processes();
    }

    #[test]
    fn redirection_requires_the_pipe_end_matching_its_direction() {
        reset_processes();
        set_running(None, b"");
        let ends = create_pipe::<Machine>().unwrap();
        let spec = |handle| StreamSpec {
            kind: STREAM_PIPE,
            handle: u64::from(handle),
            path: 0,
        };
        assert_eq!(prepare_stream::<Machine>(spec(ends[1]), 0, false), Err(ERROR_INVALID));
        assert_eq!(prepare_stream::<Machine>(spec(ends[0]), 0, true), Err(ERROR_INVALID));
        assert_eq!(prepare_stream::<Machine>(spec(ends[0]), 0, false), Ok(ends[0]));
        assert_eq!(prepare_stream::<Machine>(spec(ends[1]), 0, true), Ok(ends[1]));

        assert_eq!(pipe_write::<Machine>(ends[1], b"x"), Ok(1));
        let mut output = [0];
        assert_eq!(read_handle::<Machine>(ends[1], &mut output, false), ERROR_PIPE_INVALID);
        assert!(write_handle::<Machine>(ends[0], b"y").is_err());
        assert_eq!(locked::<Machine, _>(|io| unsafe { (*find_pipe(io, ends[0]).unwrap()).len }), 1);
        close(ends[0]);
        close(ends[1]);
        assert!(unsafe { (*io()).pipes }.is_null());
        reset_processes();
    }

    #[test]
    fn stream_start_copies_paths_arguments_and_stream_handles() {
        reset_processes();
        set_running(None, b"");
        let ends = create_pipe::<Machine>().unwrap();
        let mut memory = vec![0; 512];
        for (offset, bytes) in [
            (0, &b"/bin/good\0"[..]),
            (16, &b"__msh_stage__\0"[..]),
            (32, &b"ls\0"[..]),
            (36, &b"/\0"[..]),
            (40, &b"/bin\0"[..]),
        ] {
            memory[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
        let path = 0u64;
        let argv = 64u64;
        let pointers = [16u64, 32u64, 36u64, 40u64];
        for (index, pointer) in pointers.iter().enumerate() {
            memory[argv as usize + index * 8..argv as usize + index * 8 + 8]
                .copy_from_slice(&pointer.to_le_bytes());
        }
        let mut options = StartOptions {
            path,
            argv,
            argc: 4,
            input: StreamSpec { kind: STREAM_PIPE, handle: u64::from(ends[0]), path: 0 },
            output: StreamSpec { kind: STREAM_PIPE, handle: u64::from(ends[1]), path: 0 },
            error: StreamSpec { kind: 0, handle: 0, path: 0 },
            group: 0,
        };
        let options_address = 128u64;
        let result_address = 256u64;
        memory.resize(512, 0);
        let option_bytes = unsafe {
            core::slice::from_raw_parts(
                (&options as *const StartOptions).cast::<u8>(),
                size_of::<StartOptions>(),
            )
        };
        memory[options_address as usize..options_address as usize + option_bytes.len()]
            .copy_from_slice(option_bytes);
        set_running(None, &memory);
        assert_eq!(run_stream_call::<Machine>(options_address, result_address), 0);
        let result = user_memory();
        let pid = u32::from_le_bytes(result[result_address as usize..][..4].try_into().unwrap());
        let error = i32::from_le_bytes(result[result_address as usize + 4..][..4].try_into().unwrap());
        assert_eq!(error, 0);
        assert_ne!(pid, 0);
        let process_index = runtime::locked::<Machine, _>(|table| table.find(pid).unwrap());
        let streams = runtime::locked::<Machine, _>(|table| {
            let process = table.get(process_index);
            (process.input, process.output, process.pipeline)
        });
        assert_eq!(streams, (ends[0], ends[1], pid));
        let arguments = runtime::locked::<Machine, _>(|table| {
            let arguments = *table.arguments(process_index).unwrap();
            (0..4).map(|index| {
                let mut bytes = [0; 512];
                let length = arguments.get::<Machine>(table.get(process_index), index, &mut bytes).unwrap();
                bytes[..length].to_vec()
            }).collect::<Vec<_>>()
        });
        assert_eq!(arguments[0], b"__msh_stage__");
        assert_eq!(arguments[1], b"ls");
        assert_eq!(arguments[2], b"/");
        assert_eq!(arguments[3], b"/bin");
        assert_eq!(runtime::kill::<Machine>(pid), Ok(()));
        close(ends[0]);
        close(ends[1]);

        let ends = create_pipe::<Machine>().unwrap();
        options.input.handle = u64::from(ends[0]);
        options.output.handle = u64::from(ends[1]);
        let option_bytes = unsafe {
            core::slice::from_raw_parts((&options as *const StartOptions).cast::<u8>(), size_of::<StartOptions>())
        };
        memory[options_address as usize..options_address as usize + option_bytes.len()]
            .copy_from_slice(option_bytes);
        runtime::tests::set_startable(false);
        set_running(None, &memory);
        assert_eq!(run_stream_call::<Machine>(options_address, result_address), 0);
        let result = user_memory();
        let error = i32::from_le_bytes(result[result_address as usize + 4..][..4].try_into().unwrap());
        assert_eq!(error, ERROR_NO_MEMORY);
        assert!(unsafe { (*io()).pipes }.is_null());
        runtime::tests::set_startable(true);
        reset_processes();
    }

    fn owned_pipe() -> (u32, usize, [u32; 2]) {
        reset_processes();
        set_running(None, b"");
        let pid = runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let index = runtime::locked::<Machine, _>(|table| table.find(pid).unwrap());
        set_running(Some(index), b"");
        set_current_id(pid);
        let ends = create_pipe::<Machine>().unwrap();
        (pid, index, ends)
    }

    #[test]
    fn owned_pipe_calls_preserve_order_and_report_full_empty_and_end() {
        let (pid, _, ends) = owned_pipe();
        let input: Vec<u8> = (0..pipe_capacity() + 100).map(|at| (at % 251) as u8).collect();
        assert_eq!(pipe_write_owned::<Machine>(ends[1], &input, false, Some(pid)), Ok(pipe_capacity()));
        assert_eq!(pipe_write_owned::<Machine>(ends[1], b"x", false, Some(pid)), Err(ERROR_WOULD_BLOCK));
        let mut output = vec![0; pipe_capacity()];
        assert_eq!(pipe_read_owned::<Machine>(ends[0], &mut output, false, Some(pid)), pipe_capacity() as i64);
        assert_eq!(output, input[..pipe_capacity()]);
        assert_eq!(pipe_read_owned::<Machine>(ends[0], &mut output[..1], false, Some(pid)), ERROR_WOULD_BLOCK);
        set_current_id(pid + 1);
        assert_eq!(pipe_read_owned::<Machine>(ends[0], &mut output[..1], false, Some(pid)), ERROR_PIPE_INVALID);
        assert_eq!(pipe_write_owned::<Machine>(ends[1], b"x", false, Some(pid)), Err(ERROR_PIPE_INVALID));
        set_current_id(pid);
        close(ends[1]);
        assert_eq!(pipe_read_owned::<Machine>(ends[0], &mut output[..1], false, Some(pid)), 0);
        close(ends[0]);
        close(ends[1]);
        let ends = create_pipe::<Machine>().unwrap();
        close(ends[0]);
        assert_eq!(pipe_write_owned::<Machine>(ends[1], b"x", false, Some(pid)), Err(ERROR_PIPE_CLOSED));
        close(ends[1]);
        set_running(None, b"");
        set_current_id(7);
        reset_processes();
    }

    #[test]
    fn a_waiting_pipe_write_keeps_its_input_mapped() {
        let (pid, index, ends) = owned_pipe();
        let full = vec![0; pipe_capacity()];
        assert_eq!(pipe_write_owned::<Machine>(ends[1], &full, false, Some(pid)), Ok(pipe_capacity()));
        let mut memory = vec![0; 512];
        let request = PipeRequest { length: 4, wait: 1 };
        memory[..16].copy_from_slice(unsafe {
            core::slice::from_raw_parts((&request as *const PipeRequest).cast::<u8>(), 16)
        });
        runtime::locked::<Machine, _>(|table| table.add_thread(index));
        set_running(Some(index), &memory);
        set_current_id(pid);
        // While it waits, another thread ends the program's wait and looks at the range.
        runtime::tests::probe_range_on_wait(pid, 32, ends[0]);
        assert_eq!(pipe_write_call::<Machine>(u64::from(ends[1]), 32, 0), 4);
        assert_eq!(runtime::tests::probed_range_busy(), Some(true));
        assert!(!runtime::user_range_busy::<Machine>(pid, 32, 4));
        close(ends[0]);
        close(ends[1]);
        set_running(None, b"");
        set_current_id(7);
        reset_processes();
    }

    #[test]
    fn kill_while_waiting_releases_the_pipe() {
        let (_, _, ends) = owned_pipe();
        runtime::tests::kill_on_wait(true);
        let mut byte = [0];
        assert_eq!(pipe_read_owned::<Machine>(ends[0], &mut byte, true, Some(owner())), ERROR_PIPE_INVALID);
        assert!(unsafe { (*io()).pipes }.is_null());
        set_running(None, b"");
        set_current_id(7);
        reset_processes();
    }

    #[test]
    fn pipe_syscalls_validate_ownership_and_do_not_consume_invalid_buffers() {
        let (pid, index, ends) = owned_pipe();
        let mut memory = vec![0; 512];
        let sync = |memory: &Vec<u8>| {
            set_running(Some(index), memory);
            set_current_id(pid);
        };
        sync(&memory);
        let request = PipeRequest { length: 3, wait: 0 };
        memory[..16].copy_from_slice(unsafe {
            core::slice::from_raw_parts((&request as *const PipeRequest).cast::<u8>(), 16)
        });
        memory[32..35].copy_from_slice(b"abc");
        sync(&memory);
        assert_eq!(pipe_write_call::<Machine>(u64::from(ends[1]), 32, 0), 3);
        memory[64..67].fill(0);
        sync(&memory);
        assert_eq!(pipe_read_call::<Machine>(u64::from(ends[0]), 64, 0), 3);
        assert_eq!(&user_memory()[64..67], b"abc");

        memory[32] = b'x';
        let request = PipeRequest { length: 2, wait: 0 };
        memory[..16].copy_from_slice(unsafe {
            core::slice::from_raw_parts((&request as *const PipeRequest).cast::<u8>(), 16)
        });
        sync(&memory);
        assert_eq!(pipe_write_call::<Machine>(u64::from(ends[1]), 32, 0), 2);
        let request = PipeRequest { length: 2, wait: 0 };
        memory[..16].copy_from_slice(unsafe {
            core::slice::from_raw_parts((&request as *const PipeRequest).cast::<u8>(), 16)
        });
        sync(&memory);
        assert_eq!(pipe_read_call::<Machine>(u64::from(ends[0]), 511, 0), (-1i64) as u64);
        let request = PipeRequest { length: 1, wait: 0 };
        memory[..16].copy_from_slice(unsafe {
            core::slice::from_raw_parts((&request as *const PipeRequest).cast::<u8>(), 16)
        });
        sync(&memory);
        assert_eq!(pipe_read_call::<Machine>(u64::from(ends[0]), 64, 0), 1);
        assert_eq!(user_memory()[64], b'x');
        set_current_id(pid + 1);
        assert_eq!(pipe_write_call::<Machine>(u64::from(ends[1]), 32, 0), (-1i64) as u64);
        set_current_id(pid);
        close(ends[0]);
        close(ends[1]);
        set_running(None, b"");
        set_current_id(7);
        reset_processes();
    }

    #[test]
    fn start_call_copies_environment_and_explicit_directory() {
        reset_processes();
        let mut memory = vec![0; 1024];
        for (offset, bytes) in [
            (0, &b"/bin/good\0"[..]),
            (16, &b"arg\0"[..]),
            (96, &b"A=B\0"[..]),
            (112, &b"/docs\0"[..]),
        ] {
            memory[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
        memory[64..72].copy_from_slice(&16u64.to_le_bytes());
        let options = StartOptions {
            path: 0,
            argv: 64,
            argc: 1,
            input: StreamSpec { kind: 0, handle: 0, path: 0 },
            output: StreamSpec { kind: 0, handle: 0, path: 0 },
            error: StreamSpec { kind: 0, handle: 0, path: 0 },
            group: 0,
        };
        let options_address = 256u64;
        let trailing_address = options_address + size_of::<StartOptions>() as u64;
        let result_address = 512u64;
        let option_bytes = unsafe {
            core::slice::from_raw_parts((&options as *const StartOptions).cast::<u8>(), size_of::<StartOptions>())
        };
        memory[options_address as usize..options_address as usize + option_bytes.len()]
            .copy_from_slice(option_bytes);
        for (offset, value) in [(trailing_address, 96u64), (trailing_address + 8, 1), (trailing_address + 16, 112)] {
            memory[offset as usize..offset as usize + 8].copy_from_slice(&value.to_le_bytes());
        }
        set_running(None, &memory);
        assert_eq!(crate::syscall::start_owned::<Machine>(options_address, result_address), 0);
        let result = user_memory();
        let pid = u32::from_le_bytes(result[result_address as usize..][..4].try_into().unwrap());
        let error = i32::from_le_bytes(result[result_address as usize + 4..][..4].try_into().unwrap());
        assert_eq!(error, 0);
        let process_index = runtime::locked::<Machine, _>(|table| table.find(pid).unwrap());
        let (process, arguments) = runtime::locked::<Machine, _>(|table| {
            (*table.get(process_index), *table.arguments(process_index).unwrap())
        });
        let mut directory = [0; PATH_CAPACITY];
        assert!(<Machine as Target>::read_context(
            &process,
            process.context_address,
            &mut directory[..arguments.directory_length as usize + 1],
        ));
        assert_eq!(&directory[..arguments.directory_length as usize + 1], b"/docs\0");
        let mut environment = [0; 4];
        assert!(<Machine as Target>::read_context(
            &process,
            arguments.environment_address,
            &mut environment,
        ));
        assert_eq!(&environment, b"A=B\0");
        let mut argument = [0; 4];
        assert_eq!(arguments.get::<Machine>(&process, 0, &mut argument), Some(3));
        assert_eq!(&argument, b"arg\0");
        assert_eq!(runtime::kill::<Machine>(pid), Ok(()));
        reset_processes();
    }
}
