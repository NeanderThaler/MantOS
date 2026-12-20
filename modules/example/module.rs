#![cfg_attr(not(test), no_std)]

use core::mem::{offset_of, size_of};

pub const MODULE_ABI_VERSION: u32 = 1;
pub const MODULE_FORMAT_VERSION: u16 = 1;
pub const MODULE_ARCH_X86_64: u32 = 0x3864;
pub const MODULE_MAGIC: u32 = 0x4d414e53;

#[repr(C)]
pub struct ModuleContext {
    pub abi_version: u32,
    pub flags: u32,
    pub exports: u64,
    pub user_data: u64,
}

pub type SerialWrite = unsafe extern "C" fn(u8);

#[repr(C)]
pub struct ModuleExports {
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

#[repr(C)]
pub struct ModuleInfo {
    pub magic: u32,
    pub format_version: u16,
    pub abi_version: u16,
    pub architecture: u32,
    pub flags: u32,
    pub init_offset: u32,
    pub exit_offset: u32,
    pub code_size: u32,
    pub data_size: u32,
    pub relocation_count: u32,
}

const _: () = {
    assert!(size_of::<ModuleContext>() == 24);
    assert!(offset_of!(ModuleContext, exports) == 8);
    assert!(offset_of!(ModuleContext, user_data) == 16);
    assert!(size_of::<ModuleExports>() == 64);
    assert!(offset_of!(ModuleExports, outb) == 8);
    assert!(offset_of!(ModuleExports, serial_write) == 40);
    assert!(offset_of!(ModuleExports, register_driver) == 56);
    assert!(size_of::<ModuleInfo>() == 36);
    assert!(offset_of!(ModuleInfo, architecture) == 8);
    assert!(offset_of!(ModuleInfo, relocation_count) == 32);
};

#[no_mangle]
pub extern "C" fn mantos_module_init(context: *mut ModuleContext) -> i32 {
    if context.is_null() {
        return -1;
    }

    let context = unsafe { &*context };
    if context.abi_version != MODULE_ABI_VERSION {
        return -2;
    }
    if context.exports == 0 {
        return -3;
    }

    let exports = unsafe { &*(context.exports as *const ModuleExports) };
    if exports.abi_version != MODULE_ABI_VERSION {
        return -4;
    }
    if exports.size < size_of::<ModuleExports>() as u32 {
        return -5;
    }

    if exports.serial_write != 0 {
        let serial_write: SerialWrite = unsafe { core::mem::transmute(exports.serial_write) };
        unsafe {
            serial_write(b'M');
            serial_write(b'S');
            serial_write(b'\n');
        }
    }

    0
}

#[no_mangle]
pub extern "C" fn mantos_module_exit(_context: *mut ModuleContext) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exports() -> ModuleExports {
        ModuleExports {
            abi_version: MODULE_ABI_VERSION,
            size: core::mem::size_of::<ModuleExports>() as u32,
            outb: 0,
            inb: 0,
            alloc: 0,
            free: 0,
            serial_write: 0,
            map_memory: 0,
            register_driver: 0,
        }
    }

    #[test]
    fn init_rejects_null_context() {
        assert_eq!(mantos_module_init(core::ptr::null_mut()), -1);
    }

    #[test]
    fn init_rejects_wrong_context_abi() {
        let exports = make_exports();
        let mut context = ModuleContext {
            abi_version: MODULE_ABI_VERSION + 1,
            flags: 0,
            exports: &exports as *const ModuleExports as u64,
            user_data: 0,
        };

        assert_eq!(mantos_module_init(&mut context), -2);
    }

    #[test]
    fn init_accepts_valid_context() {
        let exports = make_exports();
        let mut context = ModuleContext {
            abi_version: MODULE_ABI_VERSION,
            flags: 0,
            exports: &exports as *const ModuleExports as u64,
            user_data: 0,
        };

        assert_eq!(mantos_module_init(&mut context), 0);
    }
}
