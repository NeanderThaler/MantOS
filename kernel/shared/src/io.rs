//! Standard input, output and error streams for processes.
//!
//! A pipe and a redirected file each occupy one allocator page. Pipe data is a
//! ring in the rest of that page. Handles are transferred by the new start call;
//! ordinary child processes retain the streams they inherit.

use crate::console;
use crate::console::Console;
use crate::process::Streams;
use crate::runtime::{self, Target, ERROR_INVALID, ERROR_NO_MEMORY};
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

pub const STREAM_CONSOLE: u64 = 0;
pub const STREAM_PIPE: u64 = 1;
pub const STREAM_FILE_INPUT: u64 = 2;
pub const STREAM_FILE_OUTPUT: u64 = 3;
pub const STREAM_FILE_APPEND: u64 = 4;

const ERROR_WOULD_BLOCK: i64 = -2;
const ERROR_IO: i64 = -3;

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
    offset: u64,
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
            offset: 0,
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
            for handle in [input, output, error] {
                if handle != 0 {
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
            for handle in [input, output, error] {
                if handle != 0 {
                    release_handle::<T>(io, handle, pid);
                }
            }
        }
        release_creators::<T>(io, pid);
    });
}

fn valid_transfer<T: Target>(handle: u32) -> bool {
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
    for handle in [streams.input, streams.output, streams.error] {
        if handle != 0 && !valid_transfer::<T>(handle) {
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
        for handle in [streams.input, streams.output, streams.error] {
            if handle != 0 {
                release_handle::<T>(io, handle, owner);
            }
        }
    });
}

/// A place in the ring, for a position less than one round too far. The ARM1176 cannot
/// divide, so this is no remainder.
fn around(position: usize, capacity: usize) -> u32 {
    (if position >= capacity { position - capacity } else { position }) as u32
}

#[inline(never)]
fn pipe_write<T: Target>(handle: u32, bytes: &[u8]) -> Result<usize, i64> {
    let mut rest = bytes;
    let mut written = 0;
    let mut event = false;
    while !rest.is_empty() {
        let mut buffer = [0; IO_CHUNK];
        let count = rest.len().min(buffer.len());
        buffer[..count].copy_from_slice(&rest[..count]);
        let result = locked::<T, _>(|io| {
            let Some(pipe) = find_pipe(io, handle) else {
                return Err(ERROR_IO);
            };
            if unsafe { (*pipe).readers == 0 || (*pipe).writers == 0 } {
                return Err(ERROR_IO);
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
    if output.is_empty() {
        return 0;
    }
    let mut event = false;
    loop {
        let result = locked::<T, _>(|io| {
            let Some(pipe) = find_pipe(io, handle) else {
                return Err(ERROR_IO);
            };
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

/// What a file operation needs, copied so that interrupts can stay on during it. The
/// stream of the running program keeps the entry until the program ends.
struct FilePlace {
    path: [u8; PATH_CAPACITY],
    path_length: usize,
    mode: u32,
    offset: u64,
}

impl FilePlace {
    fn of<T: Target>(handle: u32) -> Option<Self> {
        locked::<T, _>(|io| {
            let file = unsafe { &*find_file(io, handle)? };
            Some(Self {
                path: file.path,
                path_length: file.path_length as usize,
                mode: file.mode,
                offset: file.offset,
            })
        })
    }

    fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_length]).unwrap_or("")
    }
}

fn file_read<T: Target>(handle: u32, output: &mut [u8]) -> i64 {
    if output.is_empty() {
        return 0;
    }
    let Some(place) = FilePlace::of::<T>(handle).filter(|place| place.mode == 2) else {
        return ERROR_IO;
    };
    let count = T::files_at(place.path(), |files| {
        #[cfg(test)]
        T::observe_file_operation();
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

fn file_write<T: Target>(handle: u32, bytes: &[u8]) -> Result<usize, i64> {
    let Some(place) = FilePlace::of::<T>(handle).filter(|place| place.mode >= 3) else {
        return Err(ERROR_IO);
    };
    // The start of the program has emptied or created the file.
    let written = T::files_at(place.path(), |files| {
        #[cfg(test)]
        T::observe_file_operation();
        files.append(place.path(), bytes)
    });
    if written == Some(true) { Ok(bytes.len()) } else { Err(ERROR_IO) }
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
    if handle == 0 {
        return read_console::<T>(wait);
    }
    if pipe_id(handle).is_some() {
        pipe_read::<T>(handle, output, wait)
    } else if file_id(handle).is_some() {
        file_read::<T>(handle, output)
    } else {
        ERROR_IO
    }
}

pub fn write_handle<T: Target>(handle: u32, bytes: &[u8]) -> Result<usize, i64> {
    if handle == 0 || pipe_id(handle).is_none() && file_id(handle).is_none() {
        return Err(ERROR_IO);
    }
    if pipe_id(handle).is_some() {
        return pipe_write::<T>(handle, bytes);
    }
    let mut rest = bytes;
    let mut written = 0;
    while !rest.is_empty() {
        let count = rest.len().min(FILE_CHUNK);
        match file_write::<T>(handle, &rest[..count]) {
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

fn prepare_stream<T: Target>(spec: StreamSpec) -> Result<u32, i32> {
    match spec.kind {
        STREAM_CONSOLE => Ok(0),
        STREAM_PIPE => {
            let handle = u32::try_from(spec.handle).map_err(|_| ERROR_INVALID)?;
            if handle == 0 || !valid_transfer::<T>(handle) {
                return Err(ERROR_INVALID);
            }
            Ok(handle)
        }
        STREAM_FILE_INPUT | STREAM_FILE_OUTPUT | STREAM_FILE_APPEND => {
            let mut path = [0; PATH_CAPACITY];
            let path = syscall::copy_path::<T>(spec.path, &mut path).ok_or(ERROR_INVALID)?;
            let mode = spec.kind as u32;
            let ready = match spec.kind {
                STREAM_FILE_OUTPUT => T::files_at(path, |files| files.write(path, &[])),
                STREAM_FILE_APPEND => T::files_at(path, |files| files.append(path, &[])),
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
    let path = launch.path();
    if options.group > u64::from(u32::MAX) {
        write_start_result::<T>(result_address, 0, ERROR_INVALID, 0);
        return 0;
    }
    let input = match prepare_stream::<T>(options.input) {
        Ok(handle) => handle,
        Err(error) => {
            write_start_result::<T>(result_address, 0, error, 0);
            return 0;
        }
    };
    let output = match prepare_stream::<T>(options.output) {
        Ok(handle) => handle,
        Err(error) => {
            abort_streams::<T>(Streams { input, output: 0, error: 0, pipeline: 0 });
            write_start_result::<T>(result_address, 0, error, 0);
            return 0;
        }
    };
    let error = match prepare_stream::<T>(options.error) {
        Ok(handle) => handle,
        Err(error) => {
            abort_streams::<T>(Streams { input, output, error: 0, pipeline: 0 });
            write_start_result::<T>(result_address, 0, error, 0);
            return 0;
        }
    };
    let streams = Streams { input, output, error, pipeline: options.group as u32 };
    match runtime::start_with_streams::<T>(path, &launch, streams) {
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
        let Some(output) = T::user_memory(address, length as usize, true) else {
            return u64::MAX - 1;
        };
        return read_handle::<T>(streams.input, unsafe { &mut *output }, wait != 0) as u64;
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
        reset_processes, set_current_id, set_running, user_memory, Machine,
    };
    use std::vec;
    use std::vec::Vec;

    fn owner() -> u32 {
        <Machine as Target>::current_id()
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
    fn file_operations_run_with_interrupts_enabled() {
        reset_processes();
        set_running(None, b"");
        let input = create_file::<Machine>("/hello.txt", STREAM_FILE_INPUT as u32).unwrap();
        let mut output = [0; 32];
        assert!(file_read::<Machine>(input, &mut output) > 0);
        assert!(runtime::tests::file_interrupts_enabled());
        close(input);
        let output_file = create_file::<Machine>("/hello.txt", 3).unwrap();
        assert!(file_write::<Machine>(output_file, b"x").is_err());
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
        let options = StartOptions {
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
        reset_processes();
    }
}
