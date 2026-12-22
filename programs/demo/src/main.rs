#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

mod font;

const WORKER_COUNT: usize = 3;
const COMMAND_CAPACITY: usize = 256;
const GRAPH_SAMPLES: usize = 96;
const BLOCK_SIZE: u32 = 16;

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("demo panic\n");
    sdk::exit(1)
}

#[derive(Clone, Copy)]
struct WorkerView {
    pid: u32,
    memory: u64,
    cpu: u64,
}

impl WorkerView {
    const EMPTY: Self = Self {
        pid: 0,
        memory: 0,
        cpu: 0,
    };
}

struct Renderer {
    info: sdk::GraphicsInfo,
    commands: [sdk::DrawCommand; COMMAND_CAPACITY],
    count: usize,
    failed: bool,
}

impl Renderer {
    fn new(info: sdk::GraphicsInfo) -> Self {
        Self {
            info,
            commands: [sdk::DrawCommand::rect(0, 0, 0, 0, 0); COMMAND_CAPACITY],
            count: 0,
            failed: false,
        }
    }

    fn flush(&mut self) {
        if self.count == 0 {
            return;
        }
        if !sdk::graphics_draw(&self.commands[..self.count]) {
            self.failed = true;
        }
        self.count = 0;
    }

    fn rect(&mut self, x: u32, y: u32, width: u32, height: u32, color: u32) {
        if self.count == COMMAND_CAPACITY {
            self.flush();
        }
        self.commands[self.count] = sdk::DrawCommand::rect(
            x as i32,
            y as i32,
            width as i32,
            height as i32,
            color,
        );
        self.count += 1;
    }

    fn pixel(&mut self, x: u32, y: u32, color: u32) {
        if self.count == COMMAND_CAPACITY {
            self.flush();
        }
        self.commands[self.count] = sdk::DrawCommand::pixel(x as i32, y as i32, color);
        self.count += 1;
    }

    fn text(&mut self, x: u32, y: u32, text: &[u8], scale: u32, color: u32) -> u32 {
        let mut cursor = x;
        for character in text {
            let rows = font::glyph(character.to_ascii_uppercase());
            for (row, bits) in rows.iter().enumerate() {
                let mut column = 0usize;
                while column < 3 {
                    if bits & (1 << (2 - column)) == 0 {
                        column += 1;
                        continue;
                    }
                    let start = column;
                    while column < 3 && bits & (1 << (2 - column)) != 0 {
                        column += 1;
                    }
                    self.rect(
                        cursor + (start as u32) * scale,
                        y + (row as u32) * scale,
                        ((column - start) as u32) * scale,
                        scale,
                        color,
                    );
                }
            }
            cursor += 4 * scale;
        }
        cursor
    }

    fn present(&mut self) -> bool {
        self.flush();
        !self.failed && sdk::graphics_present()
    }
}

fn decimal(buffer: &mut [u8], value: u64) -> usize {
    let mut digits = [0u8; 20];
    let mut count = 0usize;
    let mut remaining = value;
    loop {
        digits[count] = b'0' + (remaining % 10) as u8;
        count += 1;
        remaining /= 10;
        if remaining == 0 {
            break;
        }
    }
    let output = core::cmp::min(count, buffer.len());
    for index in 0..output {
        buffer[index] = digits[count - index - 1];
    }
    output
}

fn wave(value: u32) -> u32 {
    let value = value & 255;
    if value < 128 { value * 2 } else { (255 - value) * 2 }
}

fn plasma_color(x: u32, y: u32, frame: u64, info: &sdk::GraphicsInfo) -> u32 {
    let frame = frame as u32;
    let red = (wave(x * 19 + y * 7 + frame * 3) >> 3) as u8;
    let green = (wave(y.wrapping_mul(23).wrapping_sub(x.wrapping_mul(5)).wrapping_add(frame * 2)) >> 3) as u8;
    let blue = (wave((x ^ y) * 11 + frame * 5) >> 3) as u8;
    info.rgb(red, green, blue)
}

fn draw_background(
    renderer: &mut Renderer,
    frame: u64,
    effect: u32,
    stars: &[Star; 160],
) {
    let width = renderer.info.width;
    let height = renderer.info.height;
    if effect != 1 {
        let columns = (width + BLOCK_SIZE - 1) / BLOCK_SIZE;
        let rows = (height + BLOCK_SIZE - 1) / BLOCK_SIZE;
        for row in 0..rows {
            for column in 0..columns {
                let x = column * BLOCK_SIZE;
                let y = row * BLOCK_SIZE;
                renderer.rect(
                    x,
                    y,
                    BLOCK_SIZE,
                    BLOCK_SIZE,
                    plasma_color(column, row, frame, &renderer.info),
                );
            }
        }
    } else {
        renderer.rect(0, 0, width, height, renderer.info.rgb(3, 5, 18));
    }
    if effect != 0 {
        for (index, star) in stars.iter().enumerate() {
            let speed = 1 + (index % 3) as u32;
            let x = (star.x + frame as u32 * speed) % width;
            let y = star
                .y
                .wrapping_add((frame as u32 / 3).wrapping_mul(1 + (index % 2) as u32))
                % height;
            let brightness = 100 + ((frame as usize + index * 17) % 155) as u8;
            renderer.pixel(x, y, renderer.info.rgb(brightness, brightness, 255));
            if index % 11 == 0 {
                renderer.pixel((x + 1) % width, y, renderer.info.rgb(70, 100, 180));
                renderer.pixel(x, (y + 1) % height, renderer.info.rgb(70, 100, 180));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Star {
    x: u32,
    y: u32,
}

fn make_stars(width: u32, height: u32) -> [Star; 160] {
    let mut stars = [Star { x: 0, y: 0 }; 160];
    let mut state = 0x9e37_79b9u32;
    for star in &mut stars {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        star.x = state % width.max(1);
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        star.y = state % height.max(1);
    }
    stars
}

fn draw_panel(renderer: &mut Renderer, x: u32, y: u32, width: u32, height: u32) {
    renderer.rect(x, y, width, height, renderer.info.rgb(5, 8, 20));
    renderer.rect(x, y, width, 2, renderer.info.rgb(40, 180, 220));
    renderer.rect(x, y + height - 2, width, 2, renderer.info.rgb(20, 70, 110));
}

fn draw_worker_panel(
    renderer: &mut Renderer,
    index: usize,
    worker: WorkerView,
    x: u32,
    y: u32,
    width: u32,
    maximum_memory: u64,
) {
    draw_panel(renderer, x, y, width, 190);
    renderer.text(x + 16, y + 16, b"WORKER", 2, renderer.info.rgb(80, 220, 255));
    let mut number = [0u8; 32];
    let length = decimal(&mut number, (index + 1) as u64);
    renderer.text(x + 16 + 7 * 8, y + 16, &number[..length], 2, renderer.info.rgb(80, 220, 255));
    let pid_length = decimal(&mut number, u64::from(worker.pid));
    renderer.text(x + 16, y + 52, b"PID", 2, renderer.info.rgb(150, 170, 200));
    renderer.text(x + 16 + 4 * 8, y + 52, &number[..pid_length], 2, renderer.info.rgb(230, 240, 255));
    let memory_length = decimal(&mut number, worker.memory / 1024);
    renderer.text(x + 16, y + 82, b"MEM KIB", 2, renderer.info.rgb(150, 170, 200));
    renderer.text(x + 16 + 8 * 8, y + 82, &number[..memory_length], 2, renderer.info.rgb(230, 240, 255));

    let cpu_length = decimal(&mut number, worker.cpu);
    renderer.text(x + 16, y + 112, b"CPU %", 2, renderer.info.rgb(150, 170, 200));
    renderer.text(x + 16 + 6 * 8, y + 112, &number[..cpu_length], 2, renderer.info.rgb(230, 240, 255));

    let bar_width = width - 32;
    renderer.rect(x + 16, y + 150, bar_width, 18, renderer.info.rgb(20, 28, 48));
    let filled = if maximum_memory == 0 {
        0
    } else {
        ((u128::from(worker.memory) * u128::from(bar_width)) / u128::from(maximum_memory)) as u32
    };
    renderer.rect(
        x + 16,
        y + 150,
        filled.min(bar_width),
        18,
        renderer.info.rgb(40, 200, 150),
    );
}

fn draw_graph(
    renderer: &mut Renderer,
    samples: &[u64; GRAPH_SAMPLES],
    next: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) {
    draw_panel(renderer, x, y, width, height);
    renderer.text(x + 16, y + 14, b"SYSTEM MEMORY / LAST 96 FRAMES", 2, renderer.info.rgb(80, 220, 255));
    let graph_x = x + 16;
    let graph_y = y + 52;
    let graph_width = width - 32;
    let graph_height = height - 76;
    renderer.rect(graph_x, graph_y, graph_width, graph_height, renderer.info.rgb(8, 12, 26));
    let maximum = samples.iter().copied().max().unwrap_or(1).max(1);
    for index in 0..GRAPH_SAMPLES {
        let sample_index = (next + GRAPH_SAMPLES - index) % GRAPH_SAMPLES;
        let value = samples[sample_index];
        let bar_height = ((u128::from(value) * u128::from(graph_height)) / u128::from(maximum)) as u32;
        let column_width = (graph_width / GRAPH_SAMPLES as u32).max(1);
        let column_x = graph_x + (index as u32) * column_width;
        let color = if index % 3 == 0 {
            renderer.info.rgb(40, 220, 180)
        } else {
            renderer.info.rgb(30, 110, 210)
        };
        renderer.rect(column_x, graph_y + graph_height - bar_height, column_width, bar_height, color);
    }
}

fn stop_workers(workers: &mut [WorkerView; WORKER_COUNT]) {
    for worker in workers.iter() {
        if worker.pid != 0 {
            let _ = sdk::kill(worker.pid);
        }
    }
    for worker in workers.iter() {
        if worker.pid != 0 {
            let _ = sdk::wait(worker.pid);
        }
    }
}

fn parse_number(argument: &[u8]) -> Option<u64> {
    if argument.is_empty() || argument.len() > 20 {
        return None;
    }
    let mut value = 0u64;
    for byte in argument {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

fn fill_memory(address: usize, length: usize, seed: u8, cycle: u64) {
    let bytes = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, length) };
    for (index, byte) in bytes.iter_mut().enumerate() {
        let value = (index as u8)
            .wrapping_mul(37)
            .wrapping_add(seed)
            .wrapping_add(cycle as u8);
        unsafe { core::ptr::write_volatile(byte, value) };
    }
}

fn memory_matches(address: usize, length: usize, seed: u8, cycle: u64) -> bool {
    let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, length) };
    for (index, byte) in bytes.iter().enumerate() {
        let expected = (index as u8)
            .wrapping_mul(37)
            .wrapping_add(seed)
            .wrapping_add(cycle as u8);
        if unsafe { core::ptr::read_volatile(byte) } != expected {
            return false;
        }
    }
    true
}

fn worker_error(
    first: usize,
    first_size: usize,
    second: usize,
    second_size: usize,
    third: usize,
    third_size: usize,
    status: u64,
) -> u64 {
    if first != 0 {
        let _ = sdk::memory_unmap(first, first_size);
    }
    if second != 0 {
        let _ = sdk::memory_unmap(second, second_size);
    }
    if third != 0 {
        let _ = sdk::memory_unmap(third, third_size);
    }
    status
}

fn run_worker(seed: u64, cycles: u64, size: usize) -> u64 {
    if size == 0 {
        return 2;
    }
    let mut cycle = 0u64;
    while cycles == 0 || cycle < cycles {
        let first_size = size;
        let second_size = size.saturating_add(((cycle % 7) as usize) * 4096);
        let mut first = match sdk::memory_map(first_size) {
            address if address > 0 => address as usize,
            _ => return 2,
        };
        fill_memory(first, first_size, seed as u8, cycle);
        sdk::yield_now();
        let mut second = match sdk::memory_map(second_size) {
            address if address > 0 => address as usize,
            _ => {
                return worker_error(first, first_size, 0, 0, 0, 0, 2);
            }
        };
        fill_memory(second, second_size, seed.wrapping_add(1) as u8, cycle);
        sdk::yield_now();
        if !memory_matches(first, first_size, seed as u8, cycle)
            || !memory_matches(second, second_size, seed.wrapping_add(1) as u8, cycle)
        {
            return worker_error(first, first_size, second, second_size, 0, 0, 3);
        }
        if sdk::memory_unmap(first, first_size) != 0 {
            return worker_error(first, first_size, second, second_size, 0, 0, 4);
        }
        first = 0;
        let mut third = match sdk::memory_map(first_size) {
            address if address > 0 => address as usize,
            _ => return worker_error(0, 0, second, second_size, 0, 0, 2),
        };
        fill_memory(third, first_size, seed.wrapping_add(2) as u8, cycle);
        let verified = memory_matches(third, first_size, seed.wrapping_add(2) as u8, cycle);
        let second_freed = sdk::memory_unmap(second, second_size) == 0;
        if second_freed {
            second = 0;
        }
        let third_freed = sdk::memory_unmap(third, first_size) == 0;
        if third_freed {
            third = 0;
        }
        if !verified || !second_freed || !third_freed {
            return worker_error(first, first_size, second, second_size, third, first_size, 3);
        }
        sdk::yield_now();
        cycle = cycle.wrapping_add(1);
    }
    0
}

fn worker_main() -> u64 {
    let count = sdk::argument_count();
    if count != 4 {
        return 2;
    }
    let mut seed_buffer = [0u8; 32];
    let mut cycles_buffer = [0u8; 32];
    let mut size_buffer = [0u8; 32];
    let (Some(seed_length), Some(cycles_length), Some(size_length)) = (
        sdk::argument(1, &mut seed_buffer),
        sdk::argument(2, &mut cycles_buffer),
        sdk::argument(3, &mut size_buffer),
    ) else {
        return 2;
    };
    let (Some(seed), Some(cycles), Some(size)) = (
        parse_number(&seed_buffer[..seed_length]),
        parse_number(&cycles_buffer[..cycles_length]),
        parse_number(&size_buffer[..size_length]),
    ) else {
        return 2;
    };
    if size > usize::MAX as u64 {
        return 2;
    }
    run_worker(seed, cycles, size as usize)
}

fn controller() -> u64 {
    let mut info = sdk::GraphicsInfo::EMPTY;
    if !sdk::graphics_info(&mut info) {
        sdk::write_str("demo: close the desktop before starting this full-screen benchmark\n");
        return 1;
    }
    if info.width == 0 || info.height == 0 {
        return 1;
    }

    let mut workers = [WorkerView::EMPTY; WORKER_COUNT];
    for (index, worker) in workers.iter_mut().enumerate() {
        let seed = ["1", "2", "3"][index];
        let pid = sdk::run_with_args(
            "/bin/DEMO",
            &["worker", seed, "0", "262144"],
        );
        if pid <= 0 {
            stop_workers(&mut workers);
            sdk::write_str("demo: could not start a worker\n");
            return 1;
        }
        worker.pid = pid as u32;
    }

    let stars = make_stars(info.width, info.height);
    let mut samples = [0u64; GRAPH_SAMPLES];
    let mut next_sample = 0usize;
    let mut frame = 0u64;
    let mut effect = 0u32;
    let mut previous_total_ticks = 0u64;
    let mut previous_cpu = [0u64; WORKER_COUNT];
    let mut snapshot = sdk::ProcessSnapshot::EMPTY;
    let mut running = true;

    while running {
        if sdk::processes(&mut snapshot) {
            let total_ticks = snapshot.system.total_ticks;
            for (index, worker) in workers.iter_mut().enumerate() {
                if let Some(process) = snapshot.processes.iter().find(|process| {
                    process.id == u64::from(worker.pid) && process.state != sdk::PROCESS_EMPTY
                }) {
                    worker.memory = process.memory_bytes;
                    worker.cpu = process.cpu_ticks;
                    let delta = total_ticks.saturating_sub(previous_total_ticks);
                    let cpu_delta = process.cpu_ticks.saturating_sub(previous_cpu[index]);
                    worker.cpu = if delta == 0 {
                        0
                    } else {
                        cpu_delta.saturating_mul(100) / delta
                    };
                    previous_cpu[index] = process.cpu_ticks;
                }
            }
            previous_total_ticks = total_ticks;
            samples[next_sample] = snapshot.system.memory_used_bytes;
            next_sample = (next_sample + 1) % GRAPH_SAMPLES;
        }

        let mut renderer = Renderer::new(info);
        draw_background(&mut renderer, frame, effect, &stars);
        renderer.rect(0, 0, info.width, 120, info.rgb(3, 6, 16));
        renderer.text(40, 28, b"MANTOS MEMORY LAB", 4, info.rgb(80, 230, 255));
        renderer.text(40, 82, b"DYNAMIC ALLOCATION / MULTITASKING BENCHMARK", 2, info.rgb(160, 180, 220));

        let panel_y = 154;
        let panel_width = (info.width - 80) / WORKER_COUNT as u32;
        let maximum_memory = workers.iter().map(|worker| worker.memory).max().unwrap_or(1).max(1);
        for (index, worker) in workers.iter().enumerate() {
            let x = 40 + index as u32 * panel_width;
            draw_worker_panel(
                &mut renderer,
                index,
                *worker,
                x,
                panel_y,
                panel_width - 16,
                maximum_memory,
            );
        }
        draw_graph(
            &mut renderer,
            &samples,
            next_sample,
            40,
            380,
            info.width - 80,
            info.height.saturating_sub(450).max(180),
        );
        renderer.text(40, info.height.saturating_sub(48), b"SPACE: EFFECT  ESC: STOP", 2, info.rgb(180, 200, 230));
        if !renderer.present() {
            running = false;
        }
        frame = frame.wrapping_add(1);

        match sdk::read_char() {
            0 => {
                sdk::wait_event(1);
            }
            1 => running = false,
            0x39 => effect = (effect + 1) % 3,
            0x02 => effect = 0,
            0x03 => effect = 1,
            0x04 => effect = 2,
            _ => {}
        }
    }
    stop_workers(&mut workers);
    0
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let count = sdk::argument_count();
    if count == 0 {
        return controller();
    }
    if count == 4 {
        let mut command = [0u8; 16];
        if let Some(length) = sdk::argument(0, &mut command) {
            if &command[..length] == b"worker" {
                return worker_main();
            }
        }
    }
    sdk::write_str("usage: DEMO | DEMO worker <seed> <cycles> <bytes>\n");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_formats_zero_and_large_values() {
        let mut buffer = [0u8; 32];
        let length = decimal(&mut buffer, 0);
        assert_eq!(&buffer[..length], b"0");
        let length = decimal(&mut buffer, u64::MAX);
        assert_eq!(&buffer[..length], b"18446744073709551615");
    }

    #[test]
    fn parses_only_bounded_decimal_arguments() {
        assert_eq!(parse_number(b"42"), Some(42));
        assert_eq!(parse_number(b""), None);
        assert_eq!(parse_number(b"4x"), None);
        assert_eq!(parse_number(b"18446744073709551616"), None);
    }

    #[test]
    fn wave_is_periodic_and_bounded() {
        assert_eq!(wave(0), 0);
        assert_eq!(wave(128), 254);
        assert_eq!(wave(256), 0);
        assert!(wave(999) <= 254);
    }
}
