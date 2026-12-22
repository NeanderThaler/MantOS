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

fn read_snapshot() -> sdk::ProcessSnapshot {
    let mut snapshot = sdk::ProcessSnapshot::EMPTY;
    sdk::processes(&mut snapshot);
    snapshot
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut info = sdk::GraphicsInfo::EMPTY;
    if !sdk::graphics_info(&mut info) {
        sdk::write_str("status: another program uses the screen, or there is none\n");
        return 1;
    }
    let mut view = View::new(info);
    let mut usage = Usage::new(&read_snapshot());
    loop {
        if sdk::read_char() == ESCAPE {
            return 0;
        }
        let snapshot = read_snapshot();
        let elapsed = snapshot.system.total_ticks - usage.since();
        if elapsed >= INTERVAL {
            usage.update(&snapshot);
            let network = sdk::network_info();
            usage.update_network(network.received + network.sent);
        } else if !usage.programs_changed(&snapshot) && view.is_complete() {
            // Any event ends this early, so that new programs appear at once.
            sdk::wait_event((INTERVAL - elapsed) as u32);
            continue;
        }
        view.draw(&usage, &snapshot);
        if !sdk::graphics_present() {
            sdk::write_str("status: the display does not answer\n");
            return 1;
        }
    }
}
