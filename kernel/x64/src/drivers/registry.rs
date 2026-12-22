use crate::arch::x86_64::idt::{irq_restore, irq_save};

const MAX_DRIVERS: usize = 8;
const NAME_CAPACITY: usize = 32;

#[repr(C)]
pub struct DriverOperations {
    pub abi_version: u32,
    pub size: u32,
    pub open: u64,
    pub close: u64,
    pub read: u64,
    pub write: u64,
    pub ioctl: u64,
}

#[derive(Clone, Copy)]
struct DriverEntry {
    used: bool,
    unloading: bool,
    refs: u32,
    active: u32,
    name: [u8; NAME_CAPACITY],
    name_len: usize,
    version: u32,
    operations: *const DriverOperations,
    owner: usize,
}

impl DriverEntry {
    const EMPTY: Self = Self {
        used: false,
        unloading: false,
        refs: 0,
        active: 0,
        name: [0; NAME_CAPACITY],
        name_len: 0,
        version: 0,
        operations: core::ptr::null(),
        owner: 0,
    };
}

static mut DRIVERS: [DriverEntry; MAX_DRIVERS] = [DriverEntry::EMPTY; MAX_DRIVERS];

struct InterruptGuard(u64);

impl InterruptGuard {
    fn new() -> Self {
        Self(irq_save())
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        irq_restore(self.0);
    }
}

fn name_matches(entry: &DriverEntry, name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == entry.name_len
        && bytes
            .iter()
            .zip(entry.name[..entry.name_len].iter())
            .all(|(left, right)| left == right)
}

fn operations_valid(operations: *const DriverOperations) -> bool {
    if operations.is_null() {
        return false;
    }
    unsafe {
        let operations = &*operations;
        operations.abi_version == 1
            && operations.size as usize >= core::mem::size_of::<DriverOperations>()
    }
}

fn register_with_owner(
    name: &str,
    version: u32,
    operations: *const DriverOperations,
    owner: usize,
) -> i32 {
    if name.is_empty() || name.len() > NAME_CAPACITY || !operations_valid(operations) {
        return -1;
    }

    let _guard = InterruptGuard::new();
    unsafe {
        let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
        for index in 0..MAX_DRIVERS {
            if drivers[index].used && name_matches(&drivers[index], name) {
                return -2;
            }
        }

        let mut free = MAX_DRIVERS;
        for index in 0..MAX_DRIVERS {
            if !drivers[index].used {
                free = index;
                break;
            }
        }
        if free == MAX_DRIVERS {
            return -3;
        }

        let entry = &mut drivers[free];
        *entry = DriverEntry::EMPTY;
        entry.used = true;
        entry.name_len = name.len();
        entry.name[..name.len()].copy_from_slice(name.as_bytes());
        entry.version = version;
        entry.operations = operations;
        entry.owner = owner;
        0
    }
}

pub fn register(name: &str, version: u32, operations: *const DriverOperations) -> i32 {
    register_with_owner(name, version, operations, 0)
}

pub fn register_raw(
    name: *const u8,
    operations: *const DriverOperations,
    owner: usize,
) -> i32 {
    if name.is_null() || owner == 0 {
        return -1;
    }

    let mut bytes = [0u8; NAME_CAPACITY];
    let mut length = 0usize;
    unsafe {
        while length < NAME_CAPACITY && *name.add(length) != 0 {
            bytes[length] = *name.add(length);
            length += 1;
        }
        if length == 0 || length == NAME_CAPACITY {
            return -1;
        }
    }
    let name = match core::str::from_utf8(&bytes[..length]) {
        Ok(name) => name,
        Err(_) => return -1,
    };
    register_with_owner(name, 1, operations, owner)
}

pub fn acquire(name: &str) -> bool {
    let _guard = InterruptGuard::new();
    unsafe {
        let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
        for index in 0..MAX_DRIVERS {
            if drivers[index].used
                && !drivers[index].unloading
                && name_matches(&drivers[index], name)
            {
                drivers[index].refs += 1;
                return true;
            }
        }
    }
    false
}

pub fn release(name: &str) {
    let _guard = InterruptGuard::new();
    unsafe {
        let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
        for index in 0..MAX_DRIVERS {
            if drivers[index].used && name_matches(&drivers[index], name) {
                if drivers[index].refs > 0 {
                    drivers[index].refs -= 1;
                }
                return;
            }
        }
    }
}

pub fn enter_interrupt(name: &str) -> bool {
    let _guard = InterruptGuard::new();
    unsafe {
        let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
        for index in 0..MAX_DRIVERS {
            if drivers[index].used
                && !drivers[index].unloading
                && name_matches(&drivers[index], name)
            {
                drivers[index].active += 1;
                return true;
            }
        }
    }
    false
}

pub fn leave_interrupt(name: &str) {
    let _guard = InterruptGuard::new();
    unsafe {
        let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
        for index in 0..MAX_DRIVERS {
            if drivers[index].used && name_matches(&drivers[index], name) {
                if drivers[index].active > 0 {
                    drivers[index].active -= 1;
                }
                return;
            }
        }
    }
}

pub fn write(name: &str, value: u8) -> i32 {
    if !acquire(name) {
        return -1;
    }

    let operations = unsafe {
        let _guard = InterruptGuard::new();
        let drivers = &*core::ptr::addr_of!(DRIVERS);
        let mut result = core::ptr::null();
        for index in 0..MAX_DRIVERS {
            if drivers[index].used && name_matches(&drivers[index], name) {
                result = drivers[index].operations;
                break;
            }
        }
        result
    };

    let result = if operations.is_null() {
        -2
    } else {
        let operations = unsafe { &*operations };
        if operations.write == 0 {
            -3
        } else {
            let function: extern "C" fn(u8) -> i32 =
                unsafe { core::mem::transmute(operations.write) };
            function(value)
        }
    };
    release(name);
    result
}

fn close_operation(operations: *const DriverOperations) -> u64 {
    if operations.is_null() {
        return 0;
    }
    unsafe { (*operations).close }
}

fn call_close(close: u64) {
    if close != 0 {
        let function: extern "C" fn() = unsafe { core::mem::transmute(close) };
        function();
    }
}

pub fn unregister(name: &str) -> i32 {
    let (index, close) = {
        let _guard = InterruptGuard::new();
        unsafe {
            let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
            let mut found = MAX_DRIVERS;
            for candidate in 0..MAX_DRIVERS {
                if drivers[candidate].used
                    && !drivers[candidate].unloading
                    && name_matches(&drivers[candidate], name)
                {
                    found = candidate;
                    break;
                }
            }
            if found == MAX_DRIVERS {
                return -2;
            }
            if drivers[found].refs != 0 || drivers[found].active != 0 {
                return -1;
            }
            drivers[found].unloading = true;
            (found, close_operation(drivers[found].operations))
        }
    };

    call_close(close);
    let _guard = InterruptGuard::new();
    unsafe {
        (*core::ptr::addr_of_mut!(DRIVERS))[index] = DriverEntry::EMPTY;
    }
    0
}

pub fn unregister_owner(owner: usize) -> i32 {
    let mut close_functions = [0u64; MAX_DRIVERS];
    let mut count = 0usize;
    {
        let _guard = InterruptGuard::new();
        unsafe {
            let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
            for index in 0..MAX_DRIVERS {
                if drivers[index].used && drivers[index].owner == owner {
                    if drivers[index].refs != 0
                        || drivers[index].active != 0
                        || drivers[index].unloading
                    {
                        return -1;
                    }
                }
            }
            for index in 0..MAX_DRIVERS {
                if drivers[index].used && drivers[index].owner == owner {
                    drivers[index].unloading = true;
                    close_functions[count] = close_operation(drivers[index].operations);
                    count += 1;
                }
            }
        }
    }

    for index in 0..count {
        call_close(close_functions[index]);
    }
    let _guard = InterruptGuard::new();
    unsafe {
        let drivers = &mut *core::ptr::addr_of_mut!(DRIVERS);
        for index in 0..MAX_DRIVERS {
            if drivers[index].used
                && drivers[index].owner == owner
                && drivers[index].unloading
            {
                drivers[index] = DriverEntry::EMPTY;
            }
        }
    }
    0
}
