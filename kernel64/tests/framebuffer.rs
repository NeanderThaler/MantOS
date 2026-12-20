#![allow(dead_code)]

mod drivers {
    pub mod port {
        pub fn inw(_: u16) -> u16 {
            0
        }

        pub fn outw(_: u16, _: u16) {}
    }

    pub mod framebuffer {
        include!("../src/drivers/framebuffer.rs");
    }
}
