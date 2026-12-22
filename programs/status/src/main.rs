//! Shows the state of the system on a small display: processor and memory use,
//! a history of almost two minutes and the running programs. Esc ends it.
//!
//! It is made for the 240x240 display of the Raspberry Pi. On a larger screen it
//! stays in the middle.
#![no_std]
#![cfg_attr(not(test), no_main)]

use mantos_sdk as sdk;

mod usage;
mod view;

use usage::Usage;
use view::View;

/// New numbers appear once per second.
const INTERVAL: u64 = 100;
const ESCAPE: u8 = 0x01;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("status panic\n");
    sdk::exit(1)
}

static mut PROCESS_BUFFER: [sdk::ProcessInfo; usage::PROCESS_CAPACITY] =
    [sdk::ProcessInfo::EMPTY; usage::PROCESS_CAPACITY];
static mut USAGE: Usage = Usage::empty();

fn process_buffer() -> &'static mut [sdk::ProcessInfo; usage::PROCESS_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(PROCESS_BUFFER) }
}

fn usage() -> &'static mut Usage {
    unsafe { &mut *core::ptr::addr_of_mut!(USAGE) }
}

fn read_processes() -> usize {
    let processes = process_buffer();
    let mut written = 0;
    let mut after = 0;
    loop {
        let count = sdk::processes_after(after, processes);
        if count == 0 {
            break;
        }
        let next = processes[count - 1].id;
        for index in 0..count {
            if written == usage::PROCESS_CAPACITY {
                break;
            }
            if processes[index].state != sdk::PROCESS_EMPTY {
                processes[written] = processes[index];
                written += 1;
            }
        }
        after = next;
        if written == usage::PROCESS_CAPACITY || count < usage::PROCESS_CAPACITY {
            break;
        }
    }
    written
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut info = sdk::GraphicsInfo::EMPTY;
    if !sdk::graphics_info(&mut info) {
        sdk::write_str("status: another program uses the screen, or there is none\n");
        return 1;
    }
    let mut view = View::new(info);
    let count = read_processes();
    usage().init(&sdk::system_info(), &process_buffer()[..count]);
    loop {
        if sdk::read_char() == ESCAPE {
            return 0;
        }
        let count = read_processes();
        let system = sdk::system_info();
        let elapsed = system.total_ticks - usage().since();
        if elapsed >= INTERVAL {
            usage().update(&system, &process_buffer()[..count]);
            let network = sdk::network_info();
            usage().update_network(network.received + network.sent);
        } else if !usage().programs_changed(&process_buffer()[..count]) && view.is_complete() {
            // Any event ends this early, so that new programs appear at once.
            sdk::wait_event((INTERVAL - elapsed) as u32);
            continue;
        }
        view.draw(usage(), &system, &process_buffer()[..count]);
        if !sdk::graphics_present() {
            sdk::write_str("status: the display does not answer\n");
            return 1;
        }
    }
}
