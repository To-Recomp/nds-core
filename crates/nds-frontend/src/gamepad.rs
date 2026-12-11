//! Gamepad support: DS buttons, a stylus emulated with sticks and gestures, a mic "blow" button.
//!
//! Layout (Xbox-style pad; face buttons are mapped by physical position like the DS ones and are
//! NOT forwarded as DS keys: they only trigger gestures / menu actions; the games map A to the
//! map swap and similar):
//! - gameplay (3D world on the touch screen): left stick = "walk", a virtual pen near the screen
//!   centre in the stick's direction (Link walks towards the pen; further out = faster). A = vertical
//!   slash, B = horizontal slash (both centred a little in front of Link, in the direction he last
//!   walked), X = spin attack (circle around Link), Y = tap the game's Menu button.
//! - menus (touch screen without the 3D world, hotspots known): left stick or D-pad move the focus
//!   from button to button, A clicks the focused button, B clicks the "back" button, Y taps Menu.
//! - right stick = free cursor on the touch screen; RT or RB = pen down at the cursor (always available).
//! - L3 = toggle cursor mode (left stick moves the cursor, A clicks at it); LT = blow into the microphone.
//! - D-pad, Start, Select and LB (DS L) are forwarded as DS keys.
//!
//! Before any stroke that would start while the pen is down the pen is released for a few frames
//! (the games see a new stroke, not one continuous drag). [`PadMapper`] is pure (no pad library),
//! so it is unit-tested; [`Gamepad`] feeds it from `gilrs`.
use crate::input::{KEY_A, KEY_B, KEY_DOWN, KEY_L, KEY_LEFT, KEY_RIGHT, KEY_SELECT};
use crate::input::{KEY_START, KEY_UP};
use crate::focus::{stick_dir, Dir, FocusNav};
use crate::hotspot::Hotspot;

/// Slash strokes are centred this far in front of Link (towards his facing direction).
const SLASH_FRONT: f32 = 30.0;
/// Frames the pen is released before a new stroke / change of pen source (games poll every 2-4 frames).
const PEN_GAP: u32 = 4;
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
/// Slash gesture: a straight stroke of `2 * SLASH_HALF` pixels drawn in `SLASH_FRAMES` frames.
const SLASH_HALF: f32 = 40.0;
/// A change of screen context must last this many frames before it is taken into account.
const CONTEXT_DEBOUNCE_FRAMES: u32 = 10;
const SLASH_FRAMES: u32 = 8;
/// Games sample the touch screen every few frames and ignore shorter pen-downs.
const PEN_MIN_FRAMES: u32 = 8;
/// The cursor overlay stays visible this many frames after the last use.
const CURSOR_VISIBLE_FRAMES: u32 = 180;
const CENTER: (f32, f32) = (128.0, 96.0);

/// Per-game positions on the touch screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadProfile {
    /// The game's Menu button (tapped by the left face button).
    pub menu: (u8, u8),
}

impl Default for PadProfile {
    fn default() -> Self {
        PadProfile { menu: (10, 184) }
    }
}

/// Raw pad state for one frame. Sticks are -1..1 with y pointing up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadInput {
    /// Already mapped to DS key bits.
    pub keys: u16,
    pub walk: (f32, f32),
    pub cursor: (f32, f32),
    pub pen: bool,
    pub blow: bool,
    /// Gesture buttons (edge-triggered): vertical slash, horizontal slash, spin, menu.
    pub slash_v: bool,
    pub slash_h: bool,
    pub spin: bool,
    pub menu: bool,
    /// Toggle cursor mode for the left stick (edge-triggered).
    pub toggle: bool,
    /// The touch screen does not show the 3D world (menus, file select, ...).
    pub menu_screen: bool,
}

/// What to feed the machine this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadOutput {
    pub keys: u16,
    pub touch: Option<(u8, u8)>,
    pub blow: bool,
    /// Cursor position to draw on the touch screen, if it was used recently.
    pub cursor: Option<(u8, u8)>,
    /// Menu focus (the hotspot A will click) to outline on the touch screen, when navigating by focus.
    pub focus: Option<Hotspot>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Gesture {
    SlashV,
    SlashH,
    Spin,
    Menu,
    Click,
}

impl Gesture {
    fn frames(self) -> u32 {
        match self {
            Gesture::Spin => SPIN_FRAMES,
            Gesture::SlashV | Gesture::SlashH | Gesture::Menu | Gesture::Click => SLASH_FRAMES,
        }
    }
}

pub struct PadMapper {
    profile: PadProfile,
    cursor: (f32, f32),
    /// Frames the pen must still stay down (minimum tap duration).
    hold: u32,
    latched: Option<(u8, u8)>,
    was_down: bool,
    visible: u32,
    /// Gesture being drawn: (kind, frame index, centre).
    gesture: Option<(Gesture, u32, (f32, f32))>,
    /// Previous state of the edge-triggered buttons: slash_v, slash_h, spin, menu, toggle.
    prev: [bool; 5],
    /// Cursor mode forced on with L3 (otherwise it follows the menu context).
    forced: bool,
    /// The touch screen shows a menu (debounced `menu_screen`): left stick = cursor, A = click.
    menu_ctx: bool,
    ctx_frames: u32,
    /// Clickable rectangles of the touch screen (from the game); non-empty = focus navigation.
    hotspots: Vec<Hotspot>,
    nav: FocusNav,
    /// Gesture waiting for its pen-up gap, with its centre.
    pending: Option<(Gesture, (f32, f32))>,
    /// Forced pen-up frames still to come before the next stroke starts.
    gap: u32,
    /// The pen was down in the last output.
    out_down: bool,
    /// What drove the pen last frame: 0 none, 1 gesture, 2 cursor pen, 3 walk.
    src: u8,
    /// Direction Link faces (unit, screen coordinates, y down; 8 directions): last significant walk stick direction.
    facing: (f32, f32),
}

impl Default for PadMapper {
    fn default() -> Self {
        PadMapper::new(PadProfile::default())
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

fn len2(v: (f32, f32)) -> f32 {
    v.0 * v.0 + v.1 * v.1
}

impl PadMapper {
    pub fn new(profile: PadProfile) -> Self {
        PadMapper {
            profile,
            cursor: CENTER,
            hold: 0,
            latched: None,
            was_down: false,
            visible: 0,
            gesture: None,
            prev: [false; 5],
            forced: false,
            menu_ctx: false,
            ctx_frames: 0,
            hotspots: Vec::new(),
            nav: FocusNav::new(),
            pending: None,
            gap: 0,
            out_down: false,
            src: 0,
            facing: (0.0, 1.0),
        }
    }

    /// Where a stroke is centred: the cursor when it is in use; else the slashes a little in front of
    /// Link (in his facing direction, so they cross the spot where an enemy in front would be) and
    /// everything else on Link (screen centre).
    fn gesture_centre(&self, g: Gesture) -> (f32, f32) {
        if self.visible > 0 {
            return self.cursor;
        }
        match g {
            Gesture::SlashV | Gesture::SlashH => (CENTER.0 + self.facing.0 * SLASH_FRONT, CENTER.1 + self.facing.1 * SLASH_FRONT),
            _ => CENTER,
        }
    }

    /// Point of gesture `g` at frame `k` around `c`.
    fn gesture_point(&self, g: Gesture, k: u32, c: (f32, f32)) -> (u8, u8) {
        let t = k as f32 / (g.frames() - 1) as f32 * 2.0 - 1.0; // -1 .. 1 along a stroke
        match g {
            Gesture::SlashV => px(c.0, c.1 + SLASH_HALF * t),
            Gesture::SlashH => px(c.0 + SLASH_HALF * t, c.1),
            Gesture::Menu => self.profile.menu,
            Gesture::Click => px(c.0, c.1),
            Gesture::Spin => {
                let a = std::f32::consts::TAU * SPIN_TURNS * k as f32 / SPIN_FRAMES as f32;
                px(c.0 + SPIN_RADIUS * a.sin(), c.1 - SPIN_RADIUS * a.cos())
            }
        }
    }

    pub fn frame(&mut self, i: &PadInput) -> PadOutput {
        let now = [i.slash_v, i.slash_h, i.spin, i.menu, i.toggle];
        let pressed = |n: usize| now[n] && !self.prev[n];
        let (p_v, p_h, p_spin, p_menu, p_toggle) =
            (pressed(0), pressed(1), pressed(2), pressed(3), pressed(4));
        self.prev = now;

        // Menu context: the touch screen has stopped showing the 3D world (debounced).
        if i.menu_screen != self.menu_ctx {
            self.ctx_frames += 1;
            if self.ctx_frames >= CONTEXT_DEBOUNCE_FRAMES {
                self.menu_ctx = i.menu_screen;
                self.ctx_frames = 0;
            }
        } else {
            self.ctx_frames = 0;
        }
        if p_toggle {
            self.forced = !self.forced;
        }
        // Menu navigation: with hotspots the left stick / D-pad move a focus from button to button
        // (A clicks it, B clicks the back button); without hotspots, or after L3, the left stick
        // moves the free cursor instead. The right stick + RT cursor always works.
        let cursor_mode = self.forced || self.menu_ctx;
        // Link's facing: the last significant walk direction (not while the stick drives a cursor).
        if !cursor_mode {
            if let Some((d, m)) = radial(i.walk, WALK_DEADZONE) {
                if m > 0.3 {
                    self.facing = quantise8((d.0, -d.1));
                }
            }
        }
        let nav_active = self.menu_ctx && !self.forced && !self.hotspots.is_empty();
        if nav_active {
            self.nav.update(&self.hotspots, dpad_dir(i.keys).or_else(|| stick_dir(i.walk)));
        } else {
            self.nav.reset();
        }
        let left_cursor = cursor_mode && !nav_active;
        let cursor_stick = if left_cursor && len2(i.walk) > len2(i.cursor) { i.walk } else { i.cursor };
        let mut cursor_used = i.pen;
        if let Some((d, m)) = radial(cursor_stick, CURSOR_DEADZONE) {
            let s = CURSOR_SPEED * m.powf(CURSOR_EXPONENT);
            self.cursor.0 = (self.cursor.0 + d.0 * s).clamp(0.0, 255.0);
            self.cursor.1 = (self.cursor.1 - d.1 * s).clamp(0.0, 191.0);
            cursor_used = true;
        }
        if cursor_used || left_cursor {
            self.visible = CURSOR_VISIBLE_FRAMES;
        } else if nav_active {
            // Focus navigation: the crosshair only shows while the free cursor is actually used.
            self.visible = 0;
        } else {
            self.visible = self.visible.saturating_sub(1);
        }

        // Pen-up gap: a stroke that starts while the pen is down would be one continuous drag for the
        // game, so the pen is first released for PEN_GAP frames.
        let mut up = false;
        if self.gap > 0 {
            self.gap -= 1;
            up = true;
        }
        // Start a gesture (the last pressed button wins). In a menu, A clicks (the focused button, else
        // at the cursor) and B clicks the back button; the attack gestures are disabled.
        let mut click_at: Option<(f32, f32)> = None;
        let started = if p_menu {
            Some(Gesture::Menu)
        } else if nav_active {
            let target = if p_v {
                self.nav.focused()
            } else if p_h {
                self.hotspots.iter().find(|h| h.back).copied()
            } else {
                None
            };
            click_at = target.map(|h| (h.center().0 as f32, h.center().1 as f32));
            click_at.map(|_| Gesture::Click)
        } else if self.menu_ctx {
            p_v.then_some(Gesture::Click)
        } else if p_spin {
            Some(Gesture::Spin)
        } else if p_h {
            Some(Gesture::SlashH)
        } else if p_v {
            Some(Gesture::SlashV)
        } else {
            None
        };
        if let Some(g) = started {
            let c = click_at.unwrap_or_else(|| self.gesture_centre(g));
            self.pending = Some((g, c));
            if click_at.is_some() {
                // The free cursor continues from the clicked button.
                self.cursor = c;
            }
            if g == Gesture::Menu {
                // Leave the cursor on the Menu button so a menu that opens can be navigated.
                self.cursor = (self.profile.menu.0 as f32, self.profile.menu.1 as f32);
                if !nav_active {
                    self.visible = CURSOR_VISIBLE_FRAMES;
                }
            }
            if self.out_down && !up {
                self.gap = PEN_GAP - 1;
                up = true;
                self.gesture = None;
            }
        }
        if !up {
            if let Some((g, c)) = self.pending.take() {
                self.gesture = Some((g, 0, c));
            }
        }
        let gesture_pt = if up { None } else { self.gesture.map(|(g, k, c)| self.gesture_point(g, k, c)) };
        if let (false, Some((g, k, c))) = (up, self.gesture) {
            self.gesture = (k + 1 < g.frames()).then_some((g, k + 1, c));
        }

        let (mut target, src) = if gesture_pt.is_some() {
            (gesture_pt, 1)
        } else if i.pen {
            (Some(px(self.cursor.0, self.cursor.1)), 2)
        } else if cursor_mode {
            (None, 0)
        } else {
            let w = radial(i.walk, WALK_DEADZONE).map(|(d, m)| {
                let r = WALK_MIN_R + (WALK_MAX_R - WALK_MIN_R) * m;
                px(CENTER.0 + d.0 * r, CENTER.1 - d.1 * r)
            });
            (w, if w.is_some() { 3 } else { 0 })
        };
        // Stroke -> walk and pen -> walk (a stroke after a walk is handled above) also need the pen up
        // in between, else the game sees one continuous drag.
        if !up && src != 0 && self.src != 0 && src != self.src && self.out_down {
            self.gap = PEN_GAP - 1;
            up = true;
        }
        if up {
            target = None;
        }
        self.src = if up { 0 } else { src };
        let touch = if up {
            self.hold = 0;
            None
        } else {
            match target {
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
            }
        };
        self.was_down = target.is_some();
        self.out_down = touch.is_some();
        // While the focus drives the menu the DS D-pad is not forwarded: the pen click does the job
        // (a game that also reads the keys would react twice).
        let nav_keys = KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT | KEY_A | KEY_B;
        PadOutput {
            keys: if nav_active { i.keys & !nav_keys } else { i.keys },
            touch,
            blow: i.blow,
            cursor: (self.visible > 0).then(|| px(self.cursor.0, self.cursor.1)),
            focus: if nav_active { self.nav.focused() } else { None },
        }
    }
}

/// Nearest of the 8 directions of `v` (unit vector, y down).
fn quantise8(v: (f32, f32)) -> (f32, f32) {
    let a = (v.1.atan2(v.0) / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
    (a.cos(), a.sin())
}

fn dpad_dir(keys: u16) -> Option<Dir> {
    [(KEY_UP, Dir::Up), (KEY_DOWN, Dir::Down), (KEY_LEFT, Dir::Left), (KEY_RIGHT, Dir::Right)]
        .into_iter()
        .find(|&(k, _)| keys & k != 0)
        .map(|(_, d)| d)
}

impl PadMapper {
    /// Clickable rectangles of the touch screen right now (empty = none known: free cursor only).
    pub fn set_hotspots(&mut self, spots: &[Hotspot]) {
        if self.hotspots != spots {
            self.hotspots.clear();
            self.hotspots.extend_from_slice(spots);
        }
    }
}

impl Gamepad {
    /// See [`PadMapper::set_hotspots`].
    pub fn set_hotspots(&mut self, spots: &[Hotspot]) {
        self.mapper.set_hotspots(spots);
    }
}

/// `gilrs`-backed pad reader. Works without a pad (and hot-plugs).
pub struct Gamepad {
    gilrs: Option<gilrs::Gilrs>,
    mapper: PadMapper,
}

impl Gamepad {
    pub fn new(profile: PadProfile) -> Gamepad {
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
        Gamepad { gilrs, mapper: PadMapper::new(profile) }
    }

    /// Drain pad events and compute this frame's output (all connected pads are merged).
    pub fn poll(&mut self, menu_screen: bool) -> PadOutput {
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
                (Button::DPadUp, KEY_UP),
                (Button::DPadDown, KEY_DOWN),
                (Button::DPadLeft, KEY_LEFT),
                (Button::DPadRight, KEY_RIGHT),
                (Button::LeftTrigger, KEY_L),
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
            if len2((wx, wy)) > len2(i.walk) {
                i.walk = (wx, wy);
            }
            let (cx, cy) = (ax(Axis::RightStickX), ax(Axis::RightStickY));
            if len2((cx, cy)) > len2(i.cursor) {
                i.cursor = (cx, cy);
            }
            i.pen |= p.is_pressed(Button::RightTrigger2) || p.is_pressed(Button::RightTrigger);
            i.blow |= p.is_pressed(Button::LeftTrigger2);
            i.slash_v |= p.is_pressed(Button::East);
            i.slash_h |= p.is_pressed(Button::South);
            i.spin |= p.is_pressed(Button::North);
            i.menu |= p.is_pressed(Button::West);
            i.toggle |= p.is_pressed(Button::LeftThumb);
        }
        i.menu_screen = menu_screen;
        self.mapper.frame(&i)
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

    /// Press a gesture button for one frame, then release it, collecting the pen path.
    fn draw(m: &mut PadMapper, press: PadInput) -> Vec<(u8, u8)> {
        let mut pts = vec![m.frame(&press).touch.expect("pen down on the press frame")];
        for _ in 1..40 {
            match m.frame(&PadInput::default()).touch {
                Some(p) => pts.push(p),
                None => break,
            }
        }
        pts
    }

    fn dist(a: (u8, u8), c: (f32, f32)) -> f32 {
        ((a.0 as f32 - c.0).powi(2) + (a.1 as f32 - c.1).powi(2)).sqrt()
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

    #[test]
    fn vertical_slash_is_a_downward_stroke_in_front_of_link() {
        // Link faces down by default: the stroke is centred SLASH_FRONT below the screen centre.
        let mut m = PadMapper::default();
        let pts = draw(&mut m, PadInput { slash_v: true, ..Default::default() });
        assert_eq!(pts.len(), SLASH_FRAMES as usize);
        assert!(pts.iter().all(|p| p.0 == 128));
        assert_eq!(pts[0].1, (96.0 + SLASH_FRONT - SLASH_HALF) as u8);
        assert_eq!(pts.last().unwrap().1, (96.0 + SLASH_FRONT + SLASH_HALF) as u8);
        assert!(pts.windows(2).all(|w| w[0].1 < w[1].1), "strictly downward: {pts:?}");
    }

    #[test]
    fn slashes_follow_the_direction_link_last_walked() {
        let mut m = PadMapper::default();
        // Walk up-right, let go, slash: the centre of the horizontal stroke is up-right of Link.
        run(&mut m, PadInput { walk: (0.7, 0.7), ..Default::default() }, 3);
        run(&mut m, PadInput::default(), 12);
        let pts = draw(&mut m, PadInput { slash_h: true, ..Default::default() });
        let (cx, cy) = (128.0 + SLASH_FRONT * 0.7071, 96.0 - SLASH_FRONT * 0.7071);
        assert!(pts.iter().all(|p| (p.1 as f32 - cy).abs() < 1.0), "{pts:?}");
        let mid = (pts[0].0 as f32 + pts.last().unwrap().0 as f32) / 2.0;
        assert!((mid - cx).abs() < 1.5, "{mid} vs {cx}");
        // A spin stays around Link himself.
        run(&mut m, PadInput::default(), 12);
        let spin = draw(&mut m, PadInput { spin: true, ..Default::default() });
        let (sx, sy) = spin.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 as f32, a.1 + p.1 as f32));
        let n = spin.len() as f32;
        assert!((sx / n - 128.0).abs() < 8.0 && (sy / n - 96.0).abs() < 8.0);
    }

    /// Pen-up frames between the last pen-down frame of the walk and the first of the stroke.
    fn up_gap(m: &mut PadMapper, walk: PadInput, press: PadInput) -> usize {
        run(m, walk, 10);
        assert!(m.frame(&walk).touch.is_some(), "walking = pen down");
        let mut seq = vec![m.frame(&PadInput { walk: walk.walk, ..press }).touch];
        for _ in 0..80 {
            seq.push(m.frame(&PadInput { walk: walk.walk, ..Default::default() }).touch);
        }
        let first_up = seq.iter().position(|t| t.is_none()).expect("pen released");
        first_up + seq[first_up..].iter().take_while(|t| t.is_none()).count() - first_up
    }

    #[test]
    fn a_stroke_after_walking_is_preceded_by_a_pen_up_gap_and_stays_complete() {
        for press in [
            PadInput { spin: true, ..Default::default() },
            PadInput { slash_v: true, ..Default::default() },
            PadInput { slash_h: true, ..Default::default() },
            PadInput { menu: true, ..Default::default() },
        ] {
            let mut m = PadMapper::default();
            let walk = PadInput { walk: (1.0, 0.0), ..Default::default() };
            assert!(up_gap(&mut m, walk, press) >= PEN_GAP as usize);
        }
        // The stroke itself is still complete (24 spin points) once it starts, and walking resumes
        // (after another gap) while the stick is held.
        let mut m = PadMapper::default();
        let walk = PadInput { walk: (1.0, 0.0), ..Default::default() };
        run(&mut m, walk, 10);
        let mut seq = vec![m.frame(&PadInput { spin: true, ..walk }).touch];
        for _ in 0..60 {
            seq.push(m.frame(&walk).touch);
        }
        let strokes: Vec<usize> = seq.iter().enumerate().filter(|(_, t)| t.is_some()).map(|(i, _)| i).collect();
        // First run of pen-down frames after the gap is exactly the spin.
        let start = strokes[0];
        let run_len = seq[start..].iter().take_while(|t| t.is_some()).count();
        assert_eq!(run_len, SPIN_FRAMES as usize, "{seq:?}");
        // Then a pen-up gap, then walking again.
        let after = &seq[start + run_len..];
        assert!(after.iter().take(PEN_GAP as usize).all(|t| t.is_none()));
        assert_eq!(after.last().unwrap(), &Some((208, 96)));
    }

    #[test]
    fn a_stroke_from_rest_starts_without_delay() {
        let mut m = PadMapper::default();
        assert!(m.frame(&PadInput { spin: true, ..Default::default() }).touch.is_some());
    }

    #[test]
    fn focus_mode_shows_no_crosshair_until_the_free_cursor_is_used() {
        let mut m = nav_mapper();
        // Y taps the Menu button; the crosshair must stay hidden while the outline is shown.
        let o = nav(&mut m, PadInput { menu: true, ..Default::default() });
        assert!(o.focus.is_some() && o.cursor.is_none());
        let o = nav(&mut m, PadInput::default());
        assert!(o.focus.is_some() && o.cursor.is_none());
        // Moving the free cursor with the right stick shows it again.
        let o = nav(&mut m, PadInput { cursor: (1.0, 0.0), ..Default::default() });
        assert!(o.cursor.is_some());
    }

    #[test]
    fn horizontal_slash_is_a_left_to_right_stroke_around_the_cursor() {
        let mut m = PadMapper::default();
        run(&mut m, PadInput { cursor: (0.0, -1.0), ..Default::default() }, 3);
        let c = m.cursor;
        let pts = draw(&mut m, PadInput { slash_h: true, ..Default::default() });
        assert_eq!(pts.len(), SLASH_FRAMES as usize);
        assert!(pts.iter().all(|p| p.1 as f32 == c.1.round()));
        assert!(pts.windows(2).all(|w| w[0].0 < w[1].0), "strictly rightward: {pts:?}");
        assert!((pts[0].0 as f32 - (c.0 - SLASH_HALF)).abs() < 1.0);
    }

    #[test]
    fn a_held_gesture_button_draws_only_one_gesture() {
        let mut m = PadMapper::default();
        let held = PadInput { slash_h: true, ..Default::default() };
        let n = (0..40).filter(|_| m.frame(&held).touch.is_some()).count();
        assert_eq!(n, SLASH_FRAMES as usize);
    }

    #[test]
    fn spin_draws_a_closed_circle_around_the_cursor() {
        let mut m = PadMapper::default();
        run(&mut m, PadInput { cursor: (1.0, 0.0), ..Default::default() }, 5);
        let c = m.cursor;
        let pts = draw(&mut m, PadInput { spin: true, ..Default::default() });
        assert_eq!(pts.len(), SPIN_FRAMES as usize);
        for &p in &pts {
            assert!((dist(p, c) - SPIN_RADIUS).abs() < 1.5, "{p:?} is {} from the centre", dist(p, c));
        }
        // It covers all four sides and comes back past its start point.
        assert!(pts.iter().any(|p| p.0 as f32 > c.0 + 30.0));
        assert!(pts.iter().any(|p| (p.0 as f32) < c.0 - 30.0));
        assert!(pts.iter().any(|p| p.1 as f32 > c.1 + 30.0));
        assert!(pts.iter().any(|p| (p.1 as f32) < c.1 - 30.0));
        let (first, last) = (pts[0], *pts.last().unwrap());
        assert!(dist(first, (last.0 as f32, last.1 as f32)) < 25.0, "loop not closed");
    }

    #[test]
    fn spin_uses_the_screen_centre_when_the_cursor_is_idle() {
        let mut m = PadMapper::default();
        let o = m.frame(&PadInput { spin: true, ..Default::default() });
        // First point is straight above the centre.
        assert_eq!(o.touch, Some((128, (96.0 - SPIN_RADIUS) as u8)));
    }

    #[test]
    fn menu_button_taps_the_menu_and_parks_the_cursor_on_it() {
        let mut m = PadMapper::new(PadProfile { menu: (225, 182) });
        let pts = draw(&mut m, PadInput { menu: true, ..Default::default() });
        assert!(pts.len() >= SLASH_FRAMES as usize && pts.iter().all(|&p| p == (225, 182)), "{pts:?}");
        let o = run(&mut m, PadInput::default(), 1);
        assert_eq!(o.cursor, Some((225, 182)));
    }

    #[test]
    fn a_menu_screen_turns_the_left_stick_into_a_cursor_and_a_into_a_click() {
        let mut m = PadMapper::default();
        let menu = |walk| PadInput { walk, menu_screen: true, ..Default::default() };
        // Debounced: the first frames of the menu screen still walk.
        let o = run(&mut m, menu((1.0, 0.0)), 3);
        assert_eq!(o.touch, Some((208, 96)));
        let o = run(&mut m, menu((1.0, 0.0)), CONTEXT_DEBOUNCE_FRAMES as usize);
        assert_eq!(o.touch, None);
        let c = o.cursor.expect("cursor visible in a menu");
        assert!(c.0 > 128, "{c:?}");
        // A clicks at the cursor for the minimum tap duration.
        let mut pts = vec![m.frame(&PadInput { slash_v: true, menu_screen: true, ..Default::default() }).touch];
        pts.extend((0..20).map(|_| m.frame(&menu((0.0, 0.0))).touch));
        let clicks: Vec<_> = pts.iter().flatten().collect();
        assert_eq!(clicks.len(), SLASH_FRAMES as usize);
        assert!(clicks.iter().all(|&&p| p == (c.0, c.1)), "{clicks:?} vs {c:?}");
        // Slash and spin are disabled in menus.
        let o = m.frame(&PadInput { slash_h: true, menu_screen: true, ..Default::default() });
        assert_eq!(o.touch, None);
        // Back to the 3D world: walking again.
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, CONTEXT_DEBOUNCE_FRAMES as usize);
        assert_eq!(o.touch, Some((208, 96)));
    }

    #[test]
    fn a_short_menu_flicker_does_not_change_the_mode() {
        let mut m = PadMapper::default();
        run(&mut m, PadInput { menu_screen: true, ..Default::default() }, CONTEXT_DEBOUNCE_FRAMES as usize - 1);
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, 1);
        assert_eq!(o.touch, Some((208, 96)));
    }

    #[test]
    fn toggle_switches_between_walking_and_cursor_mode() {
        let mut m = PadMapper::default();
        m.frame(&PadInput { toggle: true, ..Default::default() });
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, 3);
        assert_eq!(o.touch, None);
        assert!(o.cursor.unwrap().0 > 128);
        m.frame(&PadInput::default());
        m.frame(&PadInput { toggle: true, ..Default::default() });
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, 1);
        assert_eq!(o.touch, Some((208, 96)));
    }

    /// File-select like screen: two big buttons, a small one, and the back corner.
    fn menu_spots() -> Vec<Hotspot> {
        let mut back = Hotspot::new(0, 162, 29, 191);
        back.back = true;
        vec![Hotspot::new(17, 42, 241, 94), Hotspot::new(17, 100, 241, 152), Hotspot::new(50, 156, 208, 186), back]
    }

    /// A mapper in a menu context with `menu_spots`, debounce already elapsed.
    fn nav_mapper() -> PadMapper {
        let mut m = PadMapper::default();
        m.set_hotspots(&menu_spots());
        run(&mut m, PadInput { menu_screen: true, ..Default::default() }, CONTEXT_DEBOUNCE_FRAMES as usize);
        m
    }

    fn nav(m: &mut PadMapper, i: PadInput) -> PadOutput {
        m.frame(&PadInput { menu_screen: true, ..i })
    }

    /// Press `i` for one frame then release, returning the pen path of the following frames.
    fn click_path(m: &mut PadMapper, i: PadInput) -> Vec<(u8, u8)> {
        let mut pts: Vec<_> = nav(m, i).touch.into_iter().collect();
        for _ in 0..30 {
            pts.extend(nav(m, PadInput::default()).touch);
        }
        pts
    }

    #[test]
    fn stick_and_dpad_move_the_focus_between_buttons_and_a_clicks_the_focus() {
        let mut m = nav_mapper();
        let o = nav(&mut m, PadInput::default());
        assert_eq!(o.focus, Some(Hotspot::new(17, 42, 241, 94)), "first button focused on entry");
        // Left stick down, then released, then D-pad down: two jumps.
        let o = nav(&mut m, PadInput { walk: (0.0, -1.0), ..Default::default() });
        assert_eq!(o.focus, Some(Hotspot::new(17, 100, 241, 152)));
        nav(&mut m, PadInput::default());
        let o = nav(&mut m, PadInput { keys: KEY_DOWN, ..Default::default() });
        assert_eq!(o.focus, Some(Hotspot::new(50, 156, 208, 186)));
        assert_eq!(o.keys & KEY_DOWN, 0, "D-pad is consumed by the focus");
        // The left stick no longer moves a free cursor.
        assert_eq!(o.touch, None);
        // A presses the centre of the focused button for at least the minimum tap time.
        let pts = click_path(&mut m, PadInput { slash_v: true, keys: KEY_A, ..Default::default() });
        assert_eq!(pts.len(), SLASH_FRAMES as usize);
        assert!(pts.iter().all(|&p| p == (129, 171)), "{pts:?}");
    }

    #[test]
    fn b_clicks_the_back_hotspot_and_does_nothing_without_one() {
        let mut m = nav_mapper();
        let pts = click_path(&mut m, PadInput { slash_h: true, ..Default::default() });
        assert_eq!(pts.len(), SLASH_FRAMES as usize);
        assert!(pts.iter().all(|&p| p == (14, 176)), "{pts:?}");
        let mut no_back = menu_spots();
        no_back.pop();
        m.set_hotspots(&no_back);
        assert!(click_path(&mut m, PadInput { slash_h: true, ..Default::default() }).is_empty());
    }

    #[test]
    fn l3_and_missing_hotspots_fall_back_to_the_free_cursor() {
        // L3 forces cursor mode: the left stick moves the cursor, no focus outline.
        let mut m = nav_mapper();
        m.frame(&PadInput { toggle: true, menu_screen: true, ..Default::default() });
        nav(&mut m, PadInput::default());
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), menu_screen: true, ..Default::default() }, 3);
        assert_eq!(o.focus, None);
        assert!(o.cursor.unwrap().0 > 128);
        // Without hotspots (no provider / unknown screen) the old behaviour stays.
        let mut m = PadMapper::default();
        run(&mut m, PadInput { menu_screen: true, ..Default::default() }, CONTEXT_DEBOUNCE_FRAMES as usize);
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), menu_screen: true, ..Default::default() }, 3);
        assert_eq!(o.focus, None);
        assert!(o.cursor.unwrap().0 > 128);
    }

    #[test]
    fn walking_in_the_3d_world_ignores_hotspots() {
        let mut m = PadMapper::default();
        m.set_hotspots(&menu_spots());
        let o = run(&mut m, PadInput { walk: (1.0, 0.0), ..Default::default() }, CONTEXT_DEBOUNCE_FRAMES as usize);
        assert_eq!((o.touch, o.focus), (Some((208, 96)), None));
    }
}
