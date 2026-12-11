//! Gamepad support: DS buttons, a stylus emulated with the sticks, and a "blow" button for the mic.
//!
//! Layout (Xbox-style pad, DS buttons by physical position like on the handheld):
//! - right face button = A, bottom = B, top = X, left = Y; D-pad = D-pad; LB/RB = L/R;
//!   Start/Select (Back) = Start/Select.
//! - left stick = "walk": a virtual pen near the screen centre, in the stick's direction (Link
//!   walks towards the pen; further from the centre = faster).
//! - right stick = free cursor on the touch screen; RT (or R3) = pen down at the cursor.
//! - LT = blow into the microphone; L3 = spin attack (draws a circle around the cursor, or around
//!   the screen centre when the cursor is idle).
//!
//! [`PadMapper`] is pure (no pad library), so it is unit-tested; [`Gamepad`] feeds it from `gilrs`.
use crate::input::{KEY_A, KEY_B, KEY_DOWN, KEY_L, KEY_LEFT, KEY_R, KEY_RIGHT, KEY_SELECT};
use crate::input::{KEY_START, KEY_UP, KEY_X, KEY_Y};

/// Stick dead zone (radial) for the walk stick and the cursor stick.
const WALK_DEADZONE: f32 = 0.30;
const CURSOR_DEADZONE: f32 = 0.20;
/// Walk pen distance from the screen centre: barely tilted .. fully tilted (pixels).
const WALK_MIN_R: f32 = 24.0;
const WALK_MAX_R: f32 = 80.0;
/// Cursor speed at full tilt, in pixels per frame; the response is `tilt^CURSOR_EXPONENT` so
/// small tilts stay precise while a full tilt crosses the screen in about half a second.
const CURSOR_SPEED: f32 = 9.0;
const CURSOR_EXPONENT: f32 = 1.5;
/// Spin attack gesture: a circle of this radius (pixels), drawn in `SPIN_FRAMES` frames over
/// `SPIN_TURNS` turns (a bit more than one so the game sees the loop close).
const SPIN_RADIUS: f32 = 36.0;
const SPIN_FRAMES: u32 = 24;
const SPIN_TURNS: f32 = 1.15;
/// Games sample the touch screen every few frames and ignore shorter pen-downs.
const PEN_MIN_FRAMES: u32 = 8;
/// The cursor overlay stays visible this many frames after the last use.
const CURSOR_VISIBLE_FRAMES: u32 = 180;
const CENTER: (f32, f32) = (128.0, 96.0);

/// Raw pad state for one frame. Sticks are -1..1 with y pointing up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadInput {
    /// Already mapped to DS key bits.
    pub keys: u16,
    pub walk: (f32, f32),
    pub cursor: (f32, f32),
    pub pen: bool,
    pub blow: bool,
    /// Draw the spin-attack circle (edge-triggered).
    pub spin: bool,
}

/// What to feed the machine this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadOutput {
    pub keys: u16,
    pub touch: Option<(u8, u8)>,
    pub blow: bool,
    /// Cursor position to draw on the touch screen, if it was used recently.
    pub cursor: Option<(u8, u8)>,
}

pub struct PadMapper {
    cursor: (f32, f32),
    /// Frames the pen must still stay down (minimum tap duration).
    hold: u32,
    latched: Option<(u8, u8)>,
    was_down: bool,
    visible: u32,
    /// Spin gesture progress (frame index) while it is being drawn.
    spin: Option<u32>,
    spin_center: (f32, f32),
    spin_was_down: bool,
}

impl Default for PadMapper {
    fn default() -> Self {
        PadMapper {
            cursor: CENTER,
            hold: 0,
            latched: None,
            was_down: false,
            visible: 0,
            spin: None,
            spin_center: CENTER,
            spin_was_down: false,
        }
    }
}

/// Radial dead zone: returns the direction (unit) and the rescaled magnitude 0..1, or `None`.
fn radial(v: (f32, f32), dz: f32) -> Option<((f32, f32), f32)> {
    let m = (v.0 * v.0 + v.1 * v.1).sqrt();
    if m <= dz {
        return None;
    }
    Some(((v.0 / m, v.1 / m), ((m - dz) / (1.0 - dz)).min(1.0)))
}

fn px(x: f32, y: f32) -> (u8, u8) {
    (x.round().clamp(0.0, 255.0) as u8, y.round().clamp(0.0, 191.0) as u8)
}

impl PadMapper {
    pub fn frame(&mut self, i: &PadInput) -> PadOutput {
        let mut cursor_used = i.pen;
        if let Some((d, m)) = radial(i.cursor, CURSOR_DEADZONE) {
            let s = CURSOR_SPEED * m.powf(CURSOR_EXPONENT);
            self.cursor.0 = (self.cursor.0 + d.0 * s).clamp(0.0, 255.0);
            self.cursor.1 = (self.cursor.1 - d.1 * s).clamp(0.0, 191.0);
            cursor_used = true;
        }
        if cursor_used {
            self.visible = CURSOR_VISIBLE_FRAMES;
        } else {
            self.visible = self.visible.saturating_sub(1);
        }

        // Spin-attack gesture: a quick circle drawn around the cursor (or the screen centre when
        // the cursor is not in use), started by pressing the spin button.
        if i.spin && !self.spin_was_down {
            self.spin = Some(0);
            self.spin_center = if self.visible > 0 { self.cursor } else { CENTER };
        }
        self.spin_was_down = i.spin;
        let spin_pt = self.spin.map(|k| {
            let a = std::f32::consts::TAU * SPIN_TURNS * k as f32 / SPIN_FRAMES as f32;
            px(self.spin_center.0 + SPIN_RADIUS * a.sin(), self.spin_center.1 - SPIN_RADIUS * a.cos())
        });
        if let Some(k) = self.spin {
            self.spin = (k + 1 < SPIN_FRAMES).then_some(k + 1);
        }

        let target = if spin_pt.is_some() {
            spin_pt
        } else if i.pen {
            Some(px(self.cursor.0, self.cursor.1))
        } else {
            radial(i.walk, WALK_DEADZONE).map(|(d, m)| {
                let r = WALK_MIN_R + (WALK_MAX_R - WALK_MIN_R) * m;
                px(CENTER.0 + d.0 * r, CENTER.1 - d.1 * r)
            })
        };
        let touch = match target {
            Some(t) => {
                if !self.was_down {
                    self.hold = PEN_MIN_FRAMES;
                }
                self.hold = self.hold.saturating_sub(1);
                self.latched = Some(t);
                Some(t)
            }
            None if self.hold > 0 => {
                self.hold -= 1;
                self.latched
            }
            None => None,
        };
        self.was_down = target.is_some();
        PadOutput {
            keys: i.keys,
            touch,
            blow: i.blow,
            cursor: (self.visible > 0).then(|| px(self.cursor.0, self.cursor.1)),
        }
    }
}

/// `gilrs`-backed pad reader. Works without a pad (and hot-plugs).
pub struct Gamepad {
    gilrs: Option<gilrs::Gilrs>,
    mapper: PadMapper,
}

impl Gamepad {
    pub fn new() -> Gamepad {
        let gilrs = match gilrs::Gilrs::new() {
            Ok(g) => {
                for (_, p) in g.gamepads() {
                    eprintln!("gamepad: {}", p.name());
                }
                Some(g)
            }
            Err(e) => {
                eprintln!("gamepad support disabled: {e}");
                None
            }
        };
        Gamepad { gilrs, mapper: PadMapper::default() }
    }

    /// Drain pad events and compute this frame's output (all connected pads are merged).
    pub fn poll(&mut self) -> PadOutput {
        use gilrs::{Axis, Button, EventType};
        let Some(g) = self.gilrs.as_mut() else { return PadOutput::default() };
        while let Some(ev) = g.next_event() {
            match ev.event {
                EventType::Connected => {
                    eprintln!("gamepad connected: {}", g.gamepad(ev.id).name());
                }
                EventType::Disconnected => eprintln!("gamepad disconnected"),
                _ => {}
            }
        }
        let mut i = PadInput::default();
        for (_, p) in g.gamepads().filter(|(_, p)| p.is_connected()) {
            let map = [
                (Button::East, KEY_A),
                (Button::South, KEY_B),
                (Button::North, KEY_X),
                (Button::West, KEY_Y),
                (Button::DPadUp, KEY_UP),
                (Button::DPadDown, KEY_DOWN),
                (Button::DPadLeft, KEY_LEFT),
                (Button::DPadRight, KEY_RIGHT),
                (Button::LeftTrigger, KEY_L),
                (Button::RightTrigger, KEY_R),
                (Button::Start, KEY_START),
                (Button::Select, KEY_SELECT),
            ];
            for (b, k) in map {
                if p.is_pressed(b) {
                    i.keys |= k;
                }
            }
            let ax = |a| p.value(a);
            let (wx, wy) = (ax(Axis::LeftStickX), ax(Axis::LeftStickY));
            if wx * wx + wy * wy > i.walk.0 * i.walk.0 + i.walk.1 * i.walk.1 {
                i.walk = (wx, wy);
            }
            let (cx, cy) = (ax(Axis::RightStickX), ax(Axis::RightStickY));
            if cx * cx + cy * cy > i.cursor.0 * i.cursor.0 + i.cursor.1 * i.cursor.1 {
                i.cursor = (cx, cy);
            }
            i.pen |= p.is_pressed(Button::RightTrigger2) || p.is_pressed(Button::RightThumb);
            i.blow |= p.is_pressed(Button::LeftTrigger2);
            i.spin |= p.is_pressed(Button::LeftThumb);
        }
        self.mapper.frame(&i)
    }
}

impl Default for Gamepad {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(m: &mut PadMapper, i: PadInput, n: usize) -> PadOutput {
        let mut o = PadOutput::default();
        for _ in 0..n {
            o = m.frame(&i);
        }
        o
    }

    #[test]
    fn neutral_pad_does_nothing() {
        let o = PadMapper::default().frame(&PadInput::default());
        assert_eq!(o, PadOutput::default());
    }

    #[test]
    fn buttons_and_blow_pass_through() {
        let i = PadInput { keys: KEY_A | KEY_START, blow: true, ..Default::default() };
        let o = PadMapper::default().frame(&i);
        assert_eq!((o.keys, o.blow, o.touch), (KEY_A | KEY_START, true, None));
    }

    #[test]
    fn walk_stick_places_the_pen_in_its_direction() {
        let mut m = PadMapper::default();
        // Full right: pen right of the centre at the maximum radius; y stays on the centre row.
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, 1);
        assert_eq!(o.touch, Some((208, 96)));
        // Full up (stick y positive) is towards the top of the screen.
        let o = run(&mut m, PadInput { walk: (0.0, 1.0), ..Default::default() }, 1);
        assert_eq!(o.touch, Some((128, 16)));
        // A barely tilted stick is inside the dead zone.
        let o = run(&mut m, PadInput { walk: (0.2, 0.1), ..Default::default() }, 10);
        assert_eq!(o.touch, None);
    }

    #[test]
    fn tilt_scales_the_walk_distance() {
        let mut m = PadMapper::default();
        let near = run(&mut m, PadInput { walk: (0.4, 0.0), ..Default::default() }, 1).touch.unwrap();
        let far = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, 1).touch.unwrap();
        assert!(near.0 > 128 + 20 && near.0 < far.0, "{near:?} {far:?}");
    }

    #[test]
    fn spin_draws_a_closed_circle_around_the_cursor() {
        let mut m = PadMapper::default();
        run(&mut m, PadInput { cursor: (1.0, 0.0), ..Default::default() }, 5);
        let c = m.cursor;
        let mut pts = Vec::new();
        for _ in 0..SPIN_FRAMES {
            let o = m.frame(&PadInput { spin: true, ..Default::default() });
            pts.push(o.touch.expect("the pen stays down during the whole gesture"));
        }
        for &(x, y) in &pts {
            let d = ((x as f32 - c.0).powi(2) + (y as f32 - c.1).powi(2)).sqrt();
            assert!((d - SPIN_RADIUS).abs() < 1.5, "({x},{y}) is {d} from the centre");
        }
        // It covers all four sides and comes back past its start point.
        assert!(pts.iter().any(|p| p.0 as f32 > c.0 + 30.0));
        assert!(pts.iter().any(|p| (p.0 as f32) < c.0 - 30.0));
        assert!(pts.iter().any(|p| p.1 as f32 > c.1 + 30.0));
        assert!(pts.iter().any(|p| (p.1 as f32) < c.1 - 30.0));
        let (first, last) = (pts[0], *pts.last().unwrap());
        let gap = ((first.0 as f32 - last.0 as f32).powi(2) + (first.1 as f32 - last.1 as f32).powi(2)).sqrt();
        assert!(gap < 25.0, "loop not closed: {gap}");
        // Holding the button does not draw a second circle.
        assert_eq!(m.frame(&PadInput { spin: true, ..Default::default() }).touch, None);
    }

    #[test]
    fn spin_uses_the_screen_centre_when_the_cursor_is_idle() {
        let mut m = PadMapper::default();
        let o = m.frame(&PadInput { spin: true, ..Default::default() });
        // First point is straight above the centre.
        assert_eq!(o.touch, Some((128, (96.0 - SPIN_RADIUS) as u8)));
    }

    #[test]
    fn full_tilt_crosses_the_screen_quickly() {
        let mut m = PadMapper::default();
        run(&mut m, PadInput { cursor: (1.0, 0.0), ..Default::default() }, 15);
        let o = run(&mut m, PadInput { pen: true, ..Default::default() }, 1);
        assert_eq!(o.touch.map(|t| t.0), Some(255));
    }

    #[test]
    fn cursor_moves_clamps_and_pen_uses_it() {
        let mut m = PadMapper::default();
        // Push the cursor far right and down: it clamps at the screen corner.
        run(&mut m, PadInput { cursor: (1.0, -1.0), ..Default::default() }, 200);
        let o = run(&mut m, PadInput { pen: true, ..Default::default() }, 1);
        assert_eq!(o.touch, Some((255, 191)));
        assert_eq!(o.cursor, Some((255, 191)));
    }

    #[test]
    fn pen_press_lasts_at_least_the_minimum_tap() {
        let mut m = PadMapper::default();
        let down = m.frame(&PadInput { pen: true, ..Default::default() });
        assert!(down.touch.is_some());
        let mut frames = 1;
        while m.frame(&PadInput::default()).touch.is_some() {
            frames += 1;
            assert!(frames < 100);
        }
        assert_eq!(frames, PEN_MIN_FRAMES as usize);
        // A long press is not extended past its release.
        run(&mut m, PadInput { pen: true, ..Default::default() }, 20);
        assert_eq!(m.frame(&PadInput::default()).touch, None);
    }

    #[test]
    fn cursor_overlay_hides_after_a_while() {
        let mut m = PadMapper::default();
        assert!(run(&mut m, PadInput { cursor: (1.0, 0.0), ..Default::default() }, 1).cursor.is_some());
        let o = run(&mut m, PadInput::default(), CURSOR_VISIBLE_FRAMES as usize + 1);
        assert_eq!(o.cursor, None);
    }
}
