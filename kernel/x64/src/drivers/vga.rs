use core::sync::atomic::{AtomicUsize, Ordering};

use super::port::outb;
use crate::arch::x86_64::idt::{irq_restore, irq_save};

const WIDTH: usize = 80;
const HEIGHT: usize = 25;
const CELL_COUNT: usize = WIDTH * HEIGHT;
const VGA_MEMORY: *mut u16 = 0xb8000 as *mut u16;
const LIGHT_GREEN_ON_BLACK: u16 = 0x0a << 8;

static CURSOR: AtomicUsize = AtomicUsize::new(0);
/// Where the cells are when the screen is in graphics mode and has no text memory.
static SHADOW: AtomicUsize = AtomicUsize::new(0);
static mut SHADOW_CELLS: [u16; CELL_COUNT] = [0; CELL_COUNT];

fn cells() -> *mut u16 {
    match SHADOW.load(Ordering::Relaxed) {
        0 => VGA_MEMORY,
        address => address as *mut u16,
    }
}

/// Keeps the console in memory from now on; [`cell`] reads it for drawing.
pub fn use_shadow() {
    let shadow = unsafe { core::ptr::addr_of_mut!(SHADOW_CELLS).cast::<u16>() };
    SHADOW.store(shadow as usize, Ordering::Relaxed);
    clear();
}

/// The character at a place, with the top bit set where the cursor is.
pub fn cell(index: usize) -> u16 {
    let byte = unsafe { core::ptr::read_volatile(cells().add(index % CELL_COUNT)) } & 0xff;
    byte | if CURSOR.load(Ordering::Relaxed) == index { 0x8000 } else { 0 }
}

fn set_cursor_unlocked(index: usize) {
    CURSOR.store(index, Ordering::Relaxed);
    let position = index as u16;
    outb(0x3d4, 0x0f);
    outb(0x3d5, (position & 0xff) as u8);
    outb(0x3d4, 0x0e);
    outb(0x3d5, ((position >> 8) & 0xff) as u8);
}

pub fn set_cursor_position(row: usize, column: usize) -> bool {
    set_cursor(row, column)
}

fn write_cell(index: usize, byte: u8) {
    unsafe {
        core::ptr::write_volatile(
            cells().add(index),
            u16::from(byte) | LIGHT_GREEN_ON_BLACK,
        );
    }
}

#[inline(never)]
fn scroll() {
    for row in 1..HEIGHT {
        for column in 0..WIDTH {
            let source = row * WIDTH + column;
            let value = unsafe { core::ptr::read_volatile(cells().add(source)) };
            unsafe {
                core::ptr::write_volatile(cells().add(source - WIDTH), value);
            }
        }
    }

    for column in 0..WIDTH {
        write_cell((HEIGHT - 1) * WIDTH + column, b' ');
    }
    set_cursor_unlocked((HEIGHT - 1) * WIDTH);
}

#[inline(never)]
fn clear_unlocked() {
    for index in 0..CELL_COUNT {
        write_cell(index, b' ');
    }
    set_cursor_unlocked(0);
}

#[inline(never)]
fn write_char_unlocked(byte: u8) {
    match byte {
        b'\n' => {
            let next_row = (CURSOR.load(Ordering::Relaxed) / WIDTH + 1) * WIDTH;
            if next_row >= CELL_COUNT {
                scroll();
            } else {
                set_cursor_unlocked(next_row);
            }
        }
        b'\r' => {
            let row_start = CURSOR.load(Ordering::Relaxed) / WIDTH * WIDTH;
            set_cursor_unlocked(row_start);
        }
        0x08 => {
            let cursor = CURSOR.load(Ordering::Relaxed);
            if cursor > 0 {
                write_cell(cursor - 1, b' ');
                set_cursor_unlocked(cursor - 1);
            }
        }
        _ => {
            let cursor = CURSOR.load(Ordering::Relaxed);
            write_cell(cursor, byte);
            if cursor + 1 >= CELL_COUNT {
                scroll();
            } else {
                set_cursor_unlocked(cursor + 1);
            }
        }
    }
}

pub fn clear() {
    let flags = irq_save();
    clear_unlocked();
    irq_restore(flags);
}

pub fn write_char(byte: u8) {
    let flags = irq_save();
    write_char_unlocked(byte);
    irq_restore(flags);
}

pub fn set_cursor(row: usize, column: usize) -> bool {
    if row >= HEIGHT || column >= WIDTH {
        return false;
    }
    let flags = irq_save();
    set_cursor_unlocked(row * WIDTH + column);
    irq_restore(flags);
    true
}

#[inline(never)]
pub fn write_unicode(character: char) {
    let byte = if character.is_ascii() {
        character as u8
    } else {
        match character {
            'ä' => 0x84,
            'ö' => 0x94,
            'ü' => 0x81,
            'Ä' => 0x8e,
            'Ö' => 0x99,
            'Ü' => 0x9a,
            'ß' => 0xe1,
            '§' => 0x15,
            '°' => 0xf8,
            '´' => b'\'',
            _ => b'?',
        }
    };
    write_char(byte);
}

#[inline(never)]
fn write_str_unlocked(text: &str) {
    for byte in text.bytes() {
        write_char_unlocked(byte);
    }
}

pub fn write_str(text: &str) {
    let flags = irq_save();
    write_str_unlocked(text);
    irq_restore(flags);
}
