//! Which process has the screen, and the graphics calls of programs.
//!
//! A target implements [`Screen`] and keeps an [`Owners`] for its pictures.
//! [`dispatch`] then answers the calls in the same way on every machine.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::graphics::{self, Canvas};
use crate::hid::MouseEvent;
use crate::input::{mouse_bytes, MOUSE_EVENT_BYTES};
use crate::runtime::Target;
use crate::syscall::*;

/// What [`Owners::claim`] has found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// The picture was free and belongs to the process now.
    New,
    /// It was the process' picture already.
    Held,
    /// Another process has it.
    Refused,
}

/// The process which has each picture of a screen, or zero. Process 0 never
/// has one.
pub struct Owners<const PICTURES: usize>([AtomicU32; PICTURES]);

impl<const PICTURES: usize> Default for Owners<PICTURES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const PICTURES: usize> Owners<PICTURES> {
    pub const fn new() -> Self {
        Self([const { AtomicU32::new(0) }; PICTURES])
    }

    pub fn claim(&self, picture: usize, process: u32) -> Claim {
        if process == 0 {
            return Claim::Refused;
        }
        match self.0[picture].compare_exchange(0, process, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Claim::New,
            Err(owner) if owner == process => Claim::Held,
            Err(_) => Claim::Refused,
        }
    }

    pub fn owner(&self, picture: usize) -> u32 {
        self.0[picture].load(Ordering::Acquire)
    }

    pub fn owns(&self, picture: usize, process: u32) -> bool {
        process != 0 && self.owner(picture) == process
    }

    /// The first picture of the process.
    pub fn picture_of(&self, process: u32) -> Option<usize> {
        (0..PICTURES).find(|&picture| self.owns(picture, process))
    }

    /// Whether the process may read input which goes to the owner of the
    /// picture, or to any process while there is none.
    pub fn input_open(&self, picture: usize, process: u32) -> bool {
        let owner = self.owner(picture);
        process != 0 && (owner == 0 || owner == process)
    }

    /// Frees the pictures of a process.
    pub fn release(&self, process: u32) {
        for owner in &self.0 {
            let _ = owner.compare_exchange(process, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    /// Takes all pictures away.
    pub fn clear(&self) {
        for owner in &self.0 {
            owner.store(0, Ordering::Release);
        }
    }
}

/// The screen of a machine. A method with a default is a function which not
/// every machine has; its call then returns 0.
pub trait Screen {
    /// Whether [`SYS_GFX_IMAGE`] draws.
    const IMAGES: bool = true;

    /// Gives the process a picture, unless another one has it or there is none.
    fn acquire(process: u32) -> Option<&'static Canvas>;

    /// The picture which the process has.
    fn canvas_of(process: u32) -> Option<&'static Canvas>;

    /// Shows what changed in the picture, which is one from [`Screen::canvas_of`].
    fn present(canvas: &'static Canvas) -> bool;

    /// Takes the next mouse event.
    fn read_mouse() -> Option<MouseEvent>;

    /// How many pixels of the screen one of the program covers in each
    /// direction. `None` if [`GFX_MODE_SCALE`] is a width like any other.
    fn scale(_process: u32) -> Option<u32> {
        None
    }

    /// Whether the screen can show this size filling it.
    fn supports_mode(_width: u32, _height: u32) -> bool {
        false
    }

    fn set_mode(_process: u32, _width: u32, _height: u32) -> bool {
        false
    }

    /// Shows what changed and moves the pointer.
    fn move_cursor(_process: u32, _x: i32, _y: i32, _color: u32) -> bool {
        false
    }
}

/// Answers a graphics call, or passes another call to
/// [`crate::syscall::dispatch`].
pub fn dispatch<T: Target, S: Screen>(number: u64, first: u64, second: u64, third: u64) -> u64 {
    let canvas = || S::canvas_of(T::current_id());
    match number {
        SYS_GFX_INFO => S::acquire(T::current_id())
            .map_or(0, |canvas| graphics::info::<T>(canvas, first)),
        SYS_GFX_DRAW => canvas().map_or(0, |canvas| graphics::draw::<T>(canvas, first, second)),
        SYS_GFX_PRESENT => canvas().map_or(0, |canvas| S::present(canvas).into()),
        SYS_GFX_MOUSE => canvas().map_or(0, |_| read_mouse::<T, S>(first)),
        SYS_GFX_IMAGE => canvas().filter(|_| S::IMAGES).map_or(0, |canvas| {
            graphics::image::<T>(canvas, first, second, third)
        }),
        SYS_GFX_MODE => mode::<S>(T::current_id(), first, second),
        SYS_GFX_CURSOR => S::move_cursor(
            T::current_id(),
            first as i32,
            second as i32,
            third as u32,
        )
        .into(),
        _ => crate::syscall::dispatch::<T>(number, first, second, third),
    }
}

/// An event stays queued if the program cannot take it.
fn read_mouse<T: Target, S: Screen>(address: u64) -> u64 {
    let Some(mut output) = T::user_buffer(address, MOUSE_EVENT_BYTES, true) else {
        return 0;
    };
    let Some(event) = S::read_mouse() else {
        return 0;
    };
    (*output).copy_from_slice(&mouse_bytes(event));
    1
}

fn mode<S: Screen>(process: u32, width: u64, height: u64) -> u64 {
    if width == GFX_MODE_SCALE {
        if let Some(scale) = S::scale(process) {
            return scale.into();
        }
    }
    let check_only = width & GFX_MODE_CHECK != 0;
    let (Ok(width), Ok(height)) = (u32::try_from(width & !GFX_MODE_CHECK), u32::try_from(height))
    else {
        return 0;
    };
    if check_only {
        S::supports_mode(width, height).into()
    } else {
        S::set_mode(process, width, height).into()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::graphics::GraphicsInfo;
    use crate::runtime::tests::{set_current_id, set_running, user_memory, Machine};
    use std::boxed::Box;
    use std::vec;

    #[derive(Default)]
    struct State {
        canvas: Option<&'static Canvas>,
        presented: u32,
        events: u32,
        cursor: Option<(u32, i32, i32, u32)>,
        mode: Option<(u32, u32, u32)>,
    }

    std::thread_local! {
        static STATE: std::cell::RefCell<State> = Default::default();
        static OWNERS: Owners<2> = const { Owners::new() };
    }

    fn state<R>(operation: impl FnOnce(&mut State) -> R) -> R {
        STATE.with(|state| operation(&mut state.borrow_mut()))
    }

    /// The first picture, with all functions.
    struct Full;
    /// The same without the functions which the Pi does not have.
    struct Small;

    fn acquire(process: u32) -> Option<&'static Canvas> {
        OWNERS.with(|owners| owners.claim(0, process));
        canvas_of(process)
    }

    fn canvas_of(process: u32) -> Option<&'static Canvas> {
        OWNERS
            .with(|owners| owners.owns(0, process))
            .then(|| state(|state| state.canvas))
            .flatten()
    }

    fn present() -> bool {
        state(|state| state.presented += 1);
        true
    }

    fn event() -> Option<MouseEvent> {
        state(|state| {
            state.events = state.events.checked_sub(1)?;
            Some(MouseEvent { dx: 3, ..MouseEvent::EMPTY })
        })
    }

    impl Screen for Full {
        fn acquire(process: u32) -> Option<&'static Canvas> {
            acquire(process)
        }
        fn canvas_of(process: u32) -> Option<&'static Canvas> {
            canvas_of(process)
        }
        fn present(_: &'static Canvas) -> bool {
            present()
        }
        fn read_mouse() -> Option<MouseEvent> {
            event()
        }
        fn supports_mode(width: u32, height: u32) -> bool {
            (width, height) == (800, 600)
        }
        fn set_mode(process: u32, width: u32, height: u32) -> bool {
            state(|state| state.mode = Some((process, width, height)));
            true
        }
        fn move_cursor(process: u32, x: i32, y: i32, color: u32) -> bool {
            state(|state| state.cursor = Some((process, x, y, color)));
            true
        }
    }

    impl Screen for Small {
        const IMAGES: bool = false;
        fn acquire(process: u32) -> Option<&'static Canvas> {
            acquire(process)
        }
        fn canvas_of(process: u32) -> Option<&'static Canvas> {
            canvas_of(process)
        }
        fn present(_: &'static Canvas) -> bool {
            present()
        }
        fn read_mouse() -> Option<MouseEvent> {
            event()
        }
    }

    /// Makes a screen and process 7 with this memory.
    fn start(memory: &[u8]) {
        let pixels = Box::leak(Box::new([0u32; 16]));
        // SAFETY: The leaked array holds 4x4 pixels.
        let canvas = unsafe { Canvas::new(GraphicsInfo::rgb(4, 4), pixels.as_mut_ptr() as usize) };
        state(|state| {
            *state = State { canvas: Some(Box::leak(Box::new(canvas))), ..State::default() }
        });
        OWNERS.with(Owners::clear);
        set_running(Some(0), memory);
    }

    fn call(number: u64, first: u64, second: u64, third: u64) -> u64 {
        dispatch::<Machine, Full>(number, first, second, third)
    }

    #[test]
    fn a_second_program_does_not_get_the_screen() {
        start(&[0; 64]);
        assert_eq!(call(SYS_GFX_INFO, 0, 0, 0), 1);
        assert_eq!(user_memory()[0], 4, "the width");
        set_current_id(8);
        assert_eq!(call(SYS_GFX_INFO, 0, 0, 0), 0);
        for number in [SYS_GFX_DRAW, SYS_GFX_PRESENT, SYS_GFX_MOUSE, SYS_GFX_IMAGE] {
            assert_eq!(call(number, 0, 0, 0), 0, "{number}");
        }
        assert_eq!(state(|state| state.presented), 0);
        set_current_id(7);
        assert_eq!(call(SYS_GFX_INFO, 0, 0, 0), 1, "asking again");
        assert_eq!(call(SYS_GFX_DRAW, 0, 0, 0), 1);
        assert_eq!(call(SYS_GFX_PRESENT, 0, 0, 0), 1);
        assert_eq!(state(|state| state.presented), 1);
    }

    #[test]
    fn the_screen_is_free_after_its_owner_has_ended() {
        start(&[0; 64]);
        assert_eq!(call(SYS_GFX_INFO, 0, 0, 0), 1);
        OWNERS.with(|owners| owners.release(8));
        assert!(OWNERS.with(|owners| owners.owns(0, 7)));
        OWNERS.with(|owners| owners.release(7));
        assert_eq!(call(SYS_GFX_PRESENT, 0, 0, 0), 0);
        set_current_id(8);
        assert_eq!(call(SYS_GFX_INFO, 0, 0, 0), 1);
        assert_eq!(call(SYS_GFX_PRESENT, 0, 0, 0), 1);
    }

    #[test]
    fn mouse_events_are_only_for_the_owner() {
        start(&[0; 64]);
        state(|state| state.events = 1);
        assert_eq!(call(SYS_GFX_MOUSE, 40, 0, 0), 0, "nobody has the screen");
        assert_eq!(call(SYS_GFX_INFO, 0, 0, 0), 1);
        set_current_id(8);
        assert_eq!(call(SYS_GFX_MOUSE, 40, 0, 0), 0);
        set_current_id(7);
        assert_eq!(call(SYS_GFX_MOUSE, 60, 0, 0), 0, "too long for the memory");
        assert_eq!(state(|state| state.events), 1, "nothing was taken");
        assert_eq!(call(SYS_GFX_MOUSE, 40, 0, 0), 1);
        assert_eq!(user_memory()[40], 3);
        assert_eq!(call(SYS_GFX_MOUSE, 40, 0, 0), 0, "no more events");
    }

    #[test]
    fn input_is_open_to_all_only_without_an_owner() {
        let owners = Owners::<2>::new();
        assert!(owners.input_open(0, 7) && owners.input_open(0, 8));
        assert!(!owners.input_open(0, 0));
        assert_eq!(owners.claim(0, 0), Claim::Refused);
        assert_eq!(owners.claim(0, 7), Claim::New);
        assert_eq!(owners.claim(0, 7), Claim::Held);
        assert_eq!(owners.claim(0, 8), Claim::Refused);
        assert!(owners.input_open(0, 7) && !owners.input_open(0, 8));
        // The other picture is independent of the first.
        assert_eq!(owners.claim(1, 8), Claim::New);
        assert_eq!((owners.picture_of(7), owners.picture_of(8)), (Some(0), Some(1)));
        assert_eq!(owners.picture_of(0), None);
        assert!(!owners.input_open(0, 8));
        owners.release(7);
        assert_eq!((owners.owner(0), owners.owner(1)), (0, 8));
        owners.clear();
        assert_eq!(owners.picture_of(8), None);
    }

    #[test]
    fn bad_pointers_and_lengths_return_zero() {
        start(&[0; 64]);
        assert_eq!(call(SYS_GFX_INFO, 60, 0, 0), 0);
        // The screen belongs to the program nevertheless.
        assert!(OWNERS.with(|owners| owners.owns(0, 7)));
        assert_eq!(call(SYS_GFX_DRAW, 60, 1, 0), 0);
        assert_eq!(call(SYS_GFX_DRAW, 0, 257, 0), 0);
        assert_eq!(call(SYS_GFX_IMAGE, 60, 0, 0), 0);
        state(|state| state.events = 1);
        assert_eq!(call(SYS_GFX_MOUSE, u64::MAX, 0, 0), 0);
    }

    #[test]
    fn a_missing_function_returns_zero() {
        // An image of one pixel, its palette and the pixel.
        let mut memory = vec![0; 1100];
        for (offset, value) in [(8, 1u32), (12, 1), (16, 1)] {
            memory[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        start(&memory);
        let small = dispatch::<Machine, Small>;
        assert_eq!(small(SYS_GFX_INFO, 1060, 0, 0), 1);
        assert_eq!(call(SYS_GFX_IMAGE, 0, 1050, 20), 1);
        assert_eq!(small(SYS_GFX_IMAGE, 0, 1050, 20), 0);
        assert_eq!(small(SYS_GFX_MODE, 800, 600, 0), 0);
        assert_eq!(small(SYS_GFX_MODE, GFX_MODE_CHECK | 800, 600, 0), 0);
        assert_eq!(small(SYS_GFX_MODE, GFX_MODE_SCALE, 0, 0), 0);
        assert_eq!(small(SYS_GFX_CURSOR, 1, 2, 3), 0);
    }

    #[test]
    fn modes_and_the_cursor_reach_the_screen() {
        start(&[0; 64]);
        assert_eq!(call(SYS_GFX_MODE, GFX_MODE_CHECK | 800, 600, 0), 1);
        assert_eq!(call(SYS_GFX_MODE, GFX_MODE_CHECK | 640, 480, 0), 0);
        assert_eq!(state(|state| state.mode), None);
        assert_eq!(call(SYS_GFX_MODE, 1024, 768, 0), 1);
        assert_eq!(state(|state| state.mode), Some((7, 1024, 768)));
        assert_eq!(call(SYS_GFX_MODE, 1 << 32, 600, 0), 0);
        assert_eq!(call(SYS_GFX_MODE, 800, 1 << 32, 0), 0);
        // Without its own answer, the scale question is a mode like any other.
        assert_eq!(call(SYS_GFX_MODE, GFX_MODE_SCALE, 0, 0), 1);
        assert_eq!(state(|state| state.mode), Some((7, 1 << 30, 0)));
        assert_eq!(call(SYS_GFX_CURSOR, u64::from(u32::MAX), 5, 0xff), 1);
        assert_eq!(state(|state| state.cursor), Some((7, -1, 5, 0xff)));
    }
}
