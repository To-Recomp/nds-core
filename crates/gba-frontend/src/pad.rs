//! Gamepad input (gilrs: evdev on Linux, XInput/WGI on Windows, IOKit on macOS).
//!
//! Positions of the GBA buttons on an Xbox-style pad: right button = A, bottom = B, shoulders = L/R,
//! Start/Select as labelled; D-pad and left stick = D-pad.
use gba::key::*;
use gilrs::{Axis, Button, EventType, Gilrs};

/// Stick travel (of 1.0) beyond which the stick counts as a D-pad direction.
const STICK_DEADZONE: f32 = 0.5;

pub fn map_button(b: Button) -> u16 {
    match b {
        Button::East => A,
        Button::South => B,
        Button::LeftTrigger => L,
        Button::RightTrigger => R,
        Button::Start => START,
        Button::Select => SELECT,
        Button::DPadUp => UP,
        Button::DPadDown => DOWN,
        Button::DPadLeft => LEFT,
        Button::DPadRight => RIGHT,
        _ => 0,
    }
}

/// D-pad bits for a stick (or hat) position; y is positive up.
pub fn stick_keys(x: f32, y: f32) -> u16 {
    let mut k = 0;
    if x <= -STICK_DEADZONE {
        k |= LEFT;
    }
    if x >= STICK_DEADZONE {
        k |= RIGHT;
    }
    if y <= -STICK_DEADZONE {
        k |= DOWN;
    }
    if y >= STICK_DEADZONE {
        k |= UP;
    }
    k
}

const BUTTONS: [Button; 10] = [
    Button::East,
    Button::South,
    Button::LeftTrigger,
    Button::RightTrigger,
    Button::Start,
    Button::Select,
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
];

pub struct Gamepad {
    gilrs: Gilrs,
}

impl Gamepad {
    /// None (with a message on stderr) if the platform's input backend cannot start.
    pub fn new() -> Option<Gamepad> {
        match Gilrs::new() {
            Ok(g) => {
                for (_, p) in g.gamepads() {
                    eprintln!("gamepad: {}", p.name());
                }
                Some(Gamepad { gilrs: g })
            }
            Err(e) => {
                eprintln!("gamepad support disabled: {e}");
                None
            }
        }
    }

    /// Key mask of all connected pads (OR). Call once per frame.
    pub fn poll(&mut self) -> u16 {
        while let Some(ev) = self.gilrs.next_event() {
            match ev.event {
                EventType::Connected => {
                    eprintln!("gamepad connected: {}", self.gilrs.gamepad(ev.id).name())
                }
                EventType::Disconnected => eprintln!("gamepad disconnected"),
                _ => {}
            }
        }
        let mut keys = 0;
        for (_, p) in self.gilrs.gamepads().filter(|(_, p)| p.is_connected()) {
            for b in BUTTONS {
                if p.is_pressed(b) {
                    keys |= map_button(b);
                }
            }
            let ax = |a| p.axis_data(a).map_or(0.0, |d| d.value());
            keys |= stick_keys(ax(Axis::LeftStickX), ax(Axis::LeftStickY));
            keys |= stick_keys(ax(Axis::DPadX), ax(Axis::DPadY));
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_follow_physical_positions() {
        assert_eq!(map_button(Button::East), A);
        assert_eq!(map_button(Button::South), B);
        assert_eq!(map_button(Button::LeftTrigger), L);
        assert_eq!(map_button(Button::RightTrigger), R);
        assert_eq!(map_button(Button::West), 0);
        for b in BUTTONS {
            assert_ne!(map_button(b), 0);
        }
    }

    #[test]
    fn stick_needs_half_travel_and_allows_diagonals() {
        assert_eq!(stick_keys(0.3, -0.4), 0);
        assert_eq!(stick_keys(-0.9, 0.0), LEFT);
        assert_eq!(stick_keys(0.0, 1.0), UP);
        assert_eq!(stick_keys(0.7, -0.7), RIGHT | DOWN);
    }
}
