//! Reads the registers of a system call and answers those that need a PC driver.

use mantos_core::runtime::Target;
use mantos_core::graphics;
use mantos_core::syscall::*;

use crate::process::Pc;

#[repr(C)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub left: u8,
    pub right: u8,
    pub middle: u8,
    pub overflow: u8,
    pub wheel: i16,
}

fn gfx_info(pointer: u64) -> u64 {
    let pid = crate::process::current_id();
    if pid == 0 || !crate::drivers::framebuffer::acquire_graphics(pid) {
        return 0;
    }
    if !crate::drivers::framebuffer::prepare() {
        crate::drivers::framebuffer::release_graphics(pid);
        return 0;
    }
    let Some(framebuffer) = crate::drivers::framebuffer::get() else {
        crate::drivers::framebuffer::release_graphics(pid);
        return 0;
    };
    graphics::info::<Pc>(framebuffer.back_buffer(), pointer)
}

fn gfx_draw(pointer: u64, count: u64) -> u64 {
    if !crate::drivers::framebuffer::owns_graphics(crate::process::current_id()) {
        return 0;
    }
    if !crate::drivers::framebuffer::prepare() {
        return 0;
    }
    let Some(framebuffer) = crate::drivers::framebuffer::get() else {
        return 0;
    };
    graphics::draw::<Pc>(framebuffer.back_buffer(), pointer, count)
}

/// Draws an image of palette numbers. The palette holds 256 colors in the
/// format of the framebuffer.
fn gfx_image(pointer: u64, pixels: u64, palette_pointer: u64) -> u64 {
    if !crate::drivers::framebuffer::owns_graphics(crate::process::current_id()) {
        return 0;
    }
    let Some(framebuffer) = crate::drivers::framebuffer::get() else {
        return 0;
    };
    graphics::image::<Pc>(framebuffer.back_buffer(), pointer, pixels, palette_pointer)
}

fn gfx_mode(width: u64, height: u64) -> u64 {
    let check_only = width & GFX_MODE_CHECK != 0;
    let (Ok(width), Ok(height)) = (u32::try_from(width & !GFX_MODE_CHECK), u32::try_from(height))
    else {
        return 0;
    };
    if check_only {
        return u64::from(crate::drivers::framebuffer::supports_mode(width, height));
    }
    let allowed = crate::drivers::framebuffer::owns_graphics(crate::process::current_id());
    u64::from(allowed && crate::drivers::framebuffer::set_mode(width, height))
}

fn gfx_mouse(pointer: u64) -> u64 {
    if !crate::drivers::framebuffer::owns_graphics(crate::process::current_id())
        || !crate::process::memory::valid_user_range(
            pointer,
            core::mem::size_of::<MouseEvent>(),
        )
    {
        return 0;
    }
    let Some(event) = crate::drivers::mouse::read() else {
        return 0;
    };
    let event = MouseEvent {
        dx: event.dx,
        dy: event.dy,
        left: u8::from(event.left),
        right: u8::from(event.right),
        middle: u8::from(event.middle),
        overflow: u8::from(event.overflow),
        wheel: event.wheel,
    };
    if crate::process::memory::copy_to_user(
        pointer,
        unsafe {
            core::slice::from_raw_parts(
                core::ptr::addr_of!(event) as *const u8,
                core::mem::size_of::<MouseEvent>(),
            )
        },
    ) {
        1
    } else {
        0
    }
}

fn kernel_install(address: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let Some(path) = copy_path::<Pc>(address, &mut path) else {
        return u64::MAX;
    };
    // Copying takes a while, and the clock must go on.
    let saved = <Pc as Target>::interrupt_save();
    <Pc as Target>::enable_interrupts();
    let result = crate::kernel_update::install(path);
    let _ = <Pc as Target>::interrupt_save();
    <Pc as Target>::interrupt_restore(saved);
    result as u64
}

fn kernel_reload(address: u64, digest_address: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let Some(path) = copy_path::<Pc>(address, &mut path) else {
        return u64::MAX;
    };
    let mut digest = [0u8; 32];
    if digest_address != 0 && !<Pc as Target>::copy_from_user(digest_address, &mut digest) {
        return u64::MAX;
    }
    // Reading takes a while, and the clock must go on.
    let saved = <Pc as Target>::interrupt_save();
    <Pc as Target>::enable_interrupts();
    let result = crate::kernel_reload::reload(path, (digest_address != 0).then_some(&digest));
    let _ = <Pc as Target>::interrupt_save();
    <Pc as Target>::interrupt_restore(saved);
    result as u64
}

#[no_mangle]
pub extern "C" fn syscall_handler(number: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    match number {
        SYS_MEMORY_MAP => crate::process::anonymous::map(arg1) as u64,
        SYS_MEMORY_UNMAP => crate::process::anonymous::unmap(arg1, arg2) as u64,
        SYS_MEMORY_GUARD => crate::process::anonymous::guard(arg1) as u64,
        SYS_GFX_INFO => gfx_info(arg1),
        SYS_GFX_DRAW => gfx_draw(arg1, arg2),
        SYS_GFX_PRESENT => {
            if !crate::drivers::framebuffer::owns_graphics(crate::process::current_id())
                || !crate::drivers::framebuffer::ensure_initialized()
            {
                0
            } else {
                crate::drivers::framebuffer::get()
                    .map(|framebuffer| u64::from(framebuffer.present()))
                    .unwrap_or(0)
            }
        }
        SYS_GFX_MOUSE => gfx_mouse(arg1),
        SYS_GFX_IMAGE => gfx_image(arg1, arg2, arg3),
        SYS_GFX_MODE => gfx_mode(arg1, arg2),
        SYS_RANDOM => crate::random::call(arg1, arg2, arg3),
        SYS_RESTART => crate::process::restart(),
        SYS_KERNEL_INSTALL => kernel_install(arg1),
        SYS_KERNEL_RELOAD => kernel_reload(arg1, arg2),
        SYS_WIFI_SCAN => crate::wifi::scan(),
        SYS_WIFI_NETWORKS => crate::wifi::networks(arg1, arg2),
        SYS_WIFI_CONNECT => crate::wifi::connect(arg1),
        SYS_WIFI_STATUS => crate::wifi::status(arg1),
        SYS_GFX_CURSOR => {
            let pid = crate::process::current_id();
            if !crate::drivers::framebuffer::owns_graphics(pid)
                || !crate::drivers::framebuffer::ensure_initialized()
            {
                0
            } else {
                u64::from(crate::drivers::framebuffer::move_cursor(
                    arg1 as i32,
                    arg2 as i32,
                    arg3 as u32,
                ))
            }
        }
        _ => dispatch::<Pc>(number, arg1, arg2, arg3),
    }
}
