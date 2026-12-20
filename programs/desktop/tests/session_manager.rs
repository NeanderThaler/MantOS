#![allow(dead_code)]

mod desktop {
    pub struct Canvas;

    impl Canvas {
        pub fn width(&self) -> u32 { 1920 }
        pub fn height(&self) -> u32 { 1080 }
        pub fn rgb(&self, _: u8, _: u8, _: u8) -> u32 { 0 }
        pub fn set_pixel(&mut self, _: u32, _: u32, _: u32) {}
        pub fn fill_rect(&mut self, _: i32, _: i32, _: i32, _: i32, _: u32) {}
    }
}

#[path = "../src/font.rs"]
mod font;
#[path = "../src/terminal_screen.rs"]
mod terminal_screen;

mod session_manager {
    include!("../src/session_manager.rs");
}
