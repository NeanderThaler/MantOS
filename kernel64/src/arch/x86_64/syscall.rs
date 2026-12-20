use crate::drivers::{keyboard, serial, vga};

use super::{fs_syscall, process_syscall};

pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE_CHAR: u64 = 1;
pub const SYS_READ_CHAR: u64 = 2;
pub const SYS_FS_LIST: u64 = 3;
pub const SYS_FS_READ: u64 = 4;
pub const SYS_FS_IS_DIR: u64 = 5;
pub const SYS_TRANSLATE: u64 = 6;
pub const SYS_LAYOUT_RELOAD: u64 = 7;
pub const SYS_WRITE_UNICODE: u64 = 8;
pub const SYS_CLEAR_SCREEN: u64 = 9;
pub const SYS_SET_CURSOR: u64 = 10;
pub const SYS_WRITE_VGA: u64 = 11;
pub const SYS_FS_EXISTS: u64 = 12;
pub const SYS_FS_WRITE: u64 = 13;
pub const SYS_RUN: u64 = 14;
pub const SYS_WAIT: u64 = 15;
pub const SYS_YIELD: u64 = 16;
pub const SYS_GETPID: u64 = 17;
pub const SYS_GFX_INFO: u64 = 18;
pub const SYS_GFX_DRAW: u64 = 19;
pub const SYS_GFX_PRESENT: u64 = 20;
pub const SYS_GFX_MOUSE: u64 = 21;

#[repr(C)]
pub struct GraphicsInfo {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub red_mask: u32,
    pub red_shift: u32,
    pub green_mask: u32,
    pub green_shift: u32,
    pub blue_mask: u32,
    pub blue_shift: u32,
}

const DRAW_RECT: u32 = 0;
const DRAW_PIXEL: u32 = 1;
const DRAW_COMMAND_SIZE: usize = 24;
const DRAW_MAX_COMMANDS: usize = 256;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrawCommand {
    pub kind: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub color: u32,
}

impl DrawCommand {
    const EMPTY: Self = Self {
        kind: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        color: 0,
    };
}

#[repr(C)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub left: u8,
    pub right: u8,
    pub middle: u8,
    pub overflow: u8,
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
    let info = GraphicsInfo {
        width: framebuffer.width(),
        height: framebuffer.height(),
        pitch: framebuffer.pitch(),
        red_mask: framebuffer.red_mask(),
        red_shift: framebuffer.red_shift(),
        green_mask: framebuffer.green_mask(),
        green_shift: framebuffer.green_shift(),
        blue_mask: framebuffer.blue_mask(),
        blue_shift: framebuffer.blue_shift(),
    };
    if crate::process::memory::copy_to_user(
        pointer,
        unsafe {
            core::slice::from_raw_parts(
                core::ptr::addr_of!(info) as *const u8,
                core::mem::size_of::<GraphicsInfo>(),
            )
        },
    ) {
        1
    } else {
        0
    }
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
    if count > DRAW_MAX_COMMANDS as u64 {
        return 0;
    }
    let count = count as usize;
    let mut commands = [DrawCommand::EMPTY; DRAW_MAX_COMMANDS];
    let bytes = count * DRAW_COMMAND_SIZE;
    let command_bytes = unsafe {
        core::slice::from_raw_parts_mut(
            commands.as_mut_ptr() as *mut u8,
            DRAW_MAX_COMMANDS * DRAW_COMMAND_SIZE,
        )
    };
    if !crate::process::memory::copy_from_user(pointer, &mut command_bytes[..bytes]) {
        return 0;
    }
    if commands[..count]
        .iter()
        .any(|command| command.kind != DRAW_RECT && command.kind != DRAW_PIXEL)
    {
        return 0;
    }

    let canvas = framebuffer.back_buffer();
    for command in &commands[..count] {
        if command.kind == DRAW_RECT {
            canvas.fill_rect(command.x, command.y, command.width, command.height, command.color);
        } else {
            canvas.set_pixel(command.x as u32, command.y as u32, command.color);
        }
    }
    1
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
        SYS_EXIT => crate::process::exit_active(arg1 as i32),
        SYS_WRITE_CHAR => {
            let byte = arg1 as u8;
            vga::write_char(byte);
            serial::write(byte);
            byte as u64
        }
        SYS_READ_CHAR => keyboard::read().map(|value| value as u64).unwrap_or(0),
        SYS_FS_LIST => fs_syscall::list(arg1, arg2),
        SYS_FS_READ => fs_syscall::read(arg1, arg2),
        SYS_FS_IS_DIR => fs_syscall::is_directory(arg1),
        SYS_TRANSLATE => keyboard::translate(arg1 as u8, arg2 != 0)
            .map(|character| character as u32 as u64)
            .unwrap_or(0),
        SYS_LAYOUT_RELOAD => {
            if crate::keyboard_config::reload() {
                keyboard::layout() as u64
            } else {
                u64::MAX
            }
        }
        SYS_WRITE_UNICODE => {
            if arg1 > 0x10ffff {
                u64::MAX
            } else if let Some(character) = core::char::from_u32(arg1 as u32) {
                vga::write_unicode(character);
                serial::write_unicode(character);
                character as u32 as u64
            } else {
                u64::MAX
            }
        }
        SYS_CLEAR_SCREEN => {
            vga::clear();
            0
        }
        SYS_SET_CURSOR => {
            if vga::set_cursor_position(arg1 as usize, arg2 as usize) {
                0
            } else {
                u64::MAX
            }
        }
        SYS_WRITE_VGA => {
            if arg2 == 0 {
                0
            } else if arg2 > 4096 || !fs_syscall::valid_user_range(arg1, arg2 as usize) {
                u64::MAX
            } else {
                let bytes = unsafe {
                    core::slice::from_raw_parts(arg1 as *const u8, arg2 as usize)
                };
                match core::str::from_utf8(bytes) {
                    Ok(text) => {
                        for character in text.chars() {
                            vga::write_unicode(character);
                        }
                        arg2
                    }
                    Err(_) => u64::MAX,
                }
            }
        }
        SYS_FS_EXISTS => fs_syscall::exists(arg1),
        SYS_FS_WRITE => fs_syscall::write(arg1, arg2, arg3),
        SYS_RUN => process_syscall::run(arg1),
        SYS_WAIT => process_syscall::wait(arg1),
        SYS_YIELD => {
            crate::sched::yield_now();
            0
        }
        SYS_GETPID => crate::sched::current_id() as u64,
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
        _ => u64::MAX,
    }
}
