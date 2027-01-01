//! Supervised programs that offer named services.

#[cfg(test)]
extern crate std;

use core::fmt::Write;
#[cfg(not(test))]
use core::ptr::addr_of_mut;

use crate::files::{FileError, FileSystem};
use crate::message_abi::{Error, ModuleInfo};
use crate::messages;
use crate::runtime::{self, Target};
use crate::settings;

use mantos_abi::config::parse_modules;
pub use mantos_abi::config::{MAX_MODULES, MODULES as CONFIG};
pub const MAX_IMAGE: usize = 256 * 1024;
const PAGE: usize = 4096;
/// A saved program is a chain of pages. A page starts with the address of the next one, or 0.
const HEADER: usize = 16;
/// The bytes of the program in each page of the chain, after the header.
const DATA: usize = PAGE - HEADER;
const SECOND: u64 = 100;
const READY: u64 = 5 * SECOND;
const WINDOW: u64 = 60 * SECOND;
const MAX_FAILURES: u32 = 3;
const RELOAD: u64 = 4;
const OFF: u8 = 0;
const STARTING: u8 = 1;
const RUNNING: u8 = 2;
const CURRENT: u8 = 1;
const FALLBACK: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Module {
    name: [u8; 32],
    state: u8,
    version: u8,
    enabled: bool,
    pid: u32,
    candidate: u32,
    previous: u32,
    registered: u32,
    deadline: u64,
    candidate_deadline: u64,
    started: u64,
    failures: u32,
    failure_first: u64,
    fallback_first: u64,
    fallback_length: usize,
    has_fallback: bool,
}

impl Module {
    const EMPTY: Self = Self {
        name: [0; 32],
        state: OFF,
        version: CURRENT,
        enabled: false,
        pid: 0,
        candidate: 0,
        previous: 0,
        registered: 0,
        deadline: 0,
        candidate_deadline: 0,
        started: 0,
        failures: 0,
        failure_first: 0,
        fallback_first: 0,
        fallback_length: 0,
        has_fallback: false,
    };

    fn len(&self) -> usize {
        self.name.iter().position(|byte| *byte == 0).unwrap_or(32)
    }
    fn text(&self) -> &str {
        core::str::from_utf8(&self.name[..self.len()]).unwrap_or("")
    }
}

struct Manager {
    slots: [Module; MAX_MODULES],
    initialized: bool,
}

impl Manager {
    const fn new() -> Self {
        Self {
            slots: [Module::EMPTY; MAX_MODULES],
            initialized: false,
        }
    }
}

#[cfg(not(test))]
static mut MANAGER: Manager = Manager::new();
#[cfg(test)]
std::thread_local! {
    static MANAGER: std::cell::RefCell<Manager> = std::cell::RefCell::new(Manager::new());
}

fn manager<R>(operation: impl FnOnce(&mut Manager) -> R) -> R {
    #[cfg(not(test))]
    {
        operation(unsafe { &mut *addr_of_mut!(MANAGER) })
    }
    #[cfg(test)]
    {
        MANAGER.with(|manager| operation(&mut manager.borrow_mut()))
    }
}

fn locked<T: Target, R>(operation: impl FnOnce(&mut Manager) -> R) -> R {
    T::hold();
    let result = manager(operation);
    T::release();
    result
}

fn name(text: &str) -> Option<[u8; 32]> {
    mantos_abi::config::module_name(text)
}

pub(crate) fn configured(name: &[u8; 32]) -> bool {
    manager(|manager| manager.slots.iter().any(|module| module.name == *name))
}

fn path<'a>(prefix: &str, module: &Module, output: &'a mut [u8; 64]) -> Option<&'a str> {
    let prefix = prefix.as_bytes();
    let length = prefix.len() + module.len();
    if length >= output.len() {
        return None;
    }
    output[..prefix.len()].copy_from_slice(prefix);
    output[prefix.len()..length].copy_from_slice(&module.name[..module.len()]);
    output[length] = 0;
    core::str::from_utf8(&output[..length]).ok()
}

struct Line([u8; 256], usize);
impl Line {
    fn new() -> Self {
        Self([0; 256], 0)
    }
    fn finish<T: Target>(&self) {
        if let Ok(text) = core::str::from_utf8(&self.0[..self.1]) {
            T::log(text);
        }
    }
}
impl Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.1.checked_add(text.len()).ok_or(core::fmt::Error)?;
        if end > self.0.len() {
            return Err(core::fmt::Error);
        }
        self.0[self.1..end].copy_from_slice(text.as_bytes());
        self.1 = end;
        Ok(())
    }
}

fn report<T: Target>(kind: &str, module: &Module, reason: &str) {
    let mut line = Line::new();
    if write!(&mut line, "module {}: {kind}: {reason}\n", module.text()).is_err() {
        return;
    }
    line.finish::<T>();
}

fn free_pages<T: Target>(mut page: u64) {
    while page != 0 {
        let Some(pointer) = T::page_pointer(page) else {
            return;
        };
        let next = unsafe { *(pointer as *const u64) };
        T::free_page(page);
        page = next;
    }
}

/// Reads `output` at `offset` from a program of `length` bytes in a chain of pages.
/// Returns the number of bytes copied, or `None` if the chain ends too early.
///
/// # Safety
/// `page_pointer` must return a pointer to a whole page for `first` and each following page.
pub unsafe fn read_chain(
    first: u64,
    length: usize,
    offset: u64,
    output: &mut [u8],
    page_pointer: impl Fn(u64) -> Option<*mut u8>,
) -> Option<usize> {
    let next = |page| {
        let pointer = page_pointer(page)?;
        Some(unsafe { *(pointer as *const u64) }).filter(|&next| next != 0)
    };
    let mut page = first;
    for _ in 0..offset / DATA as u64 {
        page = next(page)?;
    }
    let mut within = (offset % DATA as u64) as usize;
    let count = output.len().min(length.saturating_sub(offset as usize));
    let mut copied = 0;
    while copied < count {
        if within == DATA {
            page = next(page)?;
            within = 0;
        }
        let pointer = page_pointer(page)?;
        let amount = (count - copied).min(DATA - within);
        unsafe {
            core::ptr::copy_nonoverlapping(
                pointer.add(HEADER + within),
                output.as_mut_ptr().add(copied),
                amount,
            );
        }
        copied += amount;
        within += amount;
    }
    Some(copied)
}

fn read_fallback<T: Target>(module: &mut Module, prefix: &str) -> bool {
    let mut storage = [0; 64];
    let Some(path) = path(prefix, module, &mut storage) else {
        return false;
    };
    if !T::files_with_interrupts(|files| files.is_file(path)).unwrap_or(false) {
        return true;
    }
    let mut first = 0;
    let mut previous = 0;
    let mut total = 0;
    let mut valid = true;
    while total < MAX_IMAGE {
        let Some(page) = T::allocate_page() else {
            valid = false;
            break;
        };
        let Some(pointer) = T::page_pointer(page) else {
            T::free_page(page);
            valid = false;
            break;
        };
        unsafe { pointer.write_bytes(0, PAGE) };
        let count = DATA.min(MAX_IMAGE - total);
        let read = T::files_with_interrupts(|files| {
            files.read_range(path, total as u64, unsafe {
                core::slice::from_raw_parts_mut(pointer.add(HEADER), count)
            })
        })
        .unwrap_or(None);
        let Some(read) = read.filter(|read| *read != 0) else {
            T::free_page(page);
            if read.is_none() {
                valid = false;
            }
            break;
        };
        if first == 0 {
            first = page;
        }
        if previous != 0 {
            let Some(old) = T::page_pointer(previous) else {
                T::free_page(page);
                valid = false;
                break;
            };
            unsafe { *(old as *mut u64) = page };
        }
        total += read;
        previous = page;
        if read < count {
            break;
        }
    }
    if valid && total == MAX_IMAGE {
        let mut extra = [0];
        valid = T::files_with_interrupts(|files| files.read_range(path, total as u64, &mut extra))
            .unwrap_or(None)
            == Some(0);
    }
    if !valid || total == 0 {
        free_pages::<T>(first);
        return false;
    }
    module.fallback_first = first;
    module.fallback_length = total;
    module.has_fallback = true;
    true
}

/// Whether a module can have this name.
pub fn is_name(text: &str) -> bool {
    name(text).is_some()
}

/// Whether `pid` is the process which the manager runs for the module `name`,
/// or the one which is about to replace it.
pub fn runs<T: Target>(name: &str, pid: u32) -> bool {
    let Some(name) = self::name(name) else {
        return false;
    };
    pid != 0
        && locked::<T, _>(|manager| {
            manager
                .slots
                .iter()
                .any(|module| module.name == name && (module.pid == pid || module.candidate == pid))
        })
}

/// Checks the text of [`CONFIG`]. An error is the number of the line.
pub fn check(text: &str) -> Result<(), usize> {
    parse(text, &mut Manager::new())
}

fn parse(text: &str, manager: &mut Manager) -> Result<(), usize> {
    parse_modules(text, |index, name| {
        manager.slots[index] = Module {
            name,
            enabled: true,
            ..Module::EMPTY
        };
    })
}

fn parse_complete(text: &str, manager: &mut Manager) -> Result<(), usize> {
    // List items have the same YAML path as their parent key.
    let mut modules = 0;
    for line in text.lines() {
        let content = line.trim_start_matches(' ');
        if line.len() == content.len()
            && (content == "modules:" || content.starts_with("modules: "))
        {
            modules += 1;
        }
    }
    if modules != 1 {
        return Err(mantos_abi::config::INCOMPLETE);
    }
    parse(text, manager)
}

/// Reads the configuration and caches every fallback before the disk can fail.
pub fn initialize<T: Target>() {
    if locked::<T, _>(|manager| manager.initialized) {
        return;
    }
    locked::<T, _>(|manager| {
        manager.slots = [Module::EMPTY; MAX_MODULES];
        struct Log<T>(core::marker::PhantomData<T>);
        impl<T: Target> Write for Log<T> {
            fn write_str(&mut self, text: &str) -> core::fmt::Result {
                T::log(text);
                Ok(())
            }
        }
        let loaded = unsafe {
            settings::load::<T, _>(CONFIG, &mut Log(core::marker::PhantomData::<T>), |text| {
                parse(text, manager)
            })
        };
        if loaded.is_none() {
            manager.slots = [Module::EMPTY; MAX_MODULES];
        }
        for module in &mut manager.slots {
            if module.name[0] == 0 {
                continue;
            }
            read_fallback::<T>(module, "/MantOS/kernel/fallback/");
        }
        manager.initialized = true;
    });
}

fn current_path<'a>(module: &Module, output: &'a mut [u8; 64]) -> Option<&'a str> {
    path("/MantOS/kernel/current/", module, output)
}

fn launch<T: Target>(module: &mut Module, version: u8) -> Result<u32, i32> {
    let argument = module.text();
    let pid = if version == FALLBACK {
        if !module.has_fallback {
            return Err(runtime::ERROR_NOT_FOUND);
        }
        runtime::start_memory::<T>(
            "/MantOS/kernel/fallback/module",
            module.fallback_first,
            module.fallback_length,
            &[argument],
        )?
    } else {
        let mut storage = [0; 64];
        let Some(path) = current_path(module, &mut storage) else {
            return Err(runtime::ERROR_NOT_FOUND);
        };
        runtime::start_detached::<T>(path, &[argument])?
    };
    let now = T::now();
    module.pid = pid;
    module.version = version;
    module.state = STARTING;
    module.started = now;
    module.deadline = now.saturating_add(READY);
    module.registered = 0;
    Ok(pid)
}

fn current_process_id<T: Target>() -> Option<u32> {
    let index = T::current_process()?;
    Some(runtime::locked::<T, _>(|table| table.get(index).id))
}

fn end<T: Target>(pid: u32) {
    if pid == 0 || current_process_id::<T>() == Some(pid) {
        return;
    }
    if runtime::is_running::<T>(pid) {
        let _ = runtime::kill::<T>(pid);
    }
    if !runtime::is_running::<T>(pid) {
        let _ = runtime::wait::<T>(pid);
    }
}

fn failure<T: Target>(module: &mut Module, reason: &str) {
    let mut reason = reason;
    loop {
        let now = T::now();
        if module.failures == 0 || now.saturating_sub(module.failure_first) >= WINDOW {
            module.failure_first = now;
            module.failures = 1;
        } else {
            module.failures = module.failures.saturating_add(1);
        }
        report::<T>("failed", module, reason);
        if module.failures >= MAX_FAILURES || !module.has_fallback {
            module.state = OFF;
            module.enabled = false;
            let reason = if module.failures >= MAX_FAILURES {
                "three failures within 60 seconds"
            } else {
                "no fallback"
            };
            report::<T>("off", module, reason);
            return;
        }
        if launch::<T>(module, FALLBACK).is_ok() {
            return;
        }
        reason = "cannot start fallback";
    }
}

/// Starts the current version, or the fallback if there is no current one.
fn start_module<T: Target>(module: &mut Module) -> bool {
    let mut storage = [0; 64];
    let has_current = current_path(module, &mut storage).is_some_and(|path| {
        T::files_with_interrupts(|files| files.is_file(path)).unwrap_or(false)
    });
    let started = launch::<T>(module, if has_current { CURRENT } else { FALLBACK }).is_ok();
    if !started {
        failure::<T>(module, "cannot start module");
    }
    started
}

fn read_fallback_for_reload<T: Target>(module: &mut Module) -> Result<bool, ()> {
    let mut storage = [0; 64];
    let Some(path) = path("/MantOS/kernel/fallback/", module, &mut storage) else {
        return Err(());
    };
    let mut probe = [0];
    match T::files_with_interrupts(|files| files.read_range_result(path, 0, &mut probe)) {
        Some(Ok(_)) => {}
        Some(Err(crate::files::FileError::NotFound)) => return Ok(false),
        _ => return Err(()),
    }
    if read_fallback::<T>(module, "/MantOS/kernel/fallback/") {
        Ok(true)
    } else {
        Err(())
    }
}

fn discard_new<T: Target>(modules: &[Module], old: &[Module; MAX_MODULES]) {
    for module in modules {
        if module.name[0] == 0 || old.iter().any(|old| old.name == module.name) {
            continue;
        }
        end::<T>(module.pid);
        end::<T>(module.candidate);
        if module.fallback_first != 0 {
            free_pages::<T>(module.fallback_first);
        }
    }
}

fn reload_text<T: Target>(manager: &mut Manager, text: &str) -> i64 {
    let mut candidate = Manager::new();
    if parse_complete(text, &mut candidate).is_err() {
        return Error::InvalidArgument as i64;
    }
    let old = manager.slots;
    let caller = T::current_id();
    if caller != 0
        && old.iter().any(|module| {
            module.name[0] != 0
                && !candidate.slots.iter().any(|new| new.name == module.name)
                && (module.pid == caller || module.candidate == caller)
        })
    {
        return Error::Busy as i64;
    }
    for module in &mut candidate.slots {
        if module.name[0] == 0 || old.iter().any(|old| old.name == module.name) {
            continue;
        }
        if read_fallback_for_reload::<T>(module).is_err() {
            discard_new::<T>(&candidate.slots, &old);
            return Error::NoMemory as i64;
        }
    }
    let mut next = Manager::new();
    for (index, module) in candidate.slots.iter().enumerate() {
        if module.name[0] == 0 {
            continue;
        }
        next.slots[index] = old
            .iter()
            .find(|old| old.name == module.name)
            .copied()
            .unwrap_or(*module);
    }
    let mut started = true;
    for module in &mut next.slots {
        if module.name[0] == 0 || old.iter().any(|old| old.name == module.name) {
            continue;
        }
        if module.enabled && module.state == OFF && !start_module::<T>(module) {
            started = false;
            break;
        }
    }
    if !started {
        discard_new::<T>(&next.slots, &old);
        return Error::NoMemory as i64;
    }
    // Publish first so a tick cannot restart a removed entry while it is ended.
    manager.slots = next.slots;
    manager.initialized = true;
    for module in &old {
        if module.name[0] == 0 || candidate.slots.iter().any(|new| new.name == module.name) {
            continue;
        }
        end::<T>(module.pid);
        end::<T>(module.candidate);
        if module.fallback_first != 0 {
            free_pages::<T>(module.fallback_first);
        }
    }
    0
}

fn fail_active<T: Target>(module: &mut Module, reason: &str) {
    let pid = module.pid;
    let candidate = module.candidate;
    module.pid = 0;
    module.candidate = 0;
    module.previous = 0;
    module.candidate_deadline = 0;
    module.registered = 0;
    module.state = OFF;
    end::<T>(candidate);
    end::<T>(pid);
    failure::<T>(module, reason);
}

fn fail_candidate<T: Target>(module: &mut Module, reason: &str) {
    let pid = module.candidate;
    module.candidate = 0;
    module.previous = 0;
    module.candidate_deadline = 0;
    if module.registered == pid {
        module.registered = 0;
    }
    end::<T>(pid);
    report::<T>("replacement failed", module, reason);
}

fn promote<T: Target>(module: &mut Module) {
    let old = module.pid;
    module.pid = module.candidate;
    module.candidate = 0;
    module.previous = 0;
    module.candidate_deadline = 0;
    module.state = RUNNING;
    module.version = CURRENT;
    module.started = T::now();
    module.deadline = module.started.saturating_add(READY);
    module.registered = module.pid;
    end::<T>(old);
    report::<T>("replaced", module, "ready");
}

/// Checks process ends and all deadlines from a permanent kernel thread.
pub fn tick<T: Target>() {
    locked::<T, _>(|manager| {
        if !manager.initialized {
            return;
        }
        let now = T::now();
        for module in &mut manager.slots {
            if module.name[0] == 0 {
                continue;
            }
            if module.state == OFF {
                if module.enabled && module.started == 0 {
                    start_module::<T>(module);
                }
                continue;
            }
            if module.candidate != 0 && !runtime::is_running::<T>(module.candidate) {
                fail_candidate::<T>(module, "process ended");
            }
            if module.pid != 0 && !runtime::is_running::<T>(module.pid) {
                fail_active::<T>(module, "process ended or faulted");
                continue;
            }
            if module.state == STARTING && now >= module.deadline {
                fail_active::<T>(module, "not ready in time");
                continue;
            }
            if module.candidate != 0 && now >= module.candidate_deadline {
                fail_candidate::<T>(module, "replacement not ready in time");
            }
            if module.state == RUNNING && now >= module.deadline {
                fail_active::<T>(module, "no sign of life in time");
            }
        }
    });
}

/// The next module deadline, or the caller's original wait limit.
pub fn wait_timeout<T: Target>(requested: u32) -> u32 {
    locked::<T, _>(|manager| {
        if !manager.initialized {
            return requested;
        }
        let now = T::now();
        let mut next = None;
        for module in &mut manager.slots {
            if module.name[0] == 0 || module.state == OFF {
                continue;
            }
            for deadline in [module.deadline, module.candidate_deadline] {
                if deadline != 0 {
                    next = Some(next.map_or(deadline, |old: u64| old.min(deadline)));
                }
            }
        }
        next.map_or(requested, |deadline| {
            let timeout = if deadline <= now {
                1
            } else {
                (deadline - now).min(u32::MAX as u64) as u32
            };
            requested.min(timeout)
        })
    })
}

/// Waits in one of the two permanent kernel loops, never in a program.
pub fn kernel_wait<T: Target>(requested: u32) -> bool {
    tick::<T>();
    T::wait_event(wait_timeout::<T>(requested))
}

fn find(module_manager: &mut Manager, pid: u32) -> Option<usize> {
    if pid == 0 {
        return None;
    }
    module_manager
        .slots
        .iter()
        .position(|module| module.pid == pid || module.candidate == pid)
}

/// Syscall 81: register, ready, or alive for the calling module process.
#[inline(never)]
pub fn status_call<T: Target>(operation: u64, address: u64) -> i64 {
    let mut storage = [0; 512];
    let Some(text) = crate::syscall::copy_path::<T>(address, &mut storage) else {
        return -1;
    };
    let Some(name) = name(text) else { return -1 };
    let pid = T::current_id();
    locked::<T, _>(|manager| {
        let Some(index) = find(manager, pid) else {
            return Error::NoService as i64;
        };
        let module = &mut manager.slots[index];
        if module.name != name {
            return Error::NoService as i64;
        }
        match operation {
            2 => {
                let previous = if module.candidate == pid {
                    module.previous
                } else {
                    0
                };
                messages::module_register_name::<T>(name, previous) as i64
            }
            1 => {
                if module.registered != pid && module.pid != pid && module.candidate != pid {
                    return Error::NoService as i64;
                }
                if module.candidate != pid && module.state != STARTING {
                    return Error::InvalidArgument as i64;
                }
                let previous = if module.candidate == pid {
                    module.previous
                } else {
                    0
                };
                let result = messages::module_ready::<T>(name, pid, previous);
                if result == 0 {
                    if module.candidate == pid {
                        promote::<T>(module);
                    } else {
                        module.state = RUNNING;
                        module.started = T::now();
                        module.deadline = module.started.saturating_add(READY);
                        module.registered = pid;
                    }
                }
                result as i64
            }
            0 => {
                if module.state != RUNNING || module.pid != pid {
                    return Error::InvalidArgument as i64;
                }
                module.deadline = T::now().saturating_add(READY);
                0
            }
            _ => Error::InvalidArgument as i64,
        }
    })
}

fn read_reload(
    files: &mut dyn FileSystem,
    path: &str,
    bytes: &mut [u8],
) -> Result<usize, FileError> {
    let size = files.file_size_result(path)?;
    let length = files.read_range_result(path, 0, bytes)?;
    if length > bytes.len() {
        return Err(FileError::BufferTooSmall);
    }
    if size.is_some_and(|size| size != length as u64) {
        return Err(FileError::Io);
    }
    let mut extra = [0];
    if files.read_range_result(path, length as u64, &mut extra)? != 0 {
        return Err(FileError::Io);
    }
    Ok(length)
}

fn reload_call_with<T: Target>(read: impl FnOnce(&mut [u8]) -> Result<usize, FileError>) -> i64 {
    let mut bytes = [0; 4096];
    let length = match read(&mut bytes) {
        Ok(length) if length <= bytes.len() => length,
        _ => return Error::InvalidArgument as i64,
    };
    let Ok(text) = core::str::from_utf8(&bytes[..length]) else {
        return Error::InvalidArgument as i64;
    };
    locked::<T, _>(|manager| reload_text::<T>(manager, text))
}

fn reload_call<T: Target>(path: &str) -> i64 {
    reload_call_with::<T>(|bytes| {
        T::files_with_interrupts(|files| read_reload(files, path, bytes))
            .unwrap_or(Err(FileError::Io))
    })
}

/// Syscall 82: start, stop, replace, or reload modules.
#[inline(never)]
pub fn control_call<T: Target>(operation: u64, name_address: u64, path_address: u64) -> i64 {
    if operation == RELOAD {
        if path_address == 0 {
            return reload_call::<T>(CONFIG);
        }
        let mut path_storage = [0; 512];
        let Some(path) = crate::syscall::copy_path::<T>(path_address, &mut path_storage) else {
            return -1;
        };
        let path = if path.is_empty() { CONFIG } else { path };
        if path != CONFIG {
            return Error::InvalidArgument as i64;
        }
        return reload_call::<T>(path);
    }
    let mut name_storage = [0; 512];
    let Some(text) = crate::syscall::copy_path::<T>(name_address, &mut name_storage) else {
        return -1;
    };
    let Some(name) = name(text) else { return -1 };
    let mut path_storage = [0; 512];
    let replacement = if operation == 3 {
        let Some(path) = crate::syscall::copy_path::<T>(path_address, &mut path_storage) else {
            return -1;
        };
        if path.is_empty() {
            return -1;
        }
        Some(path)
    } else {
        None
    };
    locked::<T, _>(|manager| {
        let index = manager.slots.iter().position(|module| module.name == name);
        let Some(index) = index else {
            return Error::NoService as i64;
        };
        let module = &mut manager.slots[index];
        let caller = T::current_id();
        if matches!(operation, 2 | 3) && (module.pid == caller || module.candidate == caller) {
            return Error::Busy as i64;
        }
        match operation {
            1 => {
                if module.state == OFF {
                    module.enabled = true;
                    module.failures = 0;
                    module.failure_first = 0;
                    if start_module::<T>(module) {
                        0
                    } else {
                        Error::NoMemory as i64
                    }
                } else {
                    Error::Busy as i64
                }
            }
            2 => {
                module.enabled = false;
                let active = module.pid;
                let candidate = module.candidate;
                module.pid = 0;
                module.candidate = 0;
                module.candidate_deadline = 0;
                module.registered = 0;
                module.state = OFF;
                end::<T>(active);
                end::<T>(candidate);
                0
            }
            3 => {
                if module.state != RUNNING || module.pid == 0 || module.candidate != 0 {
                    return Error::Busy as i64;
                }
                let path = replacement.unwrap();
                let result = runtime::start_detached::<T>(path, &[module.text()]);
                match result {
                    Ok(pid) => {
                        module.candidate = pid;
                        module.previous = module.pid;
                        module.candidate_deadline = T::now().saturating_add(READY);
                        0
                    }
                    Err(_) => Error::NoMemory as i64,
                }
            }
            _ => Error::InvalidArgument as i64,
        }
    })
}

/// Syscall 83: copies records after a record index, in configuration order.
#[inline(never)]
pub fn list_call<T: Target>(after: u64, address: u64, capacity: u64) -> u64 {
    let capacity = usize::try_from(capacity)
        .unwrap_or(usize::MAX)
        .min(MAX_MODULES);
    if capacity == 0 {
        return 0;
    }
    let after = usize::try_from(after).unwrap_or(usize::MAX);
    locked::<T, _>(|manager| {
        if !T::writable(address, capacity * size_of::<ModuleInfo>()) {
            return 0;
        }
        let now = T::now();
        let mut index = 0;
        let mut written = 0;
        for module in &manager.slots {
            if module.name[0] == 0 {
                continue;
            }
            if index < after {
                index += 1;
                continue;
            }
            if written == capacity {
                break;
            }
            let info = ModuleInfo {
                name: module.name,
                state: u64::from(module.state),
                version: u64::from(module.version),
                process: u64::from(module.pid),
                failures: u64::from(module.failures),
                elapsed: if module.state == OFF {
                    0
                } else {
                    now.saturating_sub(module.started)
                },
            };
            let Some(output) = address.checked_add((written * size_of::<ModuleInfo>()) as u64)
            else {
                break;
            };
            if !T::copy_to_user(output, unsafe {
                core::slice::from_raw_parts(
                    (&info as *const ModuleInfo).cast::<u8>(),
                    size_of::<ModuleInfo>(),
                )
            }) {
                break;
            }
            index += 1;
            written += 1;
        }
        written
    }) as u64
}

/// Host-test reset; production state is process-global.
#[cfg(test)]
pub fn reset() {
    manager(|manager| *manager = Manager::new());
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::runtime::tests::{
        block_count, crash_process, process_count, reset_processes, set_available, set_current_id,
        set_module_files, set_running, set_startable, set_ticks, user_memory, Machine,
    };
    use std::vec;
    use std::vec::Vec;

    fn memory(text: &str) -> Vec<u8> {
        let mut bytes = vec![0; 8192];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        bytes
    }

    fn status(pid: u32, operation: u64) -> i64 {
        set_running(None, &memory("test-module"));
        set_current_id(pid);
        status_call::<Machine>(operation, 0)
    }

    fn control(operation: u64, path: &str) -> i64 {
        let mut bytes = memory("test-module");
        bytes[512..512 + path.len()].copy_from_slice(path.as_bytes());
        set_running(None, &bytes);
        control_call::<Machine>(operation, 0, 512)
    }

    fn reload(text: &str) -> i64 {
        manager(|manager| reload_text::<Machine>(manager, text))
    }

    const LEGACY_RELOAD_TEXT: &[u8] = b"modules:\n";

    // Keep legacy reads usable so the test detects any fallback to them.
    struct ReloadFiles {
        error: FileError,
    }

    impl FileSystem for ReloadFiles {
        fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool {
            false
        }

        fn read(&mut self, _: &str, output: &mut [u8]) -> Option<usize> {
            output[..LEGACY_RELOAD_TEXT.len()].copy_from_slice(LEGACY_RELOAD_TEXT);
            Some(LEGACY_RELOAD_TEXT.len())
        }

        fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
            if offset == 0 {
                self.read(path, output)
            } else {
                Some(0)
            }
        }

        fn read_range_result(&mut self, _: &str, _: u64, _: &mut [u8]) -> Result<usize, FileError> {
            Err(self.error)
        }

        fn file_size_result(&mut self, _: &str) -> Result<Option<u64>, FileError> {
            Ok(Some(LEGACY_RELOAD_TEXT.len() as u64))
        }

        fn write(&mut self, _: &str, _: &[u8]) -> bool {
            false
        }

        fn is_file(&mut self, _: &str) -> bool {
            true
        }

        fn is_directory(&mut self, _: &str) -> bool {
            false
        }
    }

    fn poll() {
        set_current_id(0);
        tick::<Machine>();
    }

    fn configure(fallback: bool) {
        reset();
        reset_processes();
        set_module_files(true);
        let page = if fallback {
            let page = <Machine as Target>::allocate_page().unwrap();
            unsafe {
                core::ptr::write_bytes(<Machine as Target>::page_pointer(page).unwrap(), 0, PAGE)
            };
            page
        } else {
            0
        };
        manager(|manager| {
            manager.initialized = true;
            manager.slots[0] = Module {
                name: name("test-module").unwrap(),
                enabled: true,
                fallback_first: page,
                fallback_length: if fallback { 7 } else { 0 },
                has_fallback: fallback,
                ..Module::EMPTY
            };
        });
    }

    fn start_ready() -> u32 {
        assert_eq!(control(1, ""), 0);
        let pid = manager(|manager| manager.slots[0].pid);
        assert_eq!(status(pid, 2), 0);
        assert_eq!(status(pid, 1), 0);
        pid
    }

    fn program_byte(index: usize) -> u8 {
        (index % 251) as u8
    }

    /// A chain of full pages. The address of a page is its number, starting with 1.
    fn chain(count: usize) -> Vec<Vec<u64>> {
        let mut pages = vec![vec![0u64; PAGE / 8]; count];
        for (number, page) in pages.iter_mut().enumerate() {
            page[0] = if number + 1 < count { number as u64 + 2 } else { 0 };
            let bytes =
                unsafe { core::slice::from_raw_parts_mut(page.as_mut_ptr().cast::<u8>(), PAGE) };
            for (index, byte) in bytes[HEADER..].iter_mut().enumerate() {
                *byte = program_byte(number * DATA + index);
            }
        }
        pages
    }

    fn read(pages: &[Vec<u64>], length: usize, offset: usize, size: usize) -> Option<Vec<u8>> {
        let mut output = vec![0; size];
        let count = unsafe {
            read_chain(1, length, offset as u64, &mut output, |page| {
                let page = pages.get(usize::try_from(page).ok()?.checked_sub(1)?)?;
                Some(page.as_ptr() as *mut u8)
            })
        }?;
        output.truncate(count);
        Some(output)
    }

    fn program(range: core::ops::Range<usize>) -> Vec<u8> {
        range.map(program_byte).collect()
    }

    #[test]
    fn chain_is_read_at_the_edge_of_a_page() {
        let pages = chain(2);
        let length = 2 * DATA;
        assert_eq!(read(&pages, length, DATA - 1, 1), Some(program(DATA - 1..DATA)));
        assert_eq!(read(&pages, length, DATA - 1, 2), Some(program(DATA - 1..DATA + 1)));
        assert_eq!(read(&pages, length, DATA, 3), Some(program(DATA..DATA + 3)));
        // A read which ends at the edge needs no further page.
        assert_eq!(read(&chain(1), DATA, DATA - 4, 4), Some(program(DATA - 4..DATA)));
    }

    #[test]
    fn chain_is_read_over_several_pages() {
        let pages = chain(4);
        let length = 3 * DATA + 100;
        assert_eq!(read(&pages, length, 0, length), Some(program(0..length)));
        assert_eq!(read(&pages, length, 100, 2 * DATA), Some(program(100..2 * DATA + 100)));
        // The end of the program limits the read.
        assert_eq!(read(&pages, length, length - 10, 64), Some(program(length - 10..length)));
    }

    #[test]
    fn chain_which_ends_too_early_is_refused() {
        let pages = chain(2);
        let length = 3 * DATA;
        assert_eq!(read(&pages, length, 0, length), None);
        assert_eq!(read(&pages, length, 2 * DATA - 1, 2), None);
        assert_eq!(read(&pages, length, 2 * DATA, 1), None);
        assert_eq!(read(&pages, length, 5 * DATA, 1), None);
    }

    #[test]
    fn chain_of_length_zero_has_no_bytes() {
        assert_eq!(read(&chain(1), 0, 0, 16), Some(Vec::new()));
        assert_eq!(read(&chain(1), 1, 1, 16), Some(Vec::new()));
        assert_eq!(read(&chain(1), 1, 0, 0), Some(Vec::new()));
    }

    #[test]
    fn configuration_and_deadline_boundaries() {
        reset();
        let mut parsed = Manager::new();
        assert_eq!(parse("modules:\n  - test-module\n", &mut parsed), Ok(()));
        assert_eq!(parsed.slots[0].name, name("test-module").unwrap());
        let mut multiple = Manager::new();
        assert_eq!(
            parse_complete("modules:\n  - a-module\n  - b-module\n", &mut multiple),
            Ok(())
        );
        assert_eq!(multiple.slots[1].name, name("b-module").unwrap());
        assert!(parse("modules:\n  - BAD\n", &mut parsed).is_err());
        configure(false);
        let pid = start_ready();
        let deadline = manager(|manager| manager.slots[0].deadline);
        set_ticks(deadline - 1);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].state), RUNNING);
        set_ticks(deadline);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].state), OFF);
        assert_eq!(process_count(), 0);
        let _ = pid;
    }

    #[test]
    fn never_ready_ends_and_crash_uses_fallback() {
        configure(true);
        assert_eq!(control(1, ""), 0);
        set_ticks(500);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].version), FALLBACK);
        let fallback = manager(|manager| manager.slots[0].pid);
        assert_ne!(fallback, 0);
        assert_eq!(status(fallback, 2), 0);
        assert_eq!(status(fallback, 1), 0);
        crash_process(fallback);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].failures), 2);
        assert_eq!(process_count(), 1);
    }

    #[test]
    fn three_failures_turn_module_off_without_leaks() {
        configure(true);
        let mut pid = start_ready();
        for expected in 1..=3 {
            crash_process(pid);
            poll();
            let current = manager(|manager| manager.slots[0].pid);
            assert_eq!(manager(|manager| manager.slots[0].failures), expected);
            if expected < 3 {
                assert_ne!(current, 0);
                assert_eq!(status(current, 2), 0);
                assert_eq!(status(current, 1), 0);
                pid = current;
            }
        }
        assert_eq!(manager(|manager| manager.slots[0].state), OFF);
        assert!(!manager(|manager| manager.slots[0].enabled));
        assert_eq!(process_count(), 0);
        assert_eq!(block_count(), 2, "fallback page and process table only");
    }

    #[test]
    fn replacement_success_and_failure_keep_old_service() {
        configure(false);
        let old = start_ready();
        assert_eq!(control(3, "/bin/good"), 0);
        let candidate = manager(|manager| manager.slots[0].candidate);
        assert_ne!(candidate, 0);
        assert_eq!(status(candidate, 2), 0);
        assert_eq!(status(candidate, 1), 0);
        assert_eq!(manager(|manager| manager.slots[0].pid), candidate);
        assert!(!runtime::is_running::<Machine>(old));

        configure(false);
        let old = start_ready();
        assert_eq!(control(3, "/bin/good"), 0);
        let candidate = manager(|manager| manager.slots[0].candidate);
        crash_process(candidate);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].pid), old);
        assert!(runtime::is_running::<Machine>(old));
        assert_eq!(manager(|manager| manager.slots[0].candidate), 0);
    }

    #[test]
    fn no_memory_for_fallback_leaves_no_pages() {
        reset();
        set_module_files(true);
        set_available(0);
        initialize::<Machine>();
        assert_eq!(process_count(), 0);
        assert_eq!(block_count(), 0);
        assert!(!manager(|manager| manager.slots[0].has_fallback));
        set_available(usize::MAX);
        set_startable(true);
    }

    #[test]
    fn ended_and_hung_modules_use_fallback() {
        configure(true);
        let current = start_ready();
        crash_process(current);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].version), FALLBACK);
        assert_eq!(manager(|manager| manager.slots[0].failures), 1);
        let fallback = manager(|manager| manager.slots[0].pid);
        assert_eq!(status(fallback, 2), 0);
        assert_eq!(status(fallback, 1), 0);
        let deadline = manager(|manager| manager.slots[0].deadline);
        set_ticks(deadline);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].failures), 2);
        assert_eq!(manager(|manager| manager.slots[0].version), FALLBACK);
        assert_eq!(process_count(), 1);
    }

    #[test]
    fn replacement_failure_after_ready_uses_fallback() {
        configure(true);
        let old = start_ready();
        assert_eq!(control(3, "/bin/good"), 0);
        let candidate = manager(|manager| manager.slots[0].candidate);
        assert_eq!(status(candidate, 2), 0);
        assert_eq!(status(candidate, 1), 0);
        assert_eq!(manager(|manager| manager.slots[0].pid), candidate);
        assert!(!runtime::is_running::<Machine>(old));
        crash_process(candidate);
        poll();
        assert_eq!(manager(|manager| manager.slots[0].version), FALLBACK);
        assert_eq!(manager(|manager| manager.slots[0].failures), 1);
        assert_eq!(process_count(), 1);
    }

    #[test]
    fn partial_fallback_read_and_start_failure_leave_no_pages() {
        reset();
        reset_processes();
        set_module_files(true);
        set_available(1);
        initialize::<Machine>();
        assert_eq!(block_count(), 0, "the partial fallback chain is freed");
        assert!(!manager(|manager| manager.slots[0].has_fallback));
        set_available(usize::MAX);
        configure(false);
        set_available(0);
        assert_ne!(control(1, ""), 0);
        assert_eq!(process_count(), 0);
        assert_eq!(block_count(), 0);
        set_available(usize::MAX);
        set_startable(true);
    }

    #[test]
    fn module_cannot_stop_or_replace_itself() {
        configure(true);
        let pid = start_ready();
        let call = |operation, path: &str| {
            let mut bytes = memory("test-module");
            bytes[512..512 + path.len()].copy_from_slice(path.as_bytes());
            set_running(None, &bytes);
            set_current_id(pid);
            control_call::<Machine>(operation, 0, 512)
        };
        assert_eq!(call(2, ""), Error::Busy as i64);
        assert_eq!(call(3, "/bin/good"), Error::Busy as i64);
        assert_eq!(manager(|manager| manager.slots[0].pid), pid);
        assert_eq!(manager(|manager| manager.slots[0].candidate), 0);
        assert_eq!(process_count(), 1);
        assert_eq!(control(2, ""), 0);
        assert_eq!(process_count(), 0);
    }

    #[test]
    fn configured_name_cannot_be_registered_ordinarily() {
        configure(false);
        let mut bytes = [0; 32];
        bytes[..11].copy_from_slice(b"test-module");
        set_running(None, &bytes);
        set_current_id(99);
        assert_eq!(
            crate::messages::register::<Machine>(0),
            Error::NameTaken as i64
        );
    }

    #[test]
    fn module_does_not_replace_a_foreign_service() {
        reset();
        reset_processes();
        set_module_files(true);
        let mut bytes = [0; 32];
        bytes[..11].copy_from_slice(b"test-module");
        set_running(None, &bytes);
        set_current_id(99);
        assert_eq!(crate::messages::register::<Machine>(0), 0);
        manager(|manager| {
            manager.initialized = true;
            manager.slots[0] = Module {
                name: name("test-module").unwrap(),
                enabled: true,
                ..Module::EMPTY
            };
        });
        set_current_id(0);
        assert_eq!(control(1, ""), 0);
        let pid = manager(|manager| manager.slots[0].pid);
        assert_eq!(status(pid, 2), Error::NameTaken as i64);
        set_current_id(0);
        assert_eq!(control(2, ""), 0);
        assert_eq!(process_count(), 0);
    }

    #[test]
    fn reload_rejects_alternate_path_without_changes() {
        configure(false);
        let pid = start_ready();
        manager(|manager| manager.slots[0].name = name("old-module").unwrap());
        set_current_id(0);
        let before = manager(|manager| (manager.slots, manager.initialized));
        let blocks = block_count();
        // The test filesystem is case-insensitive, so the old code would read this path.
        assert_eq!(
            control(RELOAD, "/MantOS/conf/MODULES.YML"),
            Error::InvalidArgument as i64
        );
        assert_eq!(
            manager(|manager| (manager.slots, manager.initialized)),
            before
        );
        assert!(runtime::is_running::<Machine>(pid));
        assert_eq!(process_count(), 1);
        assert_eq!(block_count(), blocks);
    }

    #[test]
    fn invalid_reload_is_atomic() {
        configure(true);
        let pid = start_ready();
        let before = manager(|manager| (manager.slots, manager.initialized));
        for text in [
            "",
            "# no configuration\n",
            "modules: test-module\n",
            "modules:\n  - test-module\n  - BAD\n",
            "modules:\n  - test-module\n  - test-module\n",
            "modules:\nmodules:\n",
            "modules:\n  - test-module\nother: value\n",
            "modules:\n  - a\n  - b\n  - c\n  - d\n  - e\n  - f\n  - g\n  - h\n  - i\n",
        ] {
            assert_eq!(reload(text), Error::InvalidArgument as i64, "{text}");
            assert_eq!(
                manager(|manager| (manager.slots, manager.initialized)),
                before
            );
            assert_eq!(process_count(), 1);
            assert!(runtime::is_running::<Machine>(pid));
        }
    }

    #[test]
    fn reload_missing_file_is_atomic() {
        configure(true);
        let pid = start_ready();
        let before = manager(|manager| (manager.slots, manager.initialized));
        let blocks = block_count();
        set_module_files(false);
        set_current_id(0);
        assert_eq!(control(RELOAD, CONFIG), Error::InvalidArgument as i64);
        assert_eq!(
            manager(|manager| (manager.slots, manager.initialized)),
            before
        );
        assert!(runtime::is_running::<Machine>(pid));
        assert_eq!(process_count(), 1);
        assert_eq!(block_count(), blocks);
        set_module_files(true);
    }

    #[test]
    fn reload_detailed_read_errors_are_atomic() {
        for error in [FileError::NotFound, FileError::Io] {
            configure(true);
            let pid = start_ready();
            let before = manager(|manager| (manager.slots, manager.initialized));
            let blocks = block_count();
            set_current_id(0);
            let result = reload_call_with::<Machine>(|bytes| {
                let mut files = ReloadFiles { error };
                let result = read_reload(&mut files, CONFIG, bytes);
                assert_eq!(result, Err(error));
                result
            });
            assert_eq!(result, Error::InvalidArgument as i64);
            assert_eq!(
                manager(|manager| (manager.slots, manager.initialized)),
                before
            );
            assert!(runtime::is_running::<Machine>(pid));
            assert_eq!(process_count(), 1);
            assert_eq!(block_count(), blocks);
        }
    }

    #[test]
    fn reload_fallback_failure_is_atomic() {
        configure(false);
        let pid = start_ready();
        manager(|manager| manager.slots[0].name = name("old-module").unwrap());
        let before = manager(|manager| (manager.slots, manager.initialized));
        let blocks = block_count();
        set_current_id(0);
        set_available(1);
        assert_eq!(
            reload("modules:\n  - test-module\n"),
            Error::NoMemory as i64
        );
        assert_eq!(
            manager(|manager| (manager.slots, manager.initialized)),
            before
        );
        assert_eq!(block_count(), blocks);
        assert!(runtime::is_running::<Machine>(pid));
        set_available(usize::MAX);
    }

    #[test]
    fn reload_start_failure_is_atomic() {
        configure(false);
        let pid = start_ready();
        manager(|manager| manager.slots[0].name = name("old-module").unwrap());
        let before = manager(|manager| (manager.slots, manager.initialized));
        let blocks = block_count();
        set_current_id(0);
        set_startable(true);
        assert_eq!(
            reload("modules:\n  - test-module\n  - other-module\n"),
            Error::NoMemory as i64
        );
        assert_eq!(
            manager(|manager| (manager.slots, manager.initialized)),
            before
        );
        assert_eq!(block_count(), blocks);
        assert!(runtime::is_running::<Machine>(pid));
        assert_eq!(process_count(), 1);
    }

    #[test]
    fn reload_preserves_unchanged_module() {
        configure(true);
        let pid = start_ready();
        let before = manager(|manager| (manager.slots, manager.initialized));
        let deadline = manager(|manager| manager.slots[0].deadline);
        set_available(0);
        assert_eq!(control(RELOAD, CONFIG), 0);
        assert_eq!(control_call::<Machine>(RELOAD, 0, 0), 0);
        assert_eq!(
            manager(|manager| (manager.slots, manager.initialized)),
            before
        );
        assert_eq!(manager(|manager| manager.slots[0].pid), pid);
        assert_eq!(manager(|manager| manager.slots[0].deadline), deadline);
        assert!(runtime::is_running::<Machine>(pid));
        set_available(usize::MAX);
    }

    #[test]
    fn reload_reconciles_added_and_removed_modules() {
        configure(false);
        let _old = start_ready();
        set_current_id(0);
        assert_eq!(reload("modules:\n"), 0);
        assert_eq!(process_count(), 0);
        assert!(manager(|manager| manager
            .slots
            .iter()
            .all(|module| module.name[0] == 0)));
        assert_eq!(reload("modules:\n  - test-module\n"), 0);
        let pid = manager(|manager| manager.slots[0].pid);
        assert_ne!(pid, 0);
        assert_eq!(process_count(), 1);
        assert_eq!(
            manager(|manager| manager.slots[0].name),
            name("test-module").unwrap()
        );
    }

    #[test]
    fn module_cannot_reload_itself_out() {
        configure(true);
        let pid = start_ready();
        let before = manager(|manager| manager.slots);
        set_current_id(pid);
        assert_eq!(reload("modules:\n"), Error::Busy as i64);
        assert_eq!(manager(|manager| manager.slots), before);
        assert!(runtime::is_running::<Machine>(pid));
        assert_eq!(process_count(), 1);
        set_current_id(0);
        assert_eq!(reload("modules:\n"), 0);
        assert_eq!(process_count(), 0);
    }

    #[test]
    fn module_cannot_reload_its_candidate_out() {
        configure(false);
        let old = start_ready();
        assert_eq!(control(3, "/bin/good"), 0);
        let candidate = manager(|manager| manager.slots[0].candidate);
        assert_ne!(candidate, 0);
        set_current_id(candidate);
        let before = manager(|manager| manager.slots);
        assert_eq!(reload("modules:\n"), Error::Busy as i64);
        assert_eq!(manager(|manager| manager.slots), before);
        assert!(runtime::is_running::<Machine>(old));
        assert!(runtime::is_running::<Machine>(candidate));
        assert_eq!(process_count(), 2);
        set_current_id(0);
        assert_eq!(reload("modules:\n"), 0);
        assert_eq!(process_count(), 0);
    }

    #[test]
    fn list_writes_only_records_it_returns() {
        configure(false);
        let mut bytes = vec![0xaa; 8192];
        set_running(None, &bytes);
        set_current_id(0);
        assert_eq!(list_call::<Machine>(0, 0, 2), 1);
        bytes = user_memory();
        let record = size_of::<ModuleInfo>();
        assert!(bytes[record..2 * record].iter().all(|byte| *byte == 0xaa));
        assert_eq!(list_call::<Machine>(1, 0, 2), 0);
        assert!(user_memory()[record..2 * record]
            .iter()
            .all(|byte| *byte == 0xaa));
    }
}
