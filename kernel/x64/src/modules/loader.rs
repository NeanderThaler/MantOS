use super::format;
use crate::fs;

const MODULE_BASE: usize = 0x600000;
const MODULE_SLOTS: usize = 4;
const MODULE_STRIDE: usize = 0x10000;
const MODULE_FILE_CAPACITY: usize = 64 * 1024;

static mut MODULE_FILE_BUFFER: [u8; MODULE_FILE_CAPACITY] = [0; MODULE_FILE_CAPACITY];
static mut ACTIVE_MODULE_BASE: usize = 0;

#[repr(C)]
pub struct MantosModuleContext {
    pub abi_version: u32,
    pub flags: u32,
    pub exports: u64,
    pub user_data: u64,
}

#[repr(C)]
pub struct MantosModuleExports {
    pub abi_version: u32,
    pub size: u32,
    pub outb: u64,
    pub inb: u64,
    pub alloc: u64,
    pub free: u64,
    pub serial_write: u64,
    pub map_memory: u64,
    pub register_driver: u64,
}

#[derive(Clone, Copy)]
pub struct ModuleEntry {
    pub init: usize,
    pub exit: usize,
    pub base: usize,
    pub size: usize,
}

impl ModuleEntry {
    pub const EMPTY: Self = Self {
        init: 0,
        exit: 0,
        base: 0,
        size: 0,
    };
}

static mut EXPORTS: MantosModuleExports = MantosModuleExports {
    abi_version: 0,
    size: 0,
    outb: 0,
    inb: 0,
    alloc: 0,
    free: 0,
    serial_write: 0,
    map_memory: 0,
    register_driver: 0,
};

extern "C" fn kernel_outb(port: u16, value: u8) {
    crate::drivers::port::outb(port, value);
}

extern "C" fn kernel_inb(port: u16) -> u8 {
    crate::drivers::port::inb(port)
}

extern "C" fn kernel_alloc(_size: u64) -> u64 {
    0
}

extern "C" fn kernel_free(_address: u64) {}

extern "C" fn kernel_serial_write(value: u8) {
    crate::drivers::serial::write(value);
}

extern "C" fn kernel_map_memory(_address: u64, _size: u64, _flags: u32) -> u64 {
    0
}

extern "C" fn kernel_register_driver(name: *const u8, operations: *const u8) -> i32 {
    let owner = unsafe { ACTIVE_MODULE_BASE };
    crate::drivers::registry::register_raw(
        name,
        operations as *const crate::drivers::registry::DriverOperations,
        owner,
    )
}

fn ensure_exports() {
    unsafe {
        let exports = &mut *core::ptr::addr_of_mut!(EXPORTS);
        exports.abi_version = format::MODULE_ABI_VERSION as u32;
        exports.size = core::mem::size_of::<MantosModuleExports>() as u32;
        exports.outb = kernel_outb as usize as u64;
        exports.inb = kernel_inb as usize as u64;
        exports.alloc = kernel_alloc as usize as u64;
        exports.free = kernel_free as usize as u64;
        exports.serial_write = kernel_serial_write as usize as u64;
        exports.map_memory = kernel_map_memory as usize as u64;
        exports.register_driver = kernel_register_driver as usize as u64;
    }
}

fn make_context() -> MantosModuleContext {
    ensure_exports();
    MantosModuleContext {
        abi_version: format::MODULE_ABI_VERSION as u32,
        flags: 0,
        exports: core::ptr::addr_of_mut!(EXPORTS) as u64,
        user_data: 0,
    }
}

pub fn load(path: &str, slot: usize) -> Result<ModuleEntry, i32> {
    if slot >= MODULE_SLOTS {
        return Err(-1);
    }

    let mut file_system = fs::file_system().ok_or(-2)?;
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(MODULE_FILE_BUFFER) };
    let length = file_system.read_file(path, buffer).ok_or(-3)?;
    let image = &buffer[..length];

    let layout = format::validate_image(image)?;
    if layout.image_size > MODULE_STRIDE {
        return Err(-10);
    }

    let base = MODULE_BASE + slot * MODULE_STRIDE;
    unsafe {
        core::ptr::copy_nonoverlapping(
            image.as_ptr(),
            base as *mut u8,
            layout.image_size,
        );
    }

    Ok(ModuleEntry {
        init: base + layout.init_offset,
        exit: base + layout.exit_offset,
        base,
        size: layout.image_size,
    })
}

pub fn cleanup(entry: &ModuleEntry) {
    if entry.base == 0 || entry.size == 0 {
        return;
    }
    unsafe {
        core::ptr::write_bytes(entry.base as *mut u8, 0, entry.size);
    }
}

pub fn init(entry: &ModuleEntry) -> i32 {
    let mut context = make_context();
    let function: extern "C" fn(*mut MantosModuleContext) -> i32 =
        unsafe { core::mem::transmute(entry.init) };
    let previous = unsafe { ACTIVE_MODULE_BASE };
    unsafe { ACTIVE_MODULE_BASE = entry.base };
    let result = function(&mut context);
    unsafe { ACTIVE_MODULE_BASE = previous };
    result
}

pub fn exit(entry: &ModuleEntry) {
    let mut context = make_context();
    let function: extern "C" fn(*mut MantosModuleContext) =
        unsafe { core::mem::transmute(entry.exit) };
    let previous = unsafe { ACTIVE_MODULE_BASE };
    unsafe { ACTIVE_MODULE_BASE = entry.base };
    function(&mut context);
    unsafe { ACTIVE_MODULE_BASE = previous };
}
