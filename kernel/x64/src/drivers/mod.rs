pub mod ac97;
pub mod ahci;
pub mod ata;
pub mod cmos;
pub mod e1000;
pub mod framebuffer;
pub mod keyboard;
pub mod mouse;
pub mod mbr;
pub mod nic;
pub mod pci;
pub mod port;
pub mod ram;
pub mod rtl8168;
pub mod serial;
pub mod tco;
pub mod text_mode;
pub mod timer;
pub mod usb_disk;
pub mod vga;
pub mod xhci;

/// Keys and mouse events for the programs. The producers are the interrupt
/// handlers, which do not nest, and the USB driver with interrupts off.
pub static INPUT: mantos_core::input::Input = mantos_core::input::Input::new();
