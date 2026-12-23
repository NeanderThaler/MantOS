//! Fingers on the desktop as a mouse: a tap clicks where the finger is, a finger
//! that moves drags, one that rests clicks right, and two fingers turn the
//! wheel.
//!
//! The desktop gets coordinates of its picture, as the `Viewport` places it on
//! the screen. Distances are those on the screen.

use mantos_core::hid::MouseEvent;

use super::touch::Finger;
use super::viewport::Viewport;

/// A finger that moved less than this far is still where it came down.
const SLOP: i32 = 24;
/// A resting finger clicks right after this time.
const LONG_PRESS_MS: u64 = 600;
/// Two fingers move this far for one step of the wheel.
const WHEEL_STEP: i32 = 48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    /// No finger is down.
    Up,
    /// A finger came down at this place of the screen and time.
    Down { at: (i32, i32), since: u64, id: u8 },
    Dragging { id: u8 },
    Scrolling { last: i32 },
    /// The gesture is over; wait until all fingers are up.
    Done,
}

pub struct Pointer {
    /// Where the desktop has its pointer.
    x: i32,
    y: i32,
    viewport: Viewport,
    state: State,
}

fn on_screen(finger: &Finger) -> (i32, i32) {
    (i32::from(finger.x), i32::from(finger.y))
}

impl Pointer {
    /// The pointer starts in the middle, as the desktop's does.
    pub fn new(viewport: Viewport) -> Self {
        Self {
            x: viewport.width as i32 / 2,
            y: viewport.height as i32 / 2,
            viewport,
            state: State::Up,
        }
    }

    /// Takes over another size of the desktop's picture.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
        self.set_position(self.x, self.y);
    }

    fn in_picture(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let (x, y) = self.viewport.to_picture(x as usize, y as usize);
        (x as i32, y as i32)
    }

    pub fn is_idle(&self) -> bool {
        self.state == State::Up
    }

    /// Takes over the pointer's place from the desktop.
    pub fn set_position(&mut self, x: i32, y: i32) {
        self.x = x.clamp(0, self.viewport.width as i32 - 1);
        self.y = y.clamp(0, self.viewport.height as i32 - 1);
    }

    /// Ends the gesture, as when the desktop goes out of sight.
    pub fn cancel(&mut self, emit: &mut impl FnMut(MouseEvent)) {
        if matches!(self.state, State::Dragging { .. }) {
            self.button(false, false, emit);
        }
        self.state = State::Up;
    }

    /// Takes the fingers on the desktop now, at `now` in milliseconds.
    pub fn update(&mut self, fingers: &[Finger], now: u64, emit: &mut impl FnMut(MouseEvent)) {
        if fingers.len() >= 2 {
            self.scroll(fingers, emit);
            return;
        }
        let finger = fingers.first();
        match self.state {
            State::Up => {
                if let Some(finger) = finger {
                    let at = on_screen(finger);
                    self.move_to(self.in_picture(at), false, emit);
                    self.state = State::Down {
                        at,
                        since: now,
                        id: finger.id,
                    };
                }
            }
            State::Down { at, since, id } => match finger {
                Some(finger) if finger.id == id => {
                    let (x, y) = on_screen(finger);
                    if (x - at.0).abs() > SLOP || (y - at.1).abs() > SLOP {
                        self.button(true, false, emit);
                        self.move_to(self.in_picture((x, y)), true, emit);
                        self.state = State::Dragging { id };
                    } else if now.saturating_sub(since) >= LONG_PRESS_MS {
                        self.button(false, true, emit);
                        self.button(false, false, emit);
                        self.state = State::Done;
                    }
                }
                _ => {
                    self.button(true, false, emit);
                    self.button(false, false, emit);
                    self.state = State::Up;
                }
            },
            State::Dragging { id } => match finger {
                Some(finger) if finger.id == id => {
                    let at = self.in_picture(on_screen(finger));
                    if at != (self.x, self.y) {
                        self.move_to(at, true, emit);
                    }
                }
                _ => {
                    self.button(false, false, emit);
                    self.state = State::Up;
                }
            },
            State::Scrolling { .. } | State::Done => {
                self.state = if finger.is_none() {
                    State::Up
                } else {
                    State::Done
                };
            }
        }
    }

    fn scroll(&mut self, fingers: &[Finger], emit: &mut impl FnMut(MouseEvent)) {
        let (first, second) = (on_screen(&fingers[0]), on_screen(&fingers[1]));
        let middle = ((first.0 + second.0) / 2, (first.1 + second.1) / 2);
        let State::Scrolling { last } = self.state else {
            if matches!(self.state, State::Dragging { .. }) {
                self.button(false, false, emit);
            }
            self.move_to(self.in_picture(middle), false, emit);
            self.state = State::Scrolling { last: middle.1 };
            return;
        };
        // Fingers moving down show earlier lines, as a wheel turned away.
        let steps = (middle.1 - last) / WHEEL_STEP;
        if steps != 0 {
            emit(MouseEvent {
                wheel: steps as i16,
                ..MouseEvent::EMPTY
            });
            self.state = State::Scrolling {
                last: last + steps * WHEEL_STEP,
            };
        }
    }

    fn move_to(&mut self, (x, y): (i32, i32), left: bool, emit: &mut impl FnMut(MouseEvent)) {
        emit(MouseEvent {
            dx: (x - self.x) as i16,
            // Upward is positive.
            dy: (self.y - y) as i16,
            left,
            ..MouseEvent::EMPTY
        });
        (self.x, self.y) = (x, y);
    }

    fn button(&mut self, left: bool, right: bool, emit: &mut impl FnMut(MouseEvent)) {
        emit(MouseEvent {
            left,
            right,
            ..MouseEvent::EMPTY
        });
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    fn doubled() -> Pointer {
        Pointer::new(Viewport::new(1280, 800).unwrap())
    }

    fn finger(id: u8, x: u16, y: u16) -> Finger {
        Finger { id, x, y }
    }

    /// (dx, dy, left, right, wheel) of each event.
    fn feed(pointer: &mut Pointer, fingers: &[Finger], now: u64) -> Vec<(i16, i16, bool, bool, i16)> {
        let mut events = Vec::new();
        pointer.update(fingers, now, &mut |e| {
            events.push((e.dx, e.dy, e.left, e.right, e.wheel))
        });
        events
    }

    const NONE: (i16, i16, bool, bool, i16) = (0, 0, false, false, 0);

    #[test]
    fn a_tap_clicks_where_the_finger_is() {
        let mut pointer = doubled();
        let moved = feed(&mut pointer, &[finger(0, 200, 100)], 0);
        assert_eq!(moved, [(-540, 350, false, false, 0)]);
        assert_eq!(
            feed(&mut pointer, &[], 100),
            [(0, 0, true, false, 0), NONE]
        );
        assert!(pointer.is_idle());
    }

    #[test]
    fn a_moving_finger_drags_and_a_resting_one_clicks_right() {
        let mut pointer = doubled();
        feed(&mut pointer, &[finger(0, 1280, 800)], 0);
        assert!(feed(&mut pointer, &[finger(0, 1290, 800)], 20).is_empty());
        assert_eq!(
            feed(&mut pointer, &[finger(0, 1340, 800)], 40),
            [(0, 0, true, false, 0), (30, 0, true, false, 0)]
        );
        assert_eq!(feed(&mut pointer, &[], 60), [NONE]);

        feed(&mut pointer, &[finger(1, 1340, 800)], 100);
        assert_eq!(
            feed(&mut pointer, &[finger(1, 1340, 800)], 800),
            [(0, 0, false, true, 0), NONE]
        );
        assert!(feed(&mut pointer, &[], 900).is_empty());
    }

    #[test]
    fn two_fingers_turn_the_wheel() {
        let mut pointer = doubled();
        let two = |y| [finger(0, 1000, y), finger(1, 1200, y)];
        feed(&mut pointer, &two(400), 0);
        assert_eq!(feed(&mut pointer, &two(500), 20), [(0, 0, false, false, 2)]);
        assert!(feed(&mut pointer, &[finger(0, 1000, 500)], 40).is_empty());
        assert!(feed(&mut pointer, &[], 60).is_empty());
        assert!(pointer.is_idle());
    }
}
