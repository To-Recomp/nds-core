//! Gamepad support: DS buttons, a stylus emulated with sticks and gestures, a mic "blow" button.
//!
//! Layout (8BitDo / Xbox-style pad, buttons by their printed letters):
//! - gameplay (3D world on the touch screen): the left stick presses the DS D-pad keys (8 directions)
//!   when the game walks Link with the D-pad ([`PadProfile::walk_keys`], the "D-Pad patched" dumps;
//!   the retail games only walk by pen and get no walk input). The pen is NEVER used for walking, so
//!   stylus gestures always start from a pen-up state.
//! - combat: LB = spin attack (circle around Link); sword slashes are the game's own A button.
//! - A / B = the game's A / B keys (interact, roll with the D-pad patch); in a menu with known
//!   hotspots A clicks the focused button and B clicks the "back" button (or "No" in a prompt).
//! - Y = tap the game's Menu button; X = blow into the microphone; Start = Start. Select is unused.
//! - menus (touch screen without the 3D world): left stick or D-pad move the focus from button to button.
//! - RT = use the equipped item, RB = next item, Select + RB = previous item ([`ItemCmd`], on foot in the world only; the game's runtime runs the sequence);
//! - right stick = free cursor on the touch screen, LT = pen down at the cursor (always available);
//!   R3 = toggle cursor mode (left stick moves the cursor, A clicks at it).
//!
//! Before any stroke that would start while the pen is down the pen is released for a few frames
//! (the games see a new stroke, not one continuous drag). [`PadMapper`] is pure (no pad library),
//! so it is unit-tested; [`Gamepad`] feeds it from `gilrs`.
use crate::arrows::{pick, Arrow, ArrowDir};
use crate::focus::{stick_dir, Dir, FocusNav};
use crate::hotspot::Hotspot;
use crate::input::{KEY_A, KEY_B, KEY_DOWN, KEY_LEFT, KEY_RIGHT};
#[cfg_attr(not(feature = "plain-window"), allow(unused_imports))]
use crate::input::{KEY_START, KEY_UP};

/// Frames the pen is released before a new stroke / change of pen source (games poll every 2-4 frames).
const PEN_GAP: u32 = 4;
/// Stick dead zone (radial) for the walk stick and the cursor stick.
const WALK_DEADZONE: f32 = 0.30;
const CURSOR_DEADZONE: f32 = 0.20;
/// Cursor speed at full tilt, in pixels per frame; the response is `tilt^CURSOR_EXPONENT` so
/// small tilts stay precise while a full tilt crosses the screen in about half a second.
const CURSOR_SPEED: f32 = 9.0;
const CURSOR_EXPONENT: f32 = 1.5;
/// Pen speed while drawing an item path (RT held), at full tilt, in pixels per frame: slower than the free cursor so a boomerang line is
/// controllable (the user found the free-cursor speed too fast for drawing).
const ITEM_PEN_SPEED: f32 = 4.5;
/// Spin attack gesture: a circle of this radius (pixels), drawn in `SPIN_FRAMES` frames over
/// `SPIN_TURNS` turns (a bit more than one so the game sees the loop close).
const SPIN_RADIUS: f32 = 36.0;
const SPIN_FRAMES: u32 = 24;
const SPIN_TURNS: f32 = 1.15;
/// Closest the spin circle's centre gets to a screen edge: the circle may spill over the edge (its points
/// are clamped) rather than stop enclosing Link when he stands at the edge.
const SPIN_EDGE: f32 = 22.0;
/// A change of screen context must last this many frames before it is taken into account.
const CONTEXT_DEBOUNCE_FRAMES: u32 = 10;
/// Frames the touch screen must look like the world again before the pad leaves menu mode.
const CONTEXT_EXIT_FRAMES: u32 = 3;
/// Frames of a tap (menu / click gesture).
const TAP_FRAMES: u32 = 8;
/// Games sample the touch screen every few frames and ignore shorter pen-downs.
const PEN_MIN_FRAMES: u32 = 8;
/// The cursor overlay stays visible this many frames after the last use.
const CURSOR_VISIBLE_FRAMES: u32 = 180;
const CENTER: (f32, f32) = (128.0, 96.0);
/// Where A taps in a dialogue box: inside the text box of both games (PH y 130..190, ST y 111..172).
/// Stick tilt that selects a block arrow, hysteresis between axes, frames between repeated taps while held.
const ARROW_TILT: f32 = 0.6;
/// Lever auto-repeat while RT / LT is held: first repeat after this many frames, then every `EVERY`.
const LEVER_REPEAT_DELAY: u32 = 25;
const LEVER_REPEAT_EVERY: u32 = 12;
const ARROW_HYSTERESIS: f32 = 1.25;
const ARROW_RETAP_FRAMES: u32 = 30;
const DIALOGUE_TAP: (f32, f32) = (128.0, 150.0);
/// A tap on a screen without known buttons (the title screen) is only meant for a screen the player has not just left a world,
/// dialogue or menu for: for this many frames after the last world / message / widget frame A is the game's own key instead.
/// Between the boxes of a conversation, after a Yes / No answer and while a chest opens, the message probe is briefly false on a
/// touch screen that still looks like a menu; a tap there lands on the 3D world and walks Link to it.
const QUIET_FRAMES: u32 = 180;

/// Per-game positions on the touch screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadProfile {
    /// The game's Menu button (tapped by the left face button).
    pub menu: (u8, u8),
    /// The game walks Link with the D-pad keys: the left stick presses them in gameplay.
    pub walk_keys: bool,
    /// Detect the push/pull block arrow buttons (OBJ clusters, see arrows.rs) and tap them with the left stick.
    pub block_arrows: bool,
    /// The DS A / B keys advance dialogue boxes (the pad forwards them instead of tapping the text box).
    pub dialogue_keys: bool,
    /// Where the full-screen menus keep their back arrow (bottom-left): B taps it on a menu screen whose hotspots do
    /// not name a back button (item / collection screens built from custom code).
    pub back_tap: Option<(u8, u8)>,
}

impl Default for PadProfile {
    fn default() -> Self {
        PadProfile {
            menu: (10, 184),
            walk_keys: false,
            block_arrows: false,
            dialogue_keys: false,
            back_tap: None,
        }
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
    /// Gesture buttons (edge-triggered): spin, menu.
    pub spin: bool,
    pub menu: bool,
    /// Toggle cursor mode for the left stick (edge-triggered).
    pub toggle: bool,
    /// Menu confirm / back (edge-triggered): A and B.
    pub confirm: bool,
    pub back: bool,
    /// The touch screen does not show the 3D world (menus, file select, ...).
    pub menu_screen: bool,
    /// The game is in its train-driving context (supplied by the runtime each frame): LT / RT work the
    /// throttle lever, RB the whistle, the left stick / D-pad left-right the rail switch; LT is not the pen.
    pub train: bool,
    /// A message box is up (see [`MessageActiveFn`]).
    pub message: bool,
    /// The touch screen shows the 3D world under a banner-sized sprite overlay (`Nds::touch_screen_is_banner`, e.g. the
    /// room-name banner): with no widgets but the HUD Menu button and no message box up, that is still the world.
    pub banner: bool,
    /// Something clings to Link and the game waits for a scribble (supplied by the runtime, see [`ShakeActiveFn`]): the right stick x
    /// sweeps the in-game pen sideways (pen down while tilted) instead of moving the free cursor.
    pub shake: bool,
    /// Raw train inputs (levels, edges are made by the mapper): RT = lever up, LT = lever down, RB = whistle.
    pub lever_up: bool,
    pub lever_down: bool,
    pub whistle: bool,
    /// Select is held (the "alt" modifier: RB cycles the equipped item backwards).
    pub alt: bool,
}

/// What the pad asks of the equipped item this frame (game agnostic; only outside the train context and in the world,
/// see [`ItemFn`]): RT = use it, RB = the next equipped item, Select + RB = the previous one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemCmd {
    /// RT was pressed this frame (an edge).
    pub use_item: bool,
    /// RB was pressed this frame: +1 next item, -1 previous (an edge), 0 none.
    pub swap: i8,
    /// RT is down (a level, also after the press frame, in any context but the train's): the item's pen follows the stick while it is.
    pub held: bool,
    /// Pen movement of this frame in pixels (x right, y DOWN) from the right stick, with the free cursor's dead zone and speed curve.
    pub delta: (f32, f32),
}

/// Runs an item sequence inside the game; called EVERY frame (a sequence goes on over many frames) after the pad's own pen was
/// handed over, so it may overwrite it. `cmd` is the pad's command of this frame. Returns where the item's pen is (the window draws the cursor there).
pub type ItemFn = Box<dyn FnMut(&mut nds::Nds, &ItemCmd) -> Option<(u8, u8)>>;

/// Rail-switch direction chosen with the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrainDir {
    Left,
    Right,
}

/// One frame's train commands (game-agnostic): lever notch (+1 up / accelerate, -1 down / brake),
/// whistle, rail-switch direction. Only produced in the train context.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrainCmd {
    pub lever: i8,
    /// RB is held this frame (a level, not an edge).
    pub whistle: bool,
    pub switch: Option<TrainDir>,
    /// Camera look from the right stick (dead zone applied, rescaled; x right, y up, -1..1 per axis), a level.
    pub camera: (f32, f32),
    /// Left stick (dead zone applied, rescaled; x right, y up, -1..1 per axis), a level: direct steering of a vehicle that
    /// follows a drawn course. Zero while the stick drives a menu focus or a message box is up.
    pub steer: (f32, f32),
}

/// Runs a [`TrainCmd`] inside the game (guest-state writes, no pen); called between frames.
pub type TrainFn = Box<dyn FnMut(&mut nds::Nds, &TrainCmd)>;
/// True while the game is in its train-driving context (supplied once per frame).
pub type TrainActiveFn = Box<dyn Fn(&nds::Nds) -> bool>;

/// True while a message / dialogue box is up and waiting for the player (supplied once per frame): hotspot focus
/// navigation is suspended and A / B advance the box.
pub type MessageActiveFn = Box<dyn Fn(&nds::Nds) -> bool>;
/// True while the game wants Link shaken (a clinging enemy; PH Gels): the pad then scribbles the pen with the right stick.
pub type ShakeActiveFn = Box<dyn Fn(&nds::Nds) -> bool>;
/// Pen centre and half width of the shake sweep (touch pixels). The pen is off Link (the game also pen-walks toward it, so it stays on the right of the screen).
const SHAKE_CENTER: (f32, f32) = (150.0, 70.0);
const SHAKE_HALF_WIDTH: f32 = 70.0;
/// Vertical wobble (+- px, pseudo random per frame): the game only takes a scribble whose direction changes in both axes (a pure left-right line or a
/// square does not free Link, random jitter or a bow tie does).
const SHAKE_WOBBLE: f32 = 15.0;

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
    /// Hotspot id to activate inside the game this frame (no pen involved), see `ActivateFn`.
    pub activate: Option<u32>,
    /// Train command to run inside the game this frame (train context only), see `TrainFn`.
    pub train: Option<TrainCmd>,
    /// Item command of this frame (see [`ItemFn`]); `held` and `delta` follow the buttons and the stick.
    pub item: ItemCmd,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Gesture {
    Spin,
    Menu,
    Click,
}

impl Gesture {
    fn frames(self) -> u32 {
        match self {
            Gesture::Spin => SPIN_FRAMES,
            Gesture::Menu | Gesture::Click => TAP_FRAMES,
        }
    }
}

pub struct PadMapper {
    profile: PadProfile,
    cursor: (f32, f32),
    /// Frames the pen must still stay down (minimum tap duration).
    hold: u32,
    latched: Option<(u8, u8)>,
    /// Wobble generator of the shake pen (xorshift).
    shake_rng: u32,
    was_down: bool,
    visible: u32,
    /// Gesture being drawn: (kind, frame index, centre).
    gesture: Option<(Gesture, u32, (f32, f32))>,
    /// Previous state of the edge-triggered buttons: spin, menu, toggle, confirm, back.
    prev: [bool; 5],
    /// Cursor mode forced on with L3 (otherwise it follows the menu context).
    forced: bool,
    /// The touch screen shows a menu (debounced `menu_screen`): left stick = cursor, A = click.
    menu_ctx: bool,
    /// The cursor was moved by the player since the screen context last changed.
    moved: bool,
    ctx_frames: u32,
    /// Frames since the last world, message-box or widget frame (see `QUIET_FRAMES`).
    quiet: u32,
    /// Clickable rectangles of the touch screen (from the game); non-empty = focus navigation.
    hotspots: Vec<Hotspot>,
    nav: FocusNav,
    /// Gesture waiting for its pen-up gap, with its centre.
    pending: Option<(Gesture, (f32, f32))>,
    /// Forced pen-up frames still to come before the next stroke starts.
    gap: u32,
    /// The pen was down in the last output.
    out_down: bool,
    /// What drove the pen last frame: 0 none, 1 gesture, 2 cursor pen.
    src: u8,
    /// Link's position on the touch screen (from the game), when known.
    link: Option<(f32, f32)>,
    /// Block arrow buttons on the touch screen right now (from the OBJ detector), the stick direction that
    /// last tapped one and the frames until a held stick taps again.
    arrows: Vec<Arrow>,
    arrow_dir: Option<ArrowDir>,
    arrow_cool: u32,
    /// Frames RT / LT have been held (0 = released) and whether RB / a switch direction was active.
    lever_held: [u32; 2],
    /// RT / RB of the last frame (item edges).
    item_prev: [bool; 2],
    switch_prev: Option<TrainDir>,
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
    (
        x.round().clamp(0.0, 255.0) as u8,
        y.round().clamp(0.0, 191.0) as u8,
    )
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
            shake_rng: 0x2545_f491,
            was_down: false,
            visible: 0,
            gesture: None,
            prev: [false; 5],
            forced: false,
            menu_ctx: false,
            moved: false,
            ctx_frames: 0,
            quiet: QUIET_FRAMES + 1,
            hotspots: Vec::new(),
            nav: FocusNav::new(),
            pending: None,
            gap: 0,
            out_down: false,
            src: 0,
            link: None,
            arrows: Vec::new(),
            arrow_dir: None,
            arrow_cool: 0,
            lever_held: [0; 2],
            item_prev: [false; 2],
            switch_prev: None,
        }
    }

    /// Train commands of this frame: lever notches (edge, then auto-repeat while held), whistle (level: true every frame RB is held),
    /// switch direction (edge at `ARROW_TILT` stick tilt or D-pad left/right). `None` outside the train.
    fn train_cmd(&mut self, i: &PadInput) -> Option<TrainCmd> {
        if !i.train {
            self.lever_held = [0; 2];
            self.switch_prev = None;
            return None;
        }
        let mut notch = |n: usize, down: bool| -> bool {
            if !down {
                self.lever_held[n] = 0;
                return false;
            }
            self.lever_held[n] += 1;
            let h = self.lever_held[n];
            h == 1
                || (h > LEVER_REPEAT_DELAY
                    && (h - LEVER_REPEAT_DELAY - 1) % LEVER_REPEAT_EVERY == 0)
        };
        let up = notch(0, i.lever_up);
        let down = notch(1, i.lever_down);
        let lever = up as i8 - down as i8;
        let whistle = i.whistle;
        let dir = if i.walk.0.abs() >= ARROW_TILT && i.walk.0.abs() >= i.walk.1.abs() {
            Some(if i.walk.0 < 0.0 {
                TrainDir::Left
            } else {
                TrainDir::Right
            })
        } else {
            match dpad_dir(i.keys) {
                Some(Dir::Left) => Some(TrainDir::Left),
                Some(Dir::Right) => Some(TrainDir::Right),
                _ => None,
            }
        };
        let switch = if dir != self.switch_prev { dir } else { None };
        self.switch_prev = dir;
        let camera =
            radial(i.cursor, CURSOR_DEADZONE).map_or((0.0, 0.0), |(d, m)| (d.0 * m, d.1 * m));
        let steer = radial(i.walk, WALK_DEADZONE).map_or((0.0, 0.0), |(d, m)| (d.0 * m, d.1 * m));
        // `steer` is reset by `frame` while a menu or a message box owns the stick; the command is kept only if something is left.
        Some(TrainCmd {
            lever,
            whistle,
            switch,
            camera,
            steer,
        })
    }

    /// Where a stroke is centred. The spin circles Link himself (the game only recognises a circle that
    /// encloses him): his real screen position, else the screen centre; the circle is kept on screen.
    /// Click gestures use the cursor when it is in use, else the screen centre.
    fn gesture_centre(&self, g: Gesture) -> (f32, f32) {
        match g {
            Gesture::Spin => {
                let l = self.link.unwrap_or(CENTER);
                (
                    l.0.clamp(SPIN_EDGE, 255.0 - SPIN_EDGE),
                    l.1.clamp(SPIN_EDGE, 191.0 - SPIN_EDGE),
                )
            }
            _ if self.visible > 0 => self.cursor,
            _ => CENTER,
        }
    }

    /// Point of gesture `g` at frame `k` around `c`.
    fn gesture_point(&self, g: Gesture, k: u32, c: (f32, f32)) -> (u8, u8) {
        match g {
            Gesture::Menu | Gesture::Click => px(c.0, c.1),
            Gesture::Spin => {
                let a = std::f32::consts::TAU * SPIN_TURNS * k as f32 / SPIN_FRAMES as f32;
                px(c.0 + SPIN_RADIUS * a.sin(), c.1 - SPIN_RADIUS * a.cos())
            }
        }
    }

    /// Where the Menu button is: the centre of the HUD Menu hotspot the game lists (its side follows the
    /// handedness setting), else the profile's fixed position.
    fn menu_position(&self) -> (f32, f32) {
        match self.menu_hotspot() {
            Some(h) => (h.center().0 as f32, h.center().1 as f32),
            None => (self.profile.menu.0 as f32, self.profile.menu.1 as f32),
        }
    }

    fn menu_hotspot(&self) -> Option<Hotspot> {
        // The HUD Menu button, or (menu bar open) the corner toggle flagged as back.
        let spot = |f: fn(&Hotspot) -> bool| self.hotspots.iter().find(|h| f(h)).copied();
        spot(crate::hotspot::is_menu_button)
            .or_else(|| spot(|h| h.back && crate::hotspot::is_menu_corner_button(h)))
    }

    pub fn frame(&mut self, i: &PadInput) -> PadOutput {
        let now = [i.spin, i.menu, i.toggle, i.confirm, i.back];
        let pressed = |n: usize| now[n] && !self.prev[n];
        let (p_spin, p_menu, p_toggle, p_confirm, p_back) =
            (pressed(0), pressed(1), pressed(2), pressed(3), pressed(4));
        self.prev = now;
        let train = self.train_cmd(i);
        // In the train context LT is the lever, not the pen.
        let pen_in = i.pen && !i.train;

        // The in-game HUD keeps its Menu button alive over a dialogue box, so a screen whose only
        // hotspot is that button is a dialogue (or the plain 3D HUD), not a menu to navigate.
        let hud_only = self
            .hotspots
            .iter()
            .all(|h| h.hud || crate::hotspot::is_menu_button(h));
        // A room-name banner is a big sprite overlay on the live world: no widget but (maybe) the HUD Menu button and no
        // message box is up, so Link keeps walking (a dialogue box is far bigger, a menu has buttons). The Menu button is
        // not required: the game hides it while Link walks under it, which must not drop the walk keys for a second.
        let banner = i.banner && hud_only && !i.message;
        // A modal widget (PH menu bar) keeps the world a menu while the bar is up; the HUD Menu button the game keeps listing
        // as the same widget class after the bar closed is not a bar: with only that button left the world is back.
        // In a game's driving context (the train, the ship) a touch screen that no widget but the HUD button claims is still the cockpit: a
        // notification box or an effect over the 3D view does not turn the stick into a menu cursor.
        let cockpit = i.train && hud_only;
        let menu_screen = (i.menu_screen && !banner && !cockpit)
            || (!hud_only && self.hotspots.iter().any(|h| h.modal));
        // Menu context: the touch screen has stopped showing the 3D world (debounced).
        if menu_screen != self.menu_ctx {
            self.ctx_frames += 1;
            // Back into the world is quick (the stick must walk, not move a stylus), into a menu is debounced.
            let need = if menu_screen {
                CONTEXT_DEBOUNCE_FRAMES
            } else {
                CONTEXT_EXIT_FRAMES
            };
            if self.ctx_frames >= need {
                self.menu_ctx = menu_screen;
                self.moved = false;
                if !menu_screen {
                    // Back in the world: the menu's crosshair goes with it.
                    self.visible = 0;
                }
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
        // The walk stick presses the D-pad keys on the D-pad patched dumps (not while it drives a cursor).
        let mut walk_keys = 0u16;
        if !cursor_mode && !i.train && self.profile.walk_keys {
            if let Some((d, _)) = radial(i.walk, WALK_DEADZONE) {
                walk_keys = dir_keys(quantise8((d.0, -d.1)));
            }
        }
        let nav_active =
            self.menu_ctx && !self.forced && !self.hotspots.is_empty() && !hud_only && !i.message;
        if std::env::var_os("NDS_PAD_DEBUG").is_some() {
            eprintln!("pad-debug: menu_screen {menu_screen} ctx {} nav {nav_active} hud_only {hud_only} spots {} forced {} message {}", self.menu_ctx, self.hotspots.len(), self.forced, i.message);
        }
        let train = train.and_then(|mut t| {
            if nav_active || i.message {
                t.steer = (0.0, 0.0);
            }
            (t != TrainCmd::default()).then_some(t)
        });
        if nav_active {
            self.nav.update(
                &self.hotspots,
                dpad_dir(i.keys).or_else(|| stick_dir(i.walk)),
            );
        } else {
            self.nav.reset();
        }
        let left_cursor = cursor_mode && !nav_active;
        // In the train context the right stick looks around (TrainCmd::camera) instead of moving the cursor.
        let cursor_stick = if i.train || i.shake {
            (0.0, 0.0)
        } else if left_cursor && len2(i.walk) > len2(i.cursor) {
            i.walk
        } else {
            i.cursor
        };
        let mut cursor_used = pen_in;
        if let Some((d, m)) = radial(cursor_stick, CURSOR_DEADZONE) {
            let s = CURSOR_SPEED * m.powf(CURSOR_EXPONENT);
            self.cursor.0 = (self.cursor.0 + d.0 * s).clamp(0.0, 255.0);
            self.cursor.1 = (self.cursor.1 - d.1 * s).clamp(0.0, 191.0);
            cursor_used = true;
            self.moved = true;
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
        // Push / pull blocks: the stick (or D-pad) taps the matching arrow button, then keeps tapping while held.
        let want = self.arrow_stick_dir(i);
        self.arrow_cool = self.arrow_cool.saturating_sub(1);
        let mut arrow_tap = None;
        if !cursor_mode
            && !self.arrows.is_empty()
            && self.gesture.is_none()
            && self.pending.is_none()
        {
            if let Some(d) = want {
                if self.arrow_dir != Some(d) || self.arrow_cool == 0 {
                    let from = self.link.map_or((128, 96), |l| (l.0 as u8, l.1 as u8));
                    if let Some(a) = pick(&self.arrows, d, from) {
                        let c = a.rect.center();
                        arrow_tap = Some((c.0 as f32, c.1 as f32));
                        self.arrow_cool = ARROW_RETAP_FRAMES;
                    }
                }
            }
        }
        self.arrow_dir = want;
        let menu_pos = self.menu_position();
        let mut activate = None;
        // A message box the game reports (MessageActiveFn) is advanced with the game's own A / B keys whatever the profile
        // and wherever the free cursor is; without that probe a profile may still send the keys to any menu-context
        // screen that has no widgets of its own (ST).
        if !menu_screen || i.message || (!hud_only && !self.hotspots.is_empty()) {
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(1);
        }
        let just_left_dialogue = self.menu_ctx && !self.moved && self.quiet <= QUIET_FRAMES;
        let dialogue_keys = (i.message
            || ((self.profile.dialogue_keys || just_left_dialogue)
                && self.menu_ctx
                && !self.moved))
            && !self.forced
            && !nav_active;
        let started = if p_menu {
            match self.menu_hotspot().filter(|h| h.id != 0) {
                Some(h) => {
                    activate = Some(h.id);
                    self.cursor = menu_pos;
                    None
                }
                None => {
                    click_at = Some(menu_pos);
                    Some(Gesture::Menu)
                }
            }
        } else if nav_active {
            let target = if p_confirm {
                self.nav.focused()
            } else if p_back {
                self.hotspots.iter().find(|h| h.back).copied()
            } else {
                None
            };
            match target {
                Some(h) if h.id != 0 => {
                    activate = Some(h.id);
                    self.cursor = (h.center().0 as f32, h.center().1 as f32);
                    None
                }
                _ => {
                    click_at = target.map(|h| (h.center().0 as f32, h.center().1 as f32));
                    click_at.map(|_| Gesture::Click)
                }
            }
        } else if self.menu_ctx
            && p_back
            && !i.message
            && self.profile.back_tap.is_some()
            && !self.hotspots.iter().any(|h| h.back)
        {
            click_at = self.profile.back_tap.map(|(x, y)| (x as f32, y as f32));
            Some(Gesture::Click)
        } else if self.menu_ctx {
            // A dialogue box (or a screen without known buttons): the game's own A / B keys advance it
            // when the profile says so, else A taps the text box, or the cursor once the player has
            // moved it.
            if p_confirm && !self.moved && !dialogue_keys {
                click_at = Some(DIALOGUE_TAP);
            }
            (p_confirm && !dialogue_keys).then_some(Gesture::Click)
        } else if p_spin {
            Some(Gesture::Spin)
        } else if let Some(c) = arrow_tap {
            click_at = Some(c);
            Some(Gesture::Click)
        } else {
            None
        };
        if let Some(g) = started {
            let c = click_at.unwrap_or_else(|| self.gesture_centre(g));
            self.pending = Some((g, c));
            if nav_active && click_at.is_some() {
                // The free cursor continues from the clicked button.
                self.cursor = c;
            }
            if g == Gesture::Menu {
                // Leave the cursor on the Menu button so a menu that opens can be navigated.
                self.cursor = menu_pos;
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
        let gesture_pt = if up {
            None
        } else {
            self.gesture.map(|(g, k, c)| self.gesture_point(g, k, c))
        };
        if let (false, Some((g, k, c))) = (up, self.gesture) {
            self.gesture = (k + 1 < g.frames()).then_some((g, k + 1, c));
        }

        // Shake: the right stick x is the pen x (pen down while tilted past the deadzone, up when neutral).
        let shake_pt = if i.shake {
            radial(i.cursor, CURSOR_DEADZONE).map(|(d, m)| {
                let mut x = self.shake_rng;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                self.shake_rng = x;
                let wobble = ((x >> 8) % 2001) as f32 / 1000.0 - 1.0;
                px(
                    SHAKE_CENTER.0 + d.0 * m.min(1.0) * SHAKE_HALF_WIDTH,
                    SHAKE_CENTER.1 + wobble * SHAKE_WOBBLE,
                )
            })
        } else {
            None
        };
        let (mut target, src) = if shake_pt.is_some() {
            (shake_pt, 3)
        } else if gesture_pt.is_some() {
            (gesture_pt, 1)
        } else if pen_in {
            (Some(px(self.cursor.0, self.cursor.1)), 2)
        } else {
            (None, 0)
        };
        // A cursor pen after a gesture (or the reverse) also needs the pen up in between, else the game
        // sees one continuous drag.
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
        // Item buttons: RT uses the equipped item, RB / Select + RB cycles it; only on foot in the world (the train's RT / RB are its own).
        let (rt, rb) = (i.lever_up && !i.train, i.whistle && !i.train);
        let in_world =
            !i.train && !self.menu_ctx && !self.forced && !menu_screen && !i.message && !pen_in;
        let item = ItemCmd {
            use_item: in_world && rt && !self.item_prev[0],
            swap: if in_world && rb && !self.item_prev[1] {
                if i.alt {
                    -1
                } else {
                    1
                }
            } else {
                0
            },
            held: rt,
            delta: radial(i.cursor, CURSOR_DEADZONE).map_or((0.0, 0.0), |(d, m)| {
                let s = ITEM_PEN_SPEED * m.powf(CURSOR_EXPONENT);
                (d.0 * s, -d.1 * s)
            }),
        };
        self.item_prev = [rt, rb];
        // While the focus drives the menu the DS D-pad is not forwarded: the pen click does the job
        // (a game that also reads the keys would react twice).
        let nav_keys = KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT | KEY_A | KEY_B;
        PadOutput {
            keys: (if nav_active {
                i.keys & !nav_keys
            } else if dialogue_keys {
                i.keys
            } else if self.menu_ctx && !self.forced {
                // A taps the text box / cursor itself: the DS A key as well would advance twice.
                i.keys & !KEY_A
            } else {
                i.keys
            }) | walk_keys,
            touch,
            blow: i.blow,
            cursor: (self.visible > 0).then(|| px(self.cursor.0, self.cursor.1)),
            focus: if nav_active { self.nav.focused() } else { None },
            activate,
            train,
            item,
        }
    }
}

/// Nearest of the 8 directions of `v` (unit vector, y down).
fn quantise8(v: (f32, f32)) -> (f32, f32) {
    let a = (v.1.atan2(v.0) / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
    (a.cos(), a.sin())
}

/// D-pad key bits for a quantised 8-direction vector (screen coordinates, y down).
fn dir_keys(d: (f32, f32)) -> u16 {
    let mut k = 0;
    if d.0 > 0.5 {
        k |= KEY_RIGHT;
    } else if d.0 < -0.5 {
        k |= KEY_LEFT;
    }
    if d.1 > 0.5 {
        k |= KEY_DOWN;
    } else if d.1 < -0.5 {
        k |= KEY_UP;
    }
    k
}

fn dpad_dir(keys: u16) -> Option<Dir> {
    [
        (KEY_UP, Dir::Up),
        (KEY_DOWN, Dir::Down),
        (KEY_LEFT, Dir::Left),
        (KEY_RIGHT, Dir::Right),
    ]
    .into_iter()
    .find(|&(k, _)| keys & k != 0)
    .map(|(_, d)| d)
}

impl PadMapper {
    /// Stick (>= 0.6 tilt) or D-pad direction in 4 ways; the current direction is kept until the other axis clearly wins.
    fn arrow_stick_dir(&self, i: &PadInput) -> Option<ArrowDir> {
        let (x, y) = i.walk;
        if x * x + y * y >= ARROW_TILT * ARROW_TILT {
            let (ax, ay) = (x.abs(), y.abs());
            let horizontal = match self.arrow_dir {
                Some(ArrowDir::Left | ArrowDir::Right) => ax * ARROW_HYSTERESIS >= ay,
                Some(_) => ax > ay * ARROW_HYSTERESIS,
                None => ax >= ay,
            };
            return Some(match (horizontal, x < 0.0, y > 0.0) {
                (true, true, _) => ArrowDir::Left,
                (true, false, _) => ArrowDir::Right,
                (false, _, true) => ArrowDir::Up,
                (false, _, false) => ArrowDir::Down,
            });
        }
        match dpad_dir(i.keys) {
            Some(Dir::Left) => Some(ArrowDir::Left),
            Some(Dir::Right) => Some(ArrowDir::Right),
            Some(Dir::Up) => Some(ArrowDir::Up),
            Some(Dir::Down) => Some(ArrowDir::Down),
            None => None,
        }
    }

    /// The block arrow buttons on the touch screen (empty = none).
    pub fn set_arrows(&mut self, arrows: &[Arrow]) {
        if self.arrows != arrows {
            self.arrows.clear();
            self.arrows.extend_from_slice(arrows);
        }
    }

    /// Clickable rectangles of the touch screen right now (empty = none known: free cursor only).
    pub fn set_hotspots(&mut self, spots: &[Hotspot]) {
        if self.hotspots != spots {
            self.hotspots.clear();
            self.hotspots.extend_from_slice(spots);
        }
    }

    /// Link's position on the touch screen (`None` = unknown); the spin attack circles it.
    pub fn set_link(&mut self, at: Option<(u8, u8)>) {
        self.link = at.map(|(x, y)| (x as f32, y as f32));
    }
}

#[cfg(feature = "plain-window")]
impl Gamepad {
    /// See [`PadMapper::set_arrows`].
    pub fn set_arrows(&mut self, arrows: &[Arrow]) {
        self.mapper.set_arrows(arrows);
    }

    /// See [`PadMapper::set_hotspots`].
    pub fn set_hotspots(&mut self, spots: &[Hotspot]) {
        self.mapper.set_hotspots(spots);
    }

    /// See [`PadMapper::set_link`].
    pub fn set_link(&mut self, at: Option<(u8, u8)>) {
        self.mapper.set_link(at);
    }

    /// A message box is up (applies to the next `poll`).
    pub fn set_message(&mut self, up: bool) {
        self.message = up;
    }

    /// The game wants Link shaken (applies to the next `poll`, see [`ShakeActiveFn`]).
    pub fn set_shake(&mut self, on: bool) {
        self.shake = on;
    }
}

/// Pull of a trigger above which it counts as pressed. Pads such as the 8BitDo Ultimate 2 in XInput
/// mode report their triggers only as axes (ABS_Z / ABS_RZ, no BTN_TL2 / BTN_TR2), which `gilrs`
/// normalises to -1 (released) .. 1 (fully pulled).
#[cfg(feature = "plain-window")]
const TRIGGER_THRESHOLD: f32 = 0.2;

/// A trigger is pressed when its button is, or when its axis is pulled past the threshold.
#[cfg(feature = "plain-window")]
fn trigger(p: &gilrs::Gamepad<'_>, button: gilrs::Button, axis: gilrs::Axis) -> bool {
    p.is_pressed(button) || p.value(axis) > TRIGGER_THRESHOLD
}

/// The DS keys only the plain layout maps (see [`Gamepad::set_plain`]).
#[cfg(feature = "plain-window")]
fn plain_extra_keys(pressed: impl Fn(gilrs::Button) -> bool) -> u16 {
    use crate::input::{KEY_L, KEY_R, KEY_SELECT, KEY_X, KEY_Y};
    use gilrs::Button;
    [
        (Button::North, KEY_X),
        (Button::West, KEY_Y),
        (Button::LeftTrigger, KEY_L),
        (Button::RightTrigger, KEY_R),
        (Button::Select, KEY_SELECT),
    ]
    .into_iter()
    .filter(|&(b, _)| pressed(b))
    .fold(0, |keys, (_, k)| keys | k)
}

/// `gilrs`-backed pad reader. Works without a pad (and hot-plugs).
#[cfg(feature = "plain-window")]
pub struct Gamepad {
    gilrs: Option<gilrs::Gilrs>,
    mapper: PadMapper,
    message: bool,
    shake: bool,
    /// Plain DS layout (games played on the buttons), see [`Gamepad::set_plain`].
    plain: bool,
}

#[cfg(feature = "plain-window")]
impl Gamepad {
    /// Plain DS layout for games that are played on the buttons: every DS button has its pad button
    /// (North = X, West = Y, shoulders = L / R, Select), the left stick presses the D-pad everywhere,
    /// and the pen stays on the right stick + LT. No gesture, menu focus or microphone button.
    pub fn set_plain(&mut self) {
        self.plain = true;
        self.mapper.profile.walk_keys = true;
    }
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
        Gamepad {
            gilrs,
            mapper: PadMapper::new(profile),
            message: false,
            shake: false,
            plain: false,
        }
    }

    /// Drain pad events and compute this frame's output (all connected pads are merged).
    pub fn poll(&mut self, menu_screen: bool, banner: bool, train: bool) -> PadOutput {
        use gilrs::{Axis, Button, EventType};
        let Some(g) = self.gilrs.as_mut() else {
            return PadOutput::default();
        };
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
                (Button::South, KEY_A),
                (Button::East, KEY_B),
                (Button::Start, KEY_START),
            ];
            for (b, k) in map {
                if p.is_pressed(b) {
                    i.keys |= k;
                }
            }
            if self.plain {
                i.keys |= plain_extra_keys(|b| p.is_pressed(b));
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
            // Combat on the shoulders, the stylus on LT (left index while the right thumb moves the
            // cursor), X = microphone, Y = Menu, A/B = the game's A/B (interact, roll) and, in a menu,
            // confirm / back. R3 toggles cursor mode.
            let lt = trigger(&p, Button::LeftTrigger2, Axis::LeftZ);
            i.pen |= lt;
            i.lever_down |= lt;
            if self.plain {
                continue;
            }
            i.lever_up |= trigger(&p, Button::RightTrigger2, Axis::RightZ);
            i.whistle |= p.is_pressed(Button::RightTrigger);
            i.alt |= p.is_pressed(Button::Select);
            i.blow |= p.is_pressed(Button::West);
            i.spin |= p.is_pressed(Button::LeftTrigger);
            i.menu |= p.is_pressed(Button::North);
            i.confirm |= p.is_pressed(Button::South);
            i.back |= p.is_pressed(Button::East);
            i.toggle |= p.is_pressed(Button::RightThumb);
        }
        i.menu_screen = menu_screen && !self.plain;
        i.train = train;
        i.message = self.message;
        i.shake = self.shake;
        i.banner = banner;
        self.mapper.frame(&i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "plain-window")]
    #[test]
    fn plain_layout_maps_every_remaining_ds_key_by_position() {
        use crate::input::{KEY_L, KEY_R, KEY_SELECT, KEY_X, KEY_Y};
        use gilrs::Button;
        assert_eq!(plain_extra_keys(|_| false), 0);
        assert_eq!(
            plain_extra_keys(|_| true),
            KEY_X | KEY_Y | KEY_L | KEY_R | KEY_SELECT
        );
        assert_eq!(plain_extra_keys(|b| b == Button::North), KEY_X);
        assert_eq!(plain_extra_keys(|b| b == Button::West), KEY_Y);
    }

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
        let i = PadInput {
            keys: KEY_A | KEY_START,
            blow: true,
            ..Default::default()
        };
        let o = PadMapper::default().frame(&i);
        assert_eq!((o.keys, o.blow, o.touch), (KEY_A | KEY_START, true, None));
    }

    #[test]
    fn blow_survives_every_context_and_the_walking_stick() {
        // X is only the microphone: walking (to face a candle), menus, messages and the train never swallow or move it.
        let base = PadInput {
            blow: true,
            walk: (-1.0, 0.2),
            ..Default::default()
        };
        for i in [
            base.clone(),
            PadInput {
                menu_screen: true,
                ..base.clone()
            },
            PadInput {
                message: true,
                ..base.clone()
            },
            PadInput {
                banner: true,
                ..base.clone()
            },
            PadInput {
                train: true,
                ..base.clone()
            },
        ] {
            let mut m = PadMapper::new(PadProfile {
                walk_keys: true,
                ..PadProfile::default()
            });
            assert!(m.frame(&i).blow, "{i:?}");
        }
        // Releasing X releases the blow on the very next frame.
        let mut m = PadMapper::default();
        assert!(
            m.frame(&PadInput {
                blow: true,
                ..Default::default()
            })
            .blow
        );
        assert!(!m.frame(&PadInput::default()).blow);
    }

    fn walker() -> PadMapper {
        PadMapper::new(PadProfile {
            walk_keys: true,
            ..PadProfile::default()
        })
    }

    const DPAD: u16 = KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT;

    #[test]
    fn walk_stick_presses_the_dpad_keys_and_never_the_pen() {
        let mut m = walker();
        for (stick, keys) in [
            ((1.0, 0.0), KEY_RIGHT),
            ((-1.0, 0.0), KEY_LEFT),
            ((0.0, 1.0), KEY_UP),
            ((0.0, -1.0), KEY_DOWN),
            ((0.7, 0.7), KEY_UP | KEY_RIGHT),
            ((-0.7, 0.7), KEY_UP | KEY_LEFT),
            ((0.7, -0.7), KEY_DOWN | KEY_RIGHT),
            ((-0.7, -0.7), KEY_DOWN | KEY_LEFT),
            // 20 degrees off an axis still counts as that axis.
            ((1.0, 0.36), KEY_RIGHT),
        ] {
            let o = run(
                &mut m,
                PadInput {
                    walk: stick,
                    ..Default::default()
                },
                3,
            );
            assert_eq!((o.keys, o.touch), (keys, None), "stick {stick:?}");
        }
        // A barely tilted stick is inside the dead zone; so is a released one.
        let o = run(
            &mut m,
            PadInput {
                walk: (0.2, 0.1),
                ..Default::default()
            },
            10,
        );
        assert_eq!((o.keys, o.touch), (0, None));
    }

    #[test]
    fn walk_keys_add_to_the_real_buttons_and_only_when_the_game_walks_by_keys() {
        let mut m = walker();
        let o = m.frame(&PadInput {
            walk: (1.0, 0.0),
            keys: KEY_START | KEY_A,
            ..Default::default()
        });
        assert_eq!(o.keys, KEY_START | KEY_A | KEY_RIGHT);
        // The retail games walk by pen only: the stick does nothing there (and no pen either).
        let o = PadMapper::default().frame(&PadInput {
            walk: (1.0, 0.0),
            ..Default::default()
        });
        assert_eq!((o.keys, o.touch), (0, None));
    }

    #[test]
    fn the_left_stick_is_not_a_walk_key_while_it_drives_a_cursor() {
        let mut m = walker();
        m.frame(&PadInput {
            toggle: true,
            ..Default::default()
        });
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            3,
        );
        assert_eq!(o.keys & DPAD, 0);
    }

    #[test]
    fn full_tilt_crosses_the_screen_quickly() {
        let mut m = PadMapper::default();
        run(
            &mut m,
            PadInput {
                cursor: (1.0, 0.0),
                ..Default::default()
            },
            15,
        );
        let o = run(
            &mut m,
            PadInput {
                pen: true,
                ..Default::default()
            },
            1,
        );
        assert_eq!(o.touch.map(|t| t.0), Some(255));
    }

    #[test]
    fn cursor_moves_clamps_and_pen_uses_it() {
        let mut m = PadMapper::default();
        // Push the cursor far right and down: it clamps at the screen corner.
        run(
            &mut m,
            PadInput {
                cursor: (1.0, -1.0),
                ..Default::default()
            },
            200,
        );
        let o = run(
            &mut m,
            PadInput {
                pen: true,
                ..Default::default()
            },
            1,
        );
        assert_eq!(o.touch, Some((255, 191)));
        assert_eq!(o.cursor, Some((255, 191)));
    }

    #[test]
    fn pen_press_lasts_at_least_the_minimum_tap() {
        let mut m = PadMapper::default();
        let down = m.frame(&PadInput {
            pen: true,
            ..Default::default()
        });
        assert!(down.touch.is_some());
        let mut frames = 1;
        while m.frame(&PadInput::default()).touch.is_some() {
            frames += 1;
            assert!(frames < 100);
        }
        assert_eq!(frames, PEN_MIN_FRAMES as usize);
        // A long press is not extended past its release.
        run(
            &mut m,
            PadInput {
                pen: true,
                ..Default::default()
            },
            20,
        );
        assert_eq!(m.frame(&PadInput::default()).touch, None);
    }

    #[test]
    fn cursor_overlay_hides_after_a_while() {
        let mut m = PadMapper::default();
        assert!(run(
            &mut m,
            PadInput {
                cursor: (1.0, 0.0),
                ..Default::default()
            },
            1
        )
        .cursor
        .is_some());
        let o = run(
            &mut m,
            PadInput::default(),
            CURSOR_VISIBLE_FRAMES as usize + 1,
        );
        assert_eq!(o.cursor, None);
    }

    /// While the stick walks (D-pad key held), a gesture button draws a complete stroke starting from
    /// a pen-up state, and the walk keys stay held throughout (the pen is never used for walking).
    fn stroke_while_walking(press: PadInput, frames: usize) {
        let mut m = walker();
        let walk = PadInput {
            walk: (1.0, 0.0),
            ..Default::default()
        };
        let o = run(&mut m, walk, 10);
        assert_eq!(
            (o.keys, o.touch),
            (KEY_RIGHT, None),
            "walking = key down, pen up"
        );
        let mut seq = vec![m.frame(&PadInput {
            walk: walk.walk,
            ..press
        })];
        for _ in 0..40 {
            seq.push(m.frame(&walk));
        }
        assert!(
            seq.iter().all(|o| o.keys == KEY_RIGHT),
            "walk key held during the gesture"
        );
        let pen: Vec<_> = seq.iter().map(|o| o.touch).collect();
        assert!(
            pen[0].is_some(),
            "stroke starts at once: nothing to release first"
        );
        let run_len = pen.iter().take_while(|t| t.is_some()).count();
        assert_eq!(run_len, frames, "{pen:?}");
        assert!(
            pen[run_len..].iter().all(|t| t.is_none()),
            "walking does not bring the pen back"
        );
    }

    #[test]
    fn gestures_while_walking_are_complete_strokes_from_pen_up() {
        stroke_while_walking(
            PadInput {
                spin: true,
                ..Default::default()
            },
            SPIN_FRAMES as usize,
        );
        stroke_while_walking(
            PadInput {
                menu: true,
                ..Default::default()
            },
            TAP_FRAMES as usize,
        );
    }

    #[test]
    fn a_new_stroke_after_the_pen_was_used_gets_a_pen_up_gap() {
        let mut m = walker();
        run(
            &mut m,
            PadInput {
                pen: true,
                ..Default::default()
            },
            10,
        );
        let mut seq = vec![
            m.frame(&PadInput {
                spin: true,
                pen: true,
                ..Default::default()
            })
            .touch,
        ];
        for _ in 0..40 {
            seq.push(m.frame(&PadInput::default()).touch);
        }
        let first_up = seq.iter().position(|t| t.is_none()).expect("pen released");
        let gap = seq[first_up..].iter().take_while(|t| t.is_none()).count();
        assert!(gap >= PEN_GAP as usize, "{seq:?}");
    }

    #[test]
    fn a_stroke_from_rest_starts_without_delay() {
        let mut m = PadMapper::default();
        assert!(m
            .frame(&PadInput {
                spin: true,
                ..Default::default()
            })
            .touch
            .is_some());
    }

    #[test]
    fn focus_mode_shows_no_crosshair_until_the_free_cursor_is_used() {
        let mut m = nav_mapper();
        // Y taps the Menu button; the crosshair must stay hidden while the outline is shown.
        let o = nav(
            &mut m,
            PadInput {
                menu: true,
                ..Default::default()
            },
        );
        assert!(o.focus.is_some() && o.cursor.is_none());
        let o = nav(&mut m, PadInput::default());
        assert!(o.focus.is_some() && o.cursor.is_none());
        // Moving the free cursor with the right stick shows it again.
        let o = nav(
            &mut m,
            PadInput {
                cursor: (1.0, 0.0),
                ..Default::default()
            },
        );
        assert!(o.cursor.is_some());
    }

    #[test]
    fn a_held_gesture_button_draws_only_one_gesture() {
        let mut m = PadMapper::default();
        let held = PadInput {
            spin: true,
            ..Default::default()
        };
        let n = (0..60).filter(|_| m.frame(&held).touch.is_some()).count();
        assert_eq!(n, SPIN_FRAMES as usize);
    }

    #[test]
    fn spin_draws_a_closed_circle_around_link() {
        let mut m = PadMapper::default();
        m.set_link(Some((90, 120)));
        let c = (90.0, 120.0);
        let pts = draw(
            &mut m,
            PadInput {
                spin: true,
                ..Default::default()
            },
        );
        assert_eq!(pts.len(), SPIN_FRAMES as usize);
        for &p in &pts {
            assert!(
                (dist(p, c) - SPIN_RADIUS).abs() < 1.5,
                "{p:?} is {} from the centre",
                dist(p, c)
            );
        }
        // It covers all four sides and comes back past its start point.
        assert!(pts.iter().any(|p| p.0 as f32 > c.0 + 30.0));
        assert!(pts.iter().any(|p| (p.0 as f32) < c.0 - 30.0));
        assert!(pts.iter().any(|p| p.1 as f32 > c.1 + 30.0));
        assert!(pts.iter().any(|p| (p.1 as f32) < c.1 - 30.0));
        let (first, last) = (pts[0], *pts.last().unwrap());
        assert!(
            dist(first, (last.0 as f32, last.1 as f32)) < 25.0,
            "loop not closed"
        );
    }

    #[test]
    fn spin_ignores_the_free_cursor_and_defaults_to_the_screen_centre() {
        let mut m = PadMapper::default();
        run(
            &mut m,
            PadInput {
                cursor: (1.0, 0.0),
                ..Default::default()
            },
            5,
        );
        let o = m.frame(&PadInput {
            spin: true,
            ..Default::default()
        });
        // Link unknown: first point is straight above the screen centre, wherever the cursor is.
        assert_eq!(o.touch, Some((128, (96.0 - SPIN_RADIUS) as u8)));
    }

    #[test]
    fn the_spin_circle_still_encloses_link_at_the_screen_edge() {
        let mut m = PadMapper::default();
        m.set_link(Some((4, 188)));
        let pts = draw(
            &mut m,
            PadInput {
                spin: true,
                ..Default::default()
            },
        );
        assert_eq!(pts.len(), SPIN_FRAMES as usize);
        // The circle centre moved inwards (off-screen points would be clamped), but Link is well inside.
        let c = (SPIN_EDGE, 191.0 - SPIN_EDGE);
        assert!(
            dist((4, 188), c) < SPIN_RADIUS - 4.0,
            "{}",
            dist((4, 188), c)
        );
        assert!(
            pts.iter().any(|p| p.0 as f32 > c.0 + 30.0)
                && pts.iter().any(|p| (p.1 as f32) < c.1 - 30.0)
        );
    }

    #[test]
    fn menu_button_taps_the_menu_and_parks_the_cursor_on_it() {
        let mut m = PadMapper::new(PadProfile {
            menu: (225, 182),
            walk_keys: true,
            ..PadProfile::default()
        });
        let pts = draw(
            &mut m,
            PadInput {
                menu: true,
                ..Default::default()
            },
        );
        assert!(
            pts.len() >= TAP_FRAMES as usize && pts.iter().all(|&p| p == (225, 182)),
            "{pts:?}"
        );
        let o = run(&mut m, PadInput::default(), 1);
        assert_eq!(o.cursor, Some((225, 182)));
    }

    #[test]
    fn menu_button_follows_the_listed_hud_hotspot_on_either_side() {
        for spot in [
            Hotspot::new(0, 168, 56, 191),
            Hotspot::new(199, 168, 255, 191),
        ] {
            let mut m = PadMapper::new(PadProfile {
                menu: (225, 182),
                ..PadProfile::default()
            });
            m.set_hotspots(&[spot]);
            let want = spot.center();
            let pts = draw(
                &mut m,
                PadInput {
                    menu: true,
                    ..Default::default()
                },
            );
            assert!(
                pts.len() >= TAP_FRAMES as usize && pts.iter().all(|&p| p == want),
                "{pts:?} vs {want:?}"
            );
            assert_eq!(
                run(&mut m, PadInput::default(), 1).cursor,
                Some((want.0, want.1))
            );
        }
    }

    #[test]
    fn a_advances_a_dialogue_when_the_menu_button_is_on_the_right() {
        let mut m = PadMapper::new(PadProfile {
            menu: (10, 184),
            ..PadProfile::default()
        });
        m.set_hotspots(&[Hotspot::new(199, 168, 255, 191)]);
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        assert_eq!(nav(&mut m, PadInput::default()).focus, None);
        let mut pts: Vec<_> = nav(
            &mut m,
            PadInput {
                confirm: true,
                ..Default::default()
            },
        )
        .touch
        .into_iter()
        .collect();
        for _ in 0..20 {
            pts.extend(nav(&mut m, PadInput::default()).touch);
        }
        assert!(
            !pts.is_empty() && pts.iter().all(|&p| p == (128, 150)),
            "{pts:?}"
        );
    }

    #[test]
    fn y_activates_the_menu_hotspot_directly_without_the_pen() {
        let mut m = PadMapper::default();
        m.set_hotspots(&[Hotspot::new(0, 168, 56, 191).with_id(7)]);
        let o = m.frame(&PadInput {
            menu: true,
            ..Default::default()
        });
        assert_eq!(o.activate, Some(7));
        let mut pts: Vec<_> = o.touch.into_iter().collect();
        for _ in 0..30 {
            let o = m.frame(&PadInput::default());
            assert_eq!(o.activate, None, "edge triggered");
            pts.extend(o.touch);
        }
        assert!(pts.is_empty(), "the pen stays up: {pts:?}");
    }

    #[test]
    fn a_and_b_activate_the_focused_and_the_back_hotspot_by_id_else_tap() {
        let mut spots = menu_spots();
        spots[0] = spots[0].with_id(11);
        spots[3] = spots[3].with_id(12);
        let mut m = PadMapper::default();
        m.set_hotspots(&spots);
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        let o = nav(
            &mut m,
            PadInput {
                confirm: true,
                ..Default::default()
            },
        );
        assert_eq!((o.activate, o.touch), (Some(11), None));
        nav(&mut m, PadInput::default());
        let o = nav(
            &mut m,
            PadInput {
                back: true,
                ..Default::default()
            },
        );
        assert_eq!((o.activate, o.touch), (Some(12), None));
        // The hotspot without an id still gets the pen tap.
        nav(&mut m, PadInput::default());
        nav(
            &mut m,
            PadInput {
                walk: (0.0, -1.0),
                ..Default::default()
            },
        );
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            20,
        );
        let pts = click_path(
            &mut m,
            PadInput {
                confirm: true,
                ..Default::default()
            },
        );
        assert!(!pts.is_empty());
    }

    #[test]
    fn a_banner_over_the_world_keeps_the_walk_keys_but_a_dialogue_or_menu_does_not() {
        let hud = [Hotspot::new(0, 167, 52, 191)];
        let banner = PadInput {
            menu_screen: true,
            banner: true,
            walk: (0.0, 1.0),
            ..Default::default()
        };
        let mut m = walker();
        m.set_hotspots(&hud);
        assert_eq!(
            run(&mut m, banner, CONTEXT_DEBOUNCE_FRAMES as usize + 2).keys & KEY_UP,
            KEY_UP,
            "walks under the banner"
        );
        // A message box on top of it is a dialogue.
        assert_eq!(
            run(
                &mut m,
                PadInput {
                    message: true,
                    ..banner
                },
                CONTEXT_DEBOUNCE_FRAMES as usize + 2
            )
            .keys
                & KEY_UP,
            0
        );
        // Widgets of its own: a menu.
        let mut m = walker();
        m.set_hotspots(&menu_spots());
        assert_eq!(
            run(&mut m, banner, CONTEXT_DEBOUNCE_FRAMES as usize + 2).keys & KEY_UP,
            0
        );
        // The HUD Menu button vanishes (Link walks under it): still the world.
        let mut m = walker();
        m.set_hotspots(&hud);
        run(&mut m, banner, CONTEXT_DEBOUNCE_FRAMES as usize + 2);
        m.set_hotspots(&[]);
        assert_eq!(
            run(&mut m, banner, CONTEXT_DEBOUNCE_FRAMES as usize + 2).keys & KEY_UP,
            KEY_UP
        );
        let mut m = walker();
        assert_eq!(
            run(&mut m, banner, CONTEXT_DEBOUNCE_FRAMES as usize + 2).keys & KEY_UP,
            KEY_UP
        );
        // Not banner-sized (dialogue box): menu context as before.
        let mut m = walker();
        m.set_hotspots(&hud);
        assert_eq!(
            run(
                &mut m,
                PadInput {
                    banner: false,
                    ..banner
                },
                CONTEXT_DEBOUNCE_FRAMES as usize + 2
            )
            .keys
                & KEY_UP,
            0
        );
    }

    #[test]
    fn a_message_box_over_a_live_screen_suspends_focus_and_forwards_a_and_b() {
        let mut m = PadMapper::new(PadProfile {
            dialogue_keys: true,
            ..PadProfile::default()
        });
        m.set_hotspots(&menu_spots());
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        assert!(
            nav(&mut m, PadInput::default()).focus.is_some(),
            "focus navigation without a message"
        );
        let up = PadInput {
            message: true,
            ..Default::default()
        };
        let o = nav(
            &mut m,
            PadInput {
                confirm: true,
                keys: KEY_A,
                ..up
            },
        );
        assert_eq!((o.focus, o.touch, o.activate), (None, None, None));
        assert_eq!(o.keys & KEY_A, KEY_A, "A reaches the text box");
        let o = nav(
            &mut m,
            PadInput {
                back: true,
                keys: KEY_B,
                ..up
            },
        );
        assert_eq!((o.touch, o.activate), (None, None));
        assert_eq!(o.keys & KEY_B, KEY_B);
        // The message went away: the focus is re-acquired.
        assert!(nav(&mut m, PadInput::default()).focus.is_some());
    }

    #[test]
    fn a_modal_widget_makes_the_world_a_menu_for_focus_navigation() {
        let mut m = PadMapper::default();
        let bar: Vec<Hotspot> = vec![
            Hotspot::new(0, 162, 18, 191).with_modal().with_id(6),
            Hotspot::new(24, 167, 63, 191).with_modal().with_id(7),
            Hotspot::new(102, 162, 138, 191).with_modal().with_id(8),
        ];
        m.set_hotspots(&bar);
        // The 3D world is still on the touch screen (menu_screen false) but the bar takes the stick.
        run(
            &mut m,
            PadInput::default(),
            CONTEXT_DEBOUNCE_FRAMES as usize + 1,
        );
        assert!(m.frame(&PadInput::default()).focus.is_some());
        let o = m.frame(&PadInput {
            confirm: true,
            ..Default::default()
        });
        assert_eq!(o.touch, None);
        assert!(o.activate.is_some());
    }

    #[test]
    fn the_menu_button_left_after_the_bar_closed_does_not_keep_the_cursor_mode() {
        let mut m = walker();
        let bar: Vec<Hotspot> = vec![
            Hotspot::new(0, 162, 18, 191).with_modal().with_id(6),
            Hotspot::new(24, 167, 63, 191).with_modal().with_id(7),
            Hotspot::new(102, 162, 138, 191).with_modal().with_id(8),
        ];
        m.set_hotspots(&bar);
        run(
            &mut m,
            PadInput::default(),
            CONTEXT_DEBOUNCE_FRAMES as usize + 1,
        );
        assert!(m.frame(&PadInput::default()).focus.is_some());
        // The bar is gone; the game lists its HUD Menu button, still a modal-class widget.
        m.set_hotspots(&[Hotspot::new(0, 165, 56, 191).with_modal().with_id(9)]);
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize + 2,
        );
        assert_eq!((o.keys & DPAD, o.touch, o.focus), (KEY_RIGHT, None, None));
        assert_eq!(o.cursor, None, "no stylus cursor");
    }

    #[test]
    fn rt_uses_the_item_and_rb_cycles_it_once_per_press_on_foot_only() {
        let mut m = walker();
        let rt = PadInput {
            lever_up: true,
            ..Default::default()
        };
        assert!(m.frame(&rt).item.use_item, "edge on the press");
        assert!(!run(&mut m, rt, 5).item.use_item, "held: no repeat");
        m.frame(&PadInput::default());
        assert!(m.frame(&rt).item.use_item, "next press");
        // RB next, Select + RB previous; a held button does not repeat.
        m.frame(&PadInput::default());
        assert_eq!(
            m.frame(&PadInput {
                whistle: true,
                ..Default::default()
            })
            .item
            .swap,
            1
        );
        assert_eq!(
            run(
                &mut m,
                PadInput {
                    whistle: true,
                    ..Default::default()
                },
                4
            )
            .item
            .swap,
            0
        );
        m.frame(&PadInput::default());
        assert_eq!(
            m.frame(&PadInput {
                whistle: true,
                alt: true,
                ..Default::default()
            })
            .item
            .swap,
            -1
        );
        // RT does not touch the DS keys or the pen.
        m.frame(&PadInput::default());
        let o = m.frame(&rt);
        assert_eq!((o.keys, o.touch), (0, None));
        // The train's RT / RB are its own (lever, whistle); a menu or a message box owns the buttons too.
        for i in [
            PadInput { train: true, ..rt },
            PadInput {
                menu_screen: true,
                ..rt
            },
            PadInput {
                message: true,
                ..rt
            },
            PadInput { pen: true, ..rt },
        ] {
            let mut m = walker();
            run(
                &mut m,
                PadInput {
                    menu_screen: i.menu_screen,
                    ..Default::default()
                },
                CONTEXT_DEBOUNCE_FRAMES as usize + 1,
            );
            assert!(!m.frame(&i).item.use_item, "{i:?}");
        }
    }

    #[test]
    fn the_item_pen_delta_is_a_slower_step_than_the_free_cursor_of_the_right_stick() {
        let mut m = walker();
        assert_eq!(m.frame(&PadInput::default()).item.delta, (0.0, 0.0));
        assert_eq!(
            m.frame(&PadInput {
                cursor: (0.1, 0.1),
                ..Default::default()
            })
            .item
            .delta,
            (0.0, 0.0)
        );
        // Full tilt up: ITEM_PEN_SPEED pixels toward the top of the screen (y down: negative).
        let d = m
            .frame(&PadInput {
                cursor: (0.0, 1.0),
                ..Default::default()
            })
            .item
            .delta;
        assert!(
            d.0.abs() < 1e-5 && (d.1 + ITEM_PEN_SPEED).abs() < 1e-4,
            "{d:?}"
        );
        let d = m
            .frame(&PadInput {
                cursor: (0.6, 0.0),
                ..Default::default()
            })
            .item
            .delta;
        assert!(d.0 > 0.0 && d.0 < ITEM_PEN_SPEED && d.1 == 0.0, "{d:?}");
        // Same dead zone and response curve as the free cursor, at ITEM_PEN_SPEED / CURSOR_SPEED of its step.
        let mut c = walker();
        let before = c.cursor;
        let o = c.frame(&PadInput {
            cursor: (1.0, 0.0),
            ..Default::default()
        });
        assert!(
            ((c.cursor.0 - before.0) * ITEM_PEN_SPEED / CURSOR_SPEED - o.item.delta.0).abs() < 1e-4
        );
    }

    #[test]
    fn rt_held_is_a_level_that_survives_the_menu_context_but_not_the_train() {
        let mut m = walker();
        let rt = PadInput {
            lever_up: true,
            ..Default::default()
        };
        assert!(m.frame(&rt).item.held);
        assert!(
            run(
                &mut m,
                PadInput {
                    menu_screen: true,
                    ..rt
                },
                30
            )
            .item
            .held,
            "bombchu view etc."
        );
        assert!(!m.frame(&PadInput { train: true, ..rt }).item.held);
        assert!(!m.frame(&PadInput::default()).item.held);
    }

    #[test]
    fn hud_item_buttons_never_take_the_stick() {
        // PH: with an item equipped the game lists its item icon (and, after the item bar was used, the Items button) as widgets.
        let mut m = walker();
        m.set_hotspots(&[Hotspot::new(228, 0, 255, 28).with_hud().with_id(1)]);
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize + 5,
        );
        assert_eq!(
            (o.keys & DPAD, o.touch, o.focus, o.cursor),
            (KEY_RIGHT, None, None, None)
        );
        m.set_hotspots(&[
            Hotspot::new(228, 0, 255, 28).with_hud().with_id(1),
            Hotspot::new(0, 165, 56, 191).with_modal().with_id(2),
            Hotspot::new(201, 165, 255, 191).with_hud().with_id(3),
        ]);
        let o = run(
            &mut m,
            PadInput {
                walk: (0.0, 1.0),
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize + 5,
        );
        assert_eq!((o.keys & DPAD, o.focus), (KEY_UP, None));
        // A real menu (the bar's own buttons) still takes it.
        m.set_hotspots(&[
            Hotspot::new(228, 0, 255, 28).with_hud().with_id(1),
            Hotspot::new(0, 162, 18, 191).with_modal().with_id(4),
            Hotspot::new(102, 162, 138, 191).with_modal().with_id(5),
        ]);
        let o = run(
            &mut m,
            PadInput::default(),
            CONTEXT_DEBOUNCE_FRAMES as usize + 2,
        );
        assert!(o.focus.is_some());
    }

    #[test]
    fn a_reported_message_box_is_advanced_by_the_keys_wherever_the_cursor_is_without_the_profile_flag(
    ) {
        // PH profile: no blanket dialogue keys, only the message probe.
        let mut m = PadMapper::new(PadProfile::default());
        m.set_hotspots(&[Hotspot::new(0, 167, 52, 191)]);
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        // The free cursor was moved far from the box.
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                cursor: (1.0, 0.0),
                ..Default::default()
            },
            5,
        );
        let up = PadInput {
            menu_screen: true,
            message: true,
            ..Default::default()
        };
        let o = m.frame(&PadInput {
            confirm: true,
            keys: KEY_A,
            ..up
        });
        assert_eq!((o.touch, o.activate), (None, None));
        assert_eq!(o.keys & KEY_A, KEY_A);
        assert!(run(&mut m, up, 30).touch.is_none(), "no pen tap follows");
        // Without a reported message and without the profile flag, A still taps the text box (unknown screens).
        let mut m = PadMapper::new(PadProfile::default());
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        let mut pts: Vec<_> = m
            .frame(&PadInput {
                menu_screen: true,
                confirm: true,
                ..Default::default()
            })
            .touch
            .into_iter()
            .collect();
        for _ in 0..20 {
            pts.extend(
                m.frame(&PadInput {
                    menu_screen: true,
                    ..Default::default()
                })
                .touch,
            );
        }
        assert!(!pts.is_empty());
    }

    #[test]
    fn a_between_two_boxes_of_a_conversation_never_taps_the_world() {
        // A conversation: world, box, a gap where the probe is false on a menu-looking touch screen, next box.
        let mut m = PadMapper::new(PadProfile::default());
        run(&mut m, PadInput::default(), 5);
        let up = PadInput {
            menu_screen: true,
            message: true,
            ..Default::default()
        };
        run(&mut m, up, 30);
        let gap = PadInput {
            menu_screen: true,
            ..Default::default()
        };
        let mut pts = Vec::new();
        for n in 0..(QUIET_FRAMES as usize - 5) {
            let o = m.frame(&PadInput {
                confirm: n % 8 == 0,
                keys: if n % 8 == 0 { KEY_A } else { 0 },
                ..gap
            });
            pts.extend(o.touch);
            if n % 8 == 0 {
                assert_eq!(o.keys & KEY_A, KEY_A, "A reaches the game as a key");
            }
        }
        assert!(pts.is_empty(), "no phantom pen in the gap: {pts:?}");
        // A screen that has been a menu for a long time without anything (title screen) still takes the tap.
        run(&mut m, gap, 20);
        let mut pts: Vec<_> = m
            .frame(&PadInput {
                confirm: true,
                ..gap
            })
            .touch
            .into_iter()
            .collect();
        pts.extend((0..20).filter_map(|_| m.frame(&gap).touch));
        assert!(!pts.is_empty());
    }

    #[test]
    fn dialogue_keys_forward_a_and_b_instead_of_tapping_the_text_box() {
        let mut m = PadMapper::new(PadProfile {
            dialogue_keys: true,
            ..PadProfile::default()
        });
        m.set_hotspots(&[Hotspot::new(200, 168, 255, 191).with_id(5)]);
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        let o = nav(
            &mut m,
            PadInput {
                confirm: true,
                keys: KEY_A | KEY_B,
                ..Default::default()
            },
        );
        assert_eq!(o.keys & (KEY_A | KEY_B), KEY_A | KEY_B);
        assert_eq!((o.touch, o.activate), (None, None));
        assert!(run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            20
        )
        .touch
        .is_none());
    }

    #[test]
    fn a_menu_screen_turns_the_left_stick_into_a_cursor_and_a_into_a_click() {
        let mut m = walker();
        let menu = |walk| PadInput {
            walk,
            menu_screen: true,
            ..Default::default()
        };
        // Debounced: the first frames of the menu screen still walk.
        let o = run(&mut m, menu((1.0, 0.0)), 3);
        assert_eq!((o.keys, o.touch), (KEY_RIGHT, None));
        let o = run(&mut m, menu((1.0, 0.0)), CONTEXT_DEBOUNCE_FRAMES as usize);
        assert_eq!((o.keys & DPAD, o.touch), (0, None));
        let c = o.cursor.expect("cursor visible in a menu");
        assert!(c.0 > 128, "{c:?}");
        // A clicks at the cursor for the minimum tap duration.
        let mut pts = vec![
            m.frame(&PadInput {
                confirm: true,
                menu_screen: true,
                ..Default::default()
            })
            .touch,
        ];
        pts.extend((0..20).map(|_| m.frame(&menu((0.0, 0.0))).touch));
        let clicks: Vec<_> = pts.iter().flatten().collect();
        assert_eq!(clicks.len(), TAP_FRAMES as usize);
        assert!(
            clicks.iter().all(|&&p| p == (c.0, c.1)),
            "{clicks:?} vs {c:?}"
        );
        // Spin is disabled in menus.
        let o = m.frame(&PadInput {
            spin: true,
            menu_screen: true,
            ..Default::default()
        });
        assert_eq!(o.touch, None);
        // Back to the 3D world: walking again.
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        assert_eq!((o.keys, o.touch), (KEY_RIGHT, None));
    }

    #[test]
    fn a_short_menu_flicker_does_not_change_the_mode() {
        let mut m = walker();
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize - 1,
        );
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            1,
        );
        assert_eq!(o.keys, KEY_RIGHT);
    }

    #[test]
    fn toggle_switches_between_walking_and_cursor_mode() {
        let mut m = walker();
        m.frame(&PadInput {
            toggle: true,
            ..Default::default()
        });
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            3,
        );
        assert_eq!((o.keys & DPAD, o.touch), (0, None));
        assert!(o.cursor.unwrap().0 > 128);
        m.frame(&PadInput::default());
        m.frame(&PadInput {
            toggle: true,
            ..Default::default()
        });
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            1,
        );
        assert_eq!(o.keys, KEY_RIGHT);
    }

    /// File-select like screen: two big buttons, a small one, and the back corner.
    fn menu_spots() -> Vec<Hotspot> {
        let mut back = Hotspot::new(0, 162, 29, 191);
        back.back = true;
        vec![
            Hotspot::new(17, 42, 241, 94),
            Hotspot::new(17, 100, 241, 152),
            Hotspot::new(50, 156, 208, 186),
            back,
        ]
    }

    /// A mapper in a menu context with `menu_spots`, debounce already elapsed.
    fn nav_mapper() -> PadMapper {
        let mut m = PadMapper::default();
        m.set_hotspots(&menu_spots());
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        m
    }

    fn nav(m: &mut PadMapper, i: PadInput) -> PadOutput {
        m.frame(&PadInput {
            menu_screen: true,
            ..i
        })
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
        assert_eq!(
            o.focus,
            Some(Hotspot::new(17, 42, 241, 94)),
            "first button focused on entry"
        );
        // Left stick down, then released, then D-pad down: two jumps.
        let o = nav(
            &mut m,
            PadInput {
                walk: (0.0, -1.0),
                ..Default::default()
            },
        );
        assert_eq!(o.focus, Some(Hotspot::new(17, 100, 241, 152)));
        nav(&mut m, PadInput::default());
        let o = nav(
            &mut m,
            PadInput {
                keys: KEY_DOWN,
                ..Default::default()
            },
        );
        assert_eq!(o.focus, Some(Hotspot::new(50, 156, 208, 186)));
        assert_eq!(o.keys & KEY_DOWN, 0, "D-pad is consumed by the focus");
        // The left stick no longer moves a free cursor.
        assert_eq!(o.touch, None);
        // A presses the centre of the focused button for at least the minimum tap time.
        let pts = click_path(
            &mut m,
            PadInput {
                confirm: true,
                keys: KEY_A,
                ..Default::default()
            },
        );
        assert_eq!(pts.len(), TAP_FRAMES as usize);
        assert!(pts.iter().all(|&p| p == (129, 171)), "{pts:?}");
    }

    #[test]
    fn b_clicks_the_back_hotspot_and_does_nothing_without_one() {
        let mut m = nav_mapper();
        let pts = click_path(
            &mut m,
            PadInput {
                back: true,
                ..Default::default()
            },
        );
        assert_eq!(pts.len(), TAP_FRAMES as usize);
        assert!(pts.iter().all(|&p| p == (14, 176)), "{pts:?}");
        let mut no_back = menu_spots();
        no_back.pop();
        m.set_hotspots(&no_back);
        assert!(click_path(
            &mut m,
            PadInput {
                back: true,
                ..Default::default()
            }
        )
        .is_empty());
    }

    #[test]
    fn l3_and_missing_hotspots_fall_back_to_the_free_cursor() {
        // L3 forces cursor mode: the left stick moves the cursor, no focus outline.
        let mut m = nav_mapper();
        m.frame(&PadInput {
            toggle: true,
            menu_screen: true,
            ..Default::default()
        });
        nav(&mut m, PadInput::default());
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                menu_screen: true,
                ..Default::default()
            },
            3,
        );
        assert_eq!(o.focus, None);
        assert!(o.cursor.unwrap().0 > 128);
        // Without hotspots (no provider / unknown screen) the old behaviour stays.
        let mut m = PadMapper::default();
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                menu_screen: true,
                ..Default::default()
            },
            3,
        );
        assert_eq!(o.focus, None);
        assert!(o.cursor.unwrap().0 > 128);
    }

    #[test]
    fn walking_in_the_3d_world_ignores_hotspots() {
        let mut m = walker();
        m.set_hotspots(&menu_spots());
        let o = run(
            &mut m,
            PadInput {
                walk: (1.0, 0.0),
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        assert_eq!((o.keys, o.touch, o.focus), (KEY_RIGHT, None, None));
    }

    /// A dialogue box on the touch screen: the 3D world is gone, only the HUD's Menu button is alive.
    fn dialogue_mapper() -> PadMapper {
        let mut m = PadMapper::default();
        m.set_hotspots(&[Hotspot::new(0, 170, 50, 191)]);
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        m
    }

    #[test]
    fn a_advances_a_dialogue_box_instead_of_pressing_the_hud_menu_button() {
        let mut m = dialogue_mapper();
        let o = nav(&mut m, PadInput::default());
        assert_eq!(o.focus, None, "no focus outline over a dialogue");
        let first = nav(
            &mut m,
            PadInput {
                confirm: true,
                keys: KEY_A,
                ..Default::default()
            },
        );
        assert_eq!(
            first.keys & KEY_A,
            0,
            "the tap replaces the A key (no double advance)"
        );
        let mut pts: Vec<_> = first.touch.into_iter().collect();
        for _ in 0..20 {
            pts.extend(nav(&mut m, PadInput::default()).touch);
        }
        assert_eq!(pts.len(), TAP_FRAMES as usize);
        assert!(
            pts.iter().all(|&p| p == (128, 150)),
            "taps the text box, not the Menu button: {pts:?}"
        );
    }

    #[test]
    fn a_menu_with_other_buttons_next_to_the_hud_menu_button_is_still_navigated() {
        let mut m = PadMapper::default();
        m.set_hotspots(&[
            Hotspot::new(0, 170, 50, 191),
            Hotspot::new(60, 160, 120, 190),
        ]);
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        let o = nav(&mut m, PadInput::default());
        assert!(o.focus.is_some());
    }

    #[test]
    fn a_clicks_the_cursor_once_the_player_moved_it_in_a_dialogue() {
        let mut m = dialogue_mapper();
        run(
            &mut m,
            PadInput {
                cursor: (1.0, 0.0),
                menu_screen: true,
                ..Default::default()
            },
            3,
        );
        let c = m.cursor;
        let pts = click_path(
            &mut m,
            PadInput {
                confirm: true,
                ..Default::default()
            },
        );
        assert!(
            pts.iter()
                .all(|&p| p == (c.0.round() as u8, c.1.round() as u8)),
            "{pts:?} vs {c:?}"
        );
    }

    fn arrow(x: u8, dir: ArrowDir) -> Arrow {
        Arrow {
            rect: Hotspot::new(x, 79, x + 32, 111),
            dir,
        }
    }

    fn arrow_mapper() -> PadMapper {
        let mut m = walker();
        m.set_arrows(&[arrow(66, ArrowDir::Left), arrow(162, ArrowDir::Right)]);
        m
    }

    #[test]
    fn the_stick_taps_the_matching_block_arrow_and_keeps_walking() {
        let mut m = arrow_mapper();
        let o = m.frame(&PadInput {
            walk: (-1.0, 0.0),
            ..Default::default()
        });
        assert_eq!(o.touch, Some((82, 95)), "left arrow centre");
        assert_eq!(o.keys & KEY_LEFT, KEY_LEFT, "the walk key stays");
        let mut pen = vec![o.touch];
        for _ in 0..12 {
            pen.push(
                m.frame(&PadInput {
                    walk: (-1.0, 0.0),
                    ..Default::default()
                })
                .touch,
            );
        }
        let down = pen.iter().take_while(|t| t.is_some()).count();
        assert_eq!(down, TAP_FRAMES as usize, "{pen:?}");
        // Right instead: the other button, after the pen was released.
        run(&mut m, PadInput::default(), 3);
        let o = m.frame(&PadInput {
            walk: (1.0, 0.0),
            ..Default::default()
        });
        assert_eq!(o.touch, Some((178, 95)));
    }

    #[test]
    fn no_arrow_in_that_direction_or_a_small_tilt_or_a_menu_taps_nothing() {
        let mut m = arrow_mapper();
        assert_eq!(
            m.frame(&PadInput {
                walk: (0.0, 1.0),
                ..Default::default()
            })
            .touch,
            None,
            "no up arrow"
        );
        let mut m = arrow_mapper();
        assert_eq!(
            m.frame(&PadInput {
                walk: (-0.5, 0.0),
                ..Default::default()
            })
            .touch,
            None,
            "tilt below 0.6"
        );
        let mut m = arrow_mapper();
        run(
            &mut m,
            PadInput {
                menu_screen: true,
                ..Default::default()
            },
            CONTEXT_DEBOUNCE_FRAMES as usize,
        );
        assert_eq!(
            m.frame(&PadInput {
                walk: (-1.0, 0.0),
                menu_screen: true,
                ..Default::default()
            })
            .touch,
            None
        );
    }

    #[test]
    fn the_dpad_works_too_and_a_held_stick_taps_again_later_without_flipping_axes_on_a_diagonal() {
        let mut m = arrow_mapper();
        let o = m.frame(&PadInput {
            keys: KEY_RIGHT,
            ..Default::default()
        });
        assert_eq!(o.touch, Some((178, 95)));
        // Held for a long time: taps again.
        let taps = (0..80)
            .filter(|_| {
                m.frame(&PadInput {
                    keys: KEY_RIGHT,
                    ..Default::default()
                })
                .touch
                .is_some()
                    && true
            })
            .count();
        assert!(taps >= 2 * TAP_FRAMES as usize, "{taps}");
        // A slightly diagonal stick keeps its horizontal direction (hysteresis) instead of flipping to up/down.
        let mut m = arrow_mapper();
        m.frame(&PadInput {
            walk: (1.0, 0.0),
            ..Default::default()
        });
        assert_eq!(
            m.arrow_stick_dir(&PadInput {
                walk: (0.7, 0.8),
                ..Default::default()
            }),
            Some(ArrowDir::Right)
        );
        assert_eq!(
            m.arrow_stick_dir(&PadInput {
                walk: (0.3, 0.95),
                ..Default::default()
            }),
            Some(ArrowDir::Up)
        );
    }

    fn tr(i: PadInput) -> PadInput {
        PadInput { train: true, ..i }
    }

    #[test]
    fn train_right_stick_looks_around_and_does_not_move_the_cursor() {
        let mut m = PadMapper::default();
        let o = m.frame(&tr(PadInput {
            cursor: (1.0, 0.0),
            ..Default::default()
        }));
        assert_eq!(o.train.map(|c| c.camera), Some((1.0, 0.0)));
        assert_eq!(o.cursor, None, "no free cursor in the train");
        let o = m.frame(&tr(PadInput {
            cursor: (0.0, -1.0),
            ..Default::default()
        }));
        assert_eq!(o.train.map(|c| c.camera), Some((0.0, -1.0)));
        // Inside the dead zone nothing is commanded; the camera is a level (every frame while tilted).
        assert_eq!(
            m.frame(&tr(PadInput {
                cursor: (0.1, 0.1),
                ..Default::default()
            }))
            .train,
            None
        );
        let half = m
            .frame(&tr(PadInput {
                cursor: (0.6, 0.0),
                ..Default::default()
            }))
            .train
            .unwrap()
            .camera;
        assert!(half.0 > 0.4 && half.0 < 0.6 && half.1 == 0.0, "{half:?}");
        // Outside the train the right stick is still the free cursor and no camera is commanded.
        let o = m.frame(&PadInput {
            cursor: (1.0, 0.0),
            ..Default::default()
        });
        assert_eq!(o.train, None);
        assert!(o.cursor.is_some());
    }

    #[test]
    fn train_lever_is_edge_triggered_then_repeats_while_held() {
        let mut m = PadMapper::default();
        let up = tr(PadInput {
            lever_up: true,
            ..Default::default()
        });
        let fired: Vec<usize> = (0..70)
            .filter(|_| true)
            .map(|_| m.frame(&up).train)
            .enumerate()
            .filter_map(|(n, c)| {
                c.map(|c| {
                    assert_eq!(
                        c,
                        TrainCmd {
                            lever: 1,
                            ..Default::default()
                        }
                    );
                    n
                })
            })
            .collect();
        assert_eq!(fired, vec![0, 25, 37, 49, 61]);
        assert_eq!(m.frame(&tr(PadInput::default())).train, None);
        assert_eq!(m.frame(&up).train.map(|c| c.lever), Some(1));
    }

    #[test]
    fn train_left_stick_is_a_steering_level_unless_a_menu_or_a_message_owns_it() {
        let mut m = PadMapper::default();
        let c = m
            .frame(&tr(PadInput {
                walk: (0.0, 1.0),
                ..Default::default()
            }))
            .train
            .unwrap();
        assert!(c.steer.0 == 0.0 && c.steer.1 > 0.9, "{c:?}");
        let half = m
            .frame(&tr(PadInput {
                walk: (0.6, 0.0),
                ..Default::default()
            }))
            .train
            .unwrap()
            .steer;
        assert!(half.0 > 0.3 && half.0 < 0.7 && half.1 == 0.0, "{half:?}");
        // Dead zone: nothing.
        assert_eq!(
            m.frame(&tr(PadInput {
                walk: (0.1, 0.05),
                ..Default::default()
            }))
            .train,
            None
        );
        // A message box keeps the stick out of the steering.
        let c = m
            .frame(&tr(PadInput {
                walk: (0.0, 1.0),
                message: true,
                ..Default::default()
            }))
            .train;
        assert_eq!(c.map(|c| c.steer), None);
        // So does a menu focus (the sea chart's back arrow, a modal widget).
        let mut m = PadMapper::default();
        m.set_hotspots(&[
            Hotspot::new(0, 162, 18, 191).with_modal().with_id(6),
            Hotspot::new(102, 162, 138, 191).with_modal().with_id(8),
        ]);
        let o = run(
            &mut m,
            tr(PadInput {
                walk: (0.0, 1.0),
                ..Default::default()
            }),
            CONTEXT_DEBOUNCE_FRAMES as usize + 3,
        );
        assert!(o.focus.is_some());
        assert_eq!(o.train.map(|c| c.steer), None);
        // Outside the train the stick is not a steering command.
        let mut m = PadMapper::default();
        assert_eq!(
            m.frame(&PadInput {
                walk: (0.0, 1.0),
                ..Default::default()
            })
            .train,
            None
        );
    }

    #[test]
    fn a_notification_over_the_cockpit_does_not_take_the_stick_but_a_blocking_message_does() {
        // The touch screen looks like a menu (a box over the 3D view), no widget but the HUD button, the game reports no blocking message:
        // the stick keeps steering, the shoulder / trigger commands keep working and no cursor appears.
        let mut m = PadMapper::default();
        m.set_hotspots(&[Hotspot::new(208, 170, 255, 191).with_modal().with_id(9)]);
        let note = tr(PadInput {
            menu_screen: true,
            walk: (0.0, 1.0),
            ..Default::default()
        });
        let o = run(&mut m, note, CONTEXT_DEBOUNCE_FRAMES as usize + 5);
        let c = o.train.expect("steering continues");
        assert!(c.steer.1 > 0.9, "{c:?}");
        assert_eq!(o.cursor, None);
        let o = m.frame(&tr(PadInput {
            menu_screen: true,
            walk: (0.0, 1.0),
            lever_up: true,
            whistle: true,
            ..Default::default()
        }));
        let c = o.train.unwrap();
        assert!(c.lever == 1 && c.whistle && c.steer.1 > 0.9, "{c:?}");
        // A blocking message (the game pauses the ship) keeps taking the stick.
        let o = m.frame(&tr(PadInput {
            menu_screen: true,
            message: true,
            walk: (0.0, 1.0),
            ..Default::default()
        }));
        assert_eq!(o.train.map(|c| c.steer), None);
    }

    #[test]
    fn train_lt_lowers_the_lever_and_is_not_the_pen() {
        let mut m = PadMapper::default();
        let o = m.frame(&tr(PadInput {
            pen: true,
            lever_down: true,
            ..Default::default()
        }));
        assert_eq!(o.train.map(|c| c.lever), Some(-1));
        assert_eq!(o.touch, None);
        let o = run(
            &mut m,
            tr(PadInput {
                pen: true,
                lever_down: true,
                ..Default::default()
            }),
            5,
        );
        assert_eq!(o.touch, None);
        // Outside the train LT is still the pen and nothing is commanded.
        let mut m = PadMapper::default();
        let o = run(
            &mut m,
            PadInput {
                pen: true,
                lever_down: true,
                lever_up: true,
                whistle: true,
                ..Default::default()
            },
            3,
        );
        assert!(o.touch.is_some());
        assert_eq!(o.train, None);
    }

    #[test]
    fn train_whistle_is_a_level_while_rb_is_held() {
        let mut m = PadMapper::default();
        let w = tr(PadInput {
            whistle: true,
            ..Default::default()
        });
        for _ in 0..5 {
            assert_eq!(m.frame(&w).train.map(|c| c.whistle), Some(true));
        }
        assert_eq!(m.frame(&tr(PadInput::default())).train, None);
        assert_eq!(m.frame(&w).train.map(|c| c.whistle), Some(true));
    }

    #[test]
    fn train_switch_follows_stick_and_dpad_edges_and_the_walk_keys_stay_off() {
        let mut m = walker();
        let left = tr(PadInput {
            walk: (-0.9, 0.1),
            ..Default::default()
        });
        let o = m.frame(&left);
        assert_eq!(o.train.and_then(|c| c.switch), Some(TrainDir::Left));
        assert_eq!(o.keys & DPAD, 0);
        assert_eq!(m.frame(&left).train.and_then(|c| c.switch), None);
        // A weak tilt releases it; the opposite direction fires at once.
        assert_eq!(
            m.frame(&tr(PadInput {
                walk: (0.3, 0.0),
                ..Default::default()
            }))
            .train
            .and_then(|c| c.switch),
            None
        );
        assert_eq!(
            m.frame(&tr(PadInput {
                walk: (0.7, 0.0),
                ..Default::default()
            }))
            .train
            .and_then(|c| c.switch),
            Some(TrainDir::Right)
        );
        m.frame(&tr(PadInput::default()));
        let d = tr(PadInput {
            keys: KEY_LEFT,
            ..Default::default()
        });
        assert_eq!(
            m.frame(&d).train.and_then(|c| c.switch),
            Some(TrainDir::Left)
        );
        assert_eq!(m.frame(&d).train.and_then(|c| c.switch), None);
        // Vertical tilt is not a switch.
        m.frame(&tr(PadInput::default()));
        assert_eq!(
            m.frame(&tr(PadInput {
                walk: (0.2, -1.0),
                ..Default::default()
            }))
            .train
            .and_then(|c| c.switch),
            None
        );
    }

    #[test]
    fn leaving_the_train_context_rearms_the_edges() {
        let mut m = PadMapper::default();
        let up = tr(PadInput {
            lever_up: true,
            ..Default::default()
        });
        assert!(m.frame(&up).train.is_some());
        m.frame(&PadInput {
            lever_up: true,
            ..Default::default()
        });
        assert!(m.frame(&up).train.is_some());
    }

    #[test]
    fn while_shaking_the_right_stick_sweeps_the_pen_sideways_with_a_wobble_and_is_not_the_cursor() {
        let mut m = PadMapper::new(PadProfile::default());
        let shake = PadInput {
            shake: true,
            cursor: (1.0, 0.0),
            ..Default::default()
        };
        let right = run(&mut m, shake.clone(), 3)
            .touch
            .expect("pen down while the stick is tilted");
        let left = run(
            &mut m,
            PadInput {
                cursor: (-1.0, 0.0),
                ..shake.clone()
            },
            6,
        )
        .touch
        .expect("pen stays down");
        assert!(
            right.0 > SHAKE_CENTER.0 as u8 + 50 && left.0 < SHAKE_CENTER.0 as u8 - 50,
            "x follows the stick: {right:?} {left:?}"
        );
        let mut ys = std::collections::HashSet::new();
        for _ in 0..12 {
            let t = run(&mut m, shake.clone(), 1).touch.unwrap();
            assert!((t.1 as f32 - SHAKE_CENTER.1).abs() <= SHAKE_WOBBLE + 1.0);
            ys.insert(t.1);
        }
        assert!(ys.len() > 3, "the y wobble varies: {ys:?}");
        assert_eq!(
            m.cursor,
            PadMapper::new(PadProfile::default()).cursor,
            "the free cursor did not move"
        );
        // Neutral stick: pen up. Without the shake context the same stick moves the cursor and presses nothing.
        assert_eq!(
            run(
                &mut m,
                PadInput {
                    shake: true,
                    ..Default::default()
                },
                8
            )
            .touch,
            None
        );
        let mut m2 = PadMapper::new(PadProfile::default());
        let o = run(
            &mut m2,
            PadInput {
                cursor: (1.0, 0.0),
                ..Default::default()
            },
            3,
        );
        assert_eq!(o.touch, None);
        assert!(m2.cursor.0 > 128.0);
    }
}
