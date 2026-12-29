#![allow(dead_code)]

#[path = "../src/arch/x86_64/page_tables.rs"]
mod page_tables;

mod arch {
    pub mod x86_64 {
        pub(crate) use crate::page_tables;

        pub mod idt {
            pub fn irq_save() -> u64 {
                0
            }

            pub fn irq_restore(_: u64) {}
        }
    }
}

#[path = "../src/drivers/text_mode.rs"]
mod text_mode;

mod drivers {
    pub(crate) use super::text_mode;

    pub mod vga {
        pub fn use_shadow() {}

        pub fn write_str(_: &str) {}

        pub fn cell(_: usize) -> u16 {
            0
        }
    }

    pub mod mouse {
        pub fn read() -> Option<mantos_core::hid::MouseEvent> {
            None
        }
    }

    pub mod port {
        pub fn inb(_: u16) -> u8 {
            0
        }

        pub fn outb(_: u16, _: u8) {}

        pub fn inw(_: u16) -> u16 {
            0
        }

        pub fn outw(_: u16, _: u16) {}
    }

    pub mod framebuffer {
        include!("../src/drivers/framebuffer.rs");
    }
}
