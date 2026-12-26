//! Reporting for errors that the kernel cannot recover from.

use core::arch::asm;
use core::fmt;

use crate::drivers::{serial, vga};

/// Writes to both the serial port and the VGA console.
pub struct Console;

impl fmt::Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        serial::write_str(text);
        vga::write_str(text);
        Ok(())
    }
}

/// Stops the CPU with interrupts disabled.
pub fn halt() -> ! {
    crate::drivers::framebuffer::show_console();
    loop {
        unsafe { asm!("cli", "hlt", options(nostack)) };
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    use core::fmt::Write;
    use core::sync::atomic::{AtomicBool, Ordering};

    static PANICKING: AtomicBool = AtomicBool::new(false);

    crate::arch::x86_64::idt::disable_interrupts();
    // Formatting the message could itself panic.
    if !PANICKING.swap(true, Ordering::Relaxed) {
        let _ = writeln!(Console, "\nKernel {}", info);
    }
    crate::kernel_update::fault_reset();
    halt()
}
