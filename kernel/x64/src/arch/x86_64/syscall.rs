//! Reads the registers of a system call and answers those that need a PC driver.

use mantos_core::graphics;
use mantos_core::syscall::*;

use crate::process::Pc;

const IMAGE_MAX_SIZE: i32 = 4096;

/// Where to draw an image. `stride` is the distance between its rows.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Image {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub stride: u32,
}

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
    let pid = crate::sched::current_id();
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
    if !crate::drivers::framebuffer::owns_graphics(crate::sched::current_id()) {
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
    if !crate::drivers::framebuffer::owns_graphics(crate::sched::current_id()) {
        return 0;
    }
    let Some(framebuffer) = crate::drivers::framebuffer::get() else {
        return 0;
    };
    let mut image = Image { x: 0, y: 0, width: 0, height: 0, stride: 0 };
    let mut palette = [0u32; 256];
    let (image_bytes, palette_bytes) = unsafe {
        (
            core::slice::from_raw_parts_mut(
                core::ptr::addr_of_mut!(image) as *mut u8,
                core::mem::size_of::<Image>(),
            ),
            core::slice::from_raw_parts_mut(
                palette.as_mut_ptr() as *mut u8,
                core::mem::size_of_val(&palette),
            ),
        )
    };
    if !crate::process::memory::copy_from_user(pointer, image_bytes)
        || !crate::process::memory::copy_from_user(palette_pointer, palette_bytes)
    {
        return 0;
    }
    let Image { x, y, width, height, stride } = image;
    let sizes = 1..=IMAGE_MAX_SIZE;
    if !sizes.contains(&width)
        || !sizes.contains(&height)
        || !(width as u32..=IMAGE_MAX_SIZE as u32).contains(&stride)
    {
        return 0;
    }
    let length = (height as usize - 1) * stride as usize + width as usize;
    if !crate::process::memory::valid_user_range(pixels, length) {
        return 0;
    }
    let pixels = unsafe { core::slice::from_raw_parts(pixels as *const u8, length) };
    framebuffer
        .back_buffer()
        .draw_image((x, y, width, height), pixels, stride as usize, &palette);
    1
}

fn gfx_mode(width: u64, height: u64) -> u64 {
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return 0;
    };
    let allowed = crate::drivers::framebuffer::owns_graphics(crate::sched::current_id());
    u64::from(allowed && crate::drivers::framebuffer::set_mode(width, height))
}

fn gfx_mouse(pointer: u64) -> u64 {
    if !crate::drivers::framebuffer::owns_graphics(crate::sched::current_id())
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

#[no_mangle]
pub extern "C" fn syscall_handler(number: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    match number {
        SYS_MEMORY_MAP => crate::process::anonymous::map(arg1) as u64,
        SYS_MEMORY_UNMAP => crate::process::anonymous::unmap(arg1, arg2) as u64,
        SYS_GFX_INFO => gfx_info(arg1),
        SYS_GFX_DRAW => gfx_draw(arg1, arg2),
        SYS_GFX_PRESENT => {
            if !crate::drivers::framebuffer::owns_graphics(crate::sched::current_id())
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
        SYS_RANDOM => crate::random::call(arg1, arg2),
        SYS_RESTART => crate::process::restart(),
        SYS_GFX_CURSOR => {
            let pid = crate::sched::current_id();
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
