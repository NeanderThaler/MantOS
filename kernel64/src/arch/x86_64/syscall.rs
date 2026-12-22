use crate::drivers::keyboard;

use super::{console_syscall, fs_syscall, process_syscall};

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
pub const SYS_WRITE_BYTES: u64 = 22;
pub const SYS_PS: u64 = 23;
pub const SYS_KILL: u64 = 24;
pub const SYS_NET_SOCKET: u64 = 25;
pub const SYS_NET_BIND: u64 = 26;
pub const SYS_NET_LISTEN: u64 = 27;
pub const SYS_NET_ACCEPT: u64 = 28;
pub const SYS_NET_RECV: u64 = 29;
pub const SYS_NET_SEND: u64 = 30;
pub const SYS_NET_CLOSE: u64 = 31;
pub const SYS_RUN_WITH_ARGS: u64 = 32;
pub const SYS_ARGUMENT_COUNT: u64 = 33;
pub const SYS_ARGUMENT: u64 = 34;
pub const SYS_TERMINAL_CREATE: u64 = 35;
pub const SYS_TERMINAL_BIND: u64 = 36;
pub const SYS_TERMINAL_SEND: u64 = 37;
pub const SYS_TERMINAL_READ: u64 = 38;
pub const SYS_TERMINAL_WRITE: u64 = 39;
pub const SYS_TERMINAL_RECV: u64 = 40;
pub const SYS_TERMINAL_CLOSE: u64 = 41;
pub const SYS_GFX_CURSOR: u64 = 42;
pub const SYS_UDP_SOCKET: u64 = 43;
pub const SYS_UDP_BIND: u64 = 44;
pub const SYS_UDP_CONNECT: u64 = 45;
pub const SYS_UDP_SEND: u64 = 46;
pub const SYS_UDP_RECV: u64 = 47;
pub const SYS_UDP_CLOSE: u64 = 48;
pub const SYS_MEMORY_MAP: u64 = 49;
pub const SYS_MEMORY_UNMAP: u64 = 50;
pub const SYS_TERMINAL_RESIZE: u64 = 51;
pub const SYS_CONSOLE_SIZE: u64 = 52;
pub const SYS_WAIT_EVENT: u64 = 53;
pub const SYS_TERMINAL_INTERRUPT: u64 = 54;
pub const SYS_FS_READ_RANGE: u64 = 55;
pub const SYS_GFX_IMAGE: u64 = 56;
pub const SYS_GFX_MODE: u64 = 57;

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
const DRAW_GLYPH: u32 = 2;
const DRAW_CLIP: u32 = 3;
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
        .any(|command| command.kind > DRAW_CLIP)
    {
        return 0;
    }

    let canvas = framebuffer.back_buffer();
    let mut clip = canvas.bounds();
    for command in &commands[..count] {
        let region = || canvas.region(command.x, command.y, command.width, command.height);
        match command.kind {
            DRAW_RECT => canvas.fill(region().intersect(clip), command.color),
            DRAW_PIXEL => canvas.set_pixel_clipped(clip, command.x, command.y, command.color),
            DRAW_GLYPH => {
                canvas.draw_glyph(clip, command.x, command.y, command.width as u32, command.color)
            }
            _ => clip = region(),
        }
    }
    1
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
        SYS_EXIT => crate::process::exit_active(arg1 as i32),
        SYS_WRITE_CHAR => console_syscall::write_char(arg1 as u8),
        SYS_WRITE_BYTES => console_syscall::write_bytes(arg1, arg2),
        SYS_READ_CHAR => console_syscall::read_char(),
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
        SYS_WRITE_UNICODE => console_syscall::write_unicode(arg1),
        SYS_CLEAR_SCREEN => console_syscall::clear(),
        SYS_SET_CURSOR => console_syscall::set_cursor(arg1, arg2),
        SYS_WRITE_VGA => console_syscall::write_screen(arg1, arg2),
        SYS_FS_READ_RANGE => fs_syscall::read_range(arg1, arg2, arg3),
        SYS_FS_EXISTS => fs_syscall::exists(arg1),
        SYS_FS_WRITE => fs_syscall::write(arg1, arg2, arg3),
        SYS_RUN => process_syscall::run(arg1),
        SYS_WAIT => process_syscall::wait(arg1),
        SYS_PS => process_syscall::ps(arg1, arg2),
        SYS_KILL => process_syscall::kill(arg1),
        SYS_NET_SOCKET => super::net_syscall::socket(),
        SYS_NET_BIND => super::net_syscall::bind(arg1, arg2),
        SYS_NET_LISTEN => super::net_syscall::listen(arg1),
        SYS_NET_ACCEPT => super::net_syscall::accept(arg1),
        SYS_NET_RECV => super::net_syscall::receive(arg1, arg2, arg3),
        SYS_NET_SEND => super::net_syscall::send(arg1, arg2, arg3),
        SYS_NET_CLOSE => super::net_syscall::close(arg1),
        SYS_UDP_SOCKET => super::net_syscall::udp_socket(),
        SYS_UDP_BIND => super::net_syscall::udp_bind(arg1, arg2),
        SYS_UDP_CONNECT => super::net_syscall::udp_connect(arg1, arg2, arg3),
        SYS_UDP_SEND => super::net_syscall::udp_send(arg1, arg2, arg3),
        SYS_UDP_RECV => super::net_syscall::udp_receive(arg1, arg2, arg3),
        SYS_UDP_CLOSE => super::net_syscall::udp_close(arg1),
        SYS_MEMORY_MAP => crate::process::anonymous::map(arg1) as u64,
        SYS_MEMORY_UNMAP => crate::process::anonymous::unmap(arg1, arg2) as u64,
        SYS_RUN_WITH_ARGS => process_syscall::run_with_args(arg1, arg2, arg3),
        SYS_ARGUMENT_COUNT => process_syscall::argument_count(),
        SYS_ARGUMENT => process_syscall::argument(arg1, arg2, arg3),
        SYS_TERMINAL_CREATE => super::terminal_syscall::create(),
        SYS_TERMINAL_BIND => super::terminal_syscall::bind(arg1),
        SYS_TERMINAL_SEND => super::terminal_syscall::send(arg1, arg2),
        SYS_TERMINAL_READ => super::terminal_syscall::read(arg1, arg2, arg3),
        SYS_TERMINAL_WRITE => super::terminal_syscall::write(arg1, arg2, arg3),
        SYS_TERMINAL_RECV => super::terminal_syscall::recv(arg1, arg2, arg3),
        SYS_TERMINAL_CLOSE => super::terminal_syscall::close(arg1),
        SYS_TERMINAL_RESIZE => super::terminal_syscall::resize(arg1, arg2, arg3),
        SYS_TERMINAL_INTERRUPT => super::terminal_syscall::interrupt(arg1),
        SYS_WAIT_EVENT => {
            let ticks = u32::try_from(arg1).unwrap_or(u32::MAX);
            u64::from(crate::sched::wait_event(ticks))
        }
        SYS_CONSOLE_SIZE => console_syscall::size(),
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
        SYS_GFX_IMAGE => gfx_image(arg1, arg2, arg3),
        SYS_GFX_MODE => gfx_mode(arg1, arg2),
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
        _ => u64::MAX,
    }
}
