use core::sync::atomic::{AtomicUsize, Ordering};

const WIDTH: usize = 80;
const HEIGHT: usize = 25;
const CELL_COUNT: usize = WIDTH * HEIGHT;
const VGA_MEMORY: *mut u16 = 0xb8000 as *mut u16;
const LIGHT_GREEN_ON_BLACK: u16 = 0x0a << 8;

static CURSOR: AtomicUsize = AtomicUsize::new(0);

fn write_cell(index: usize, byte: u8) {
    unsafe {
        core::ptr::write_volatile(
            VGA_MEMORY.add(index),
            u16::from(byte) | LIGHT_GREEN_ON_BLACK,
        );
    }
}

fn scroll() {
    for row in 1..HEIGHT {
        for column in 0..WIDTH {
            let source = row * WIDTH + column;
            let value = unsafe { core::ptr::read_volatile(VGA_MEMORY.add(source)) };
            unsafe {
                core::ptr::write_volatile(VGA_MEMORY.add(source - WIDTH), value);
            }
        }
    }

    for column in 0..WIDTH {
        write_cell((HEIGHT - 1) * WIDTH + column, b' ');
    }
    CURSOR.store((HEIGHT - 1) * WIDTH, Ordering::Relaxed);
}

pub fn clear() {
    for index in 0..CELL_COUNT {
        write_cell(index, b' ');
    }
    CURSOR.store(0, Ordering::Relaxed);
}

pub fn write_char(byte: u8) {
    match byte {
        b'\n' => {
            let next_row = (CURSOR.load(Ordering::Relaxed) / WIDTH + 1) * WIDTH;
            if next_row >= CELL_COUNT {
                scroll();
            } else {
                CURSOR.store(next_row, Ordering::Relaxed);
            }
        }
        b'\r' => {
            let row_start = CURSOR.load(Ordering::Relaxed) / WIDTH * WIDTH;
            CURSOR.store(row_start, Ordering::Relaxed);
        }
        _ => {
            let cursor = CURSOR.load(Ordering::Relaxed);
            write_cell(cursor, byte);
            if cursor + 1 >= CELL_COUNT {
                scroll();
            } else {
                CURSOR.store(cursor + 1, Ordering::Relaxed);
            }
        }
    }
}

pub fn write_str(text: &str) {
    for byte in text.bytes() {
        match byte {
            b'\n' => {
                let next_row = (CURSOR.load(Ordering::Relaxed) / WIDTH + 1) * WIDTH;
                if next_row >= CELL_COUNT {
                    scroll();
                } else {
                    CURSOR.store(next_row, Ordering::Relaxed);
                }
            }
            b'\r' => {
                let row_start = CURSOR.load(Ordering::Relaxed) / WIDTH * WIDTH;
                CURSOR.store(row_start, Ordering::Relaxed);
            }
            _ => {
                let cursor = CURSOR.load(Ordering::Relaxed);
                write_cell(cursor, byte);
                if cursor + 1 >= CELL_COUNT {
                    scroll();
                } else {
                    CURSOR.store(cursor + 1, Ordering::Relaxed);
                }
            }
        }
    }
}
