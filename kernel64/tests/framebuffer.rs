#![allow(dead_code)]

mod arch {
    pub mod x86_64 {
        pub mod idt {
            pub fn irq_save() -> u64 {
                0
            }

            pub fn irq_restore(_: u64) {}
        }
    }
}

#[path = "../src/drivers/font.rs"]
mod font;
#[path = "../src/drivers/text_mode.rs"]
mod text_mode;

mod drivers {
    pub(crate) use super::{font, text_mode};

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
