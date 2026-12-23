//! Touch hotspots: the clickable rectangles of the current touch screen, supplied by the game
//! (the RAM layout of its UI lives in the game repository, not here), used for focus navigation
//! with the pad ([`crate::focus`]) and drawn as a debug overlay.

/// One clickable rectangle in bottom-screen pixels (inclusive corners, 0..=255 x 0..=191).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotspot {
    pub x0: u8,
    pub y0: u8,
    pub x1: u8,
    pub y1: u8,
    /// The "back" / "cancel" button of the screen (what B presses).
    pub back: bool,
    /// Opaque handle the game runtime can act on directly ([`ActivateFn`]); 0 = none (the pad then taps
    /// the rectangle with the pen).
    pub id: u32,
    /// The element belongs to a UI that takes over the stick even while the 3D world is still drawn (PH menu bar):
    /// the pad treats the screen as a menu.
    pub modal: bool,
    /// A button of the live HUD (item icon, Items / Menu buttons): it sits over the 3D world and never takes the stick.
    /// A screen whose only widgets are HUD buttons is still the world.
    pub hud: bool,
}

/// Draws the pad's pen inside the game: the runtime writes the touch sample the game's own input code would read
/// (`Some` = pen down at that screen position, `None` = up), so the pad never touches the controller or the
/// screen. Called once per frame between frames with the pad's pen state.
pub type PenFn = Box<dyn FnMut(&mut nds::Nds, Option<(u8, u8)>)>;

/// Activates the UI element `id` of a [`Hotspot`] inside the game (the runtime writes the state a tap
/// would have produced), so the pad never has to touch the screen for it. Called between frames.
pub type ActivateFn = Box<dyn FnMut(&mut nds::Nds, u32)>;

impl Hotspot {
    pub fn new(x0: u8, y0: u8, x1: u8, y1: u8) -> Hotspot {
        Hotspot {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
            back: false,
            id: 0,
            modal: false,
            hud: false,
        }
    }

    pub fn with_id(mut self, id: u32) -> Hotspot {
        self.id = id;
        self
    }

    pub fn with_modal(mut self) -> Hotspot {
        self.modal = true;
        self
    }

    pub fn with_hud(mut self) -> Hotspot {
        self.hud = true;
        self
    }

    /// Centre in pixels (the point a pad click presses).
    pub fn center(&self) -> (u8, u8) {
        (
            ((self.x0 as u16 + self.x1 as u16) / 2) as u8,
            ((self.y0 as u16 + self.y1 as u16) / 2) as u8,
        )
    }

    pub fn contains(&self, x: u8, y: u8) -> bool {
        (self.x0..=self.x1).contains(&x) && (self.y0..=self.y1).contains(&y)
    }

    pub fn area(&self) -> u32 {
        (self.x1 - self.x0) as u32 * (self.y1 - self.y0) as u32
    }
}

/// Marks the "back" button: both games put their Back arrow / Cancel button in the bottom-left corner
/// of the touch screen. Of the hotspots touching that corner (`x0 <= 8`, `y1 >= 184`) the leftmost,
/// then lowest, one is flagged; other screens are left unflagged (B then does nothing).
pub fn mark_back_corner(spots: &mut [Hotspot]) {
    let best = spots
        .iter()
        .enumerate()
        .filter(|(_, h)| h.x0 <= 8 && h.y1 >= 184)
        .min_by_key(|(_, h)| (h.x0, 255 - h.y1))
        .map(|(i, _)| i);
    if let Some(i) = best {
        spots[i].back = true;
    } else if spots.len() > 1 {
        // A menu bar slid over the HUD (ST): its own Menu button (a bit narrower than the HUD one) closes it.
        if let Some(h) = spots.iter_mut().find(|h| is_menu_corner_button(h)) {
            h.back = true;
        }
    }
}

/// The in-game HUD Menu button: a small button (36..=70 wide, <= 34 high) on the bottom edge of the touch
/// screen touching the left or the right screen edge (the games mirror it with the handedness setting).
pub fn is_menu_button(h: &Hotspot) -> bool {
    h.x1 as u32 - h.x0 as u32 >= 35 && is_menu_corner_button(h)
}

/// A 28..=70 wide, <= 34 high button in a bottom corner: the HUD Menu button or, while the ST menu bar is open,
/// the toggle that closes it.
pub fn is_menu_corner_button(h: &Hotspot) -> bool {
    let (w, ht) = (h.x1 as u32 - h.x0 as u32 + 1, h.y1 as u32 - h.y0 as u32 + 1);
    (28..=70).contains(&w) && ht <= 34 && h.y1 >= 188 && (h.x0 <= 2 || h.x1 >= 253)
}

/// Supplies the hotspots of the screen currently shown. Called once per emulated frame, after
/// `run_frame`, so a provider may keep per-frame state (e.g. which widgets were updated lately).
pub type HotspotProvider = Box<dyn FnMut(&mut nds::Nds) -> Vec<Hotspot>>;

fn rgb(p: u32) -> [i32; 3] {
    [
        ((p >> 16) & 255) as i32,
        ((p >> 8) & 255) as i32,
        (p & 255) as i32,
    ]
}

/// Touch-screen pixel (x, y) of a 256x384 framebuffer.
fn touch_px(fb: &[u32], x: i32, y: i32) -> Option<[i32; 3]> {
    if (0..256).contains(&x) && (0..192).contains(&y) {
        fb.get((192 + y as usize) * 256 + x as usize)
            .map(|&p| rgb(p))
    } else {
        None
    }
}

/// True when the rectangle shows nothing of its own: its pixels match the ring of 3 pixels around it
/// (an empty menu slot on the flat bar, a transparent widget). Rectangles without a ring on screen
/// (covering the screen) are never empty.
pub fn looks_empty(fb: &[u32], h: &Hotspot) -> bool {
    let (x0, y0, x1, y1) = (h.x0 as i32, h.y0 as i32, h.x1 as i32, h.y1 as i32);
    let (mut sum, mut n) = ([0i32; 3], 0i32);
    for y in (y0 - 3)..=(y1 + 3) {
        for x in (x0 - 3)..=(x1 + 3) {
            if (x0..=x1).contains(&x) && (y0..=y1).contains(&y) {
                continue;
            }
            if let Some(c) = touch_px(fb, x, y) {
                (0..3).for_each(|i| sum[i] += c[i]);
                n += 1;
            }
        }
    }
    if n == 0 {
        return false;
    }
    let mean = [sum[0] / n, sum[1] / n, sum[2] / n];
    // Compare the interior only (separators and borders drawn on the rectangle's edge don't count).
    let (ix, iy) = (
        if x1 - x0 > 12 { 3 } else { 0 },
        if y1 - y0 > 12 { 3 } else { 0 },
    );
    let (mut diff, mut total) = (0i32, 0i32);
    for y in (y0 + iy)..=(y1 - iy) {
        for x in (x0 + ix)..=(x1 - ix) {
            if let Some(c) = touch_px(fb, x, y) {
                total += 1;
                if (0..3).map(|i| (c[i] - mean[i]).abs()).sum::<i32>() > 60 {
                    diff += 1;
                }
            }
        }
    }
    total > 0 && diff * 100 < total * 6
}

/// True when at least `percent` % of the rectangle's pixels are near white (speech / choice bubbles).
pub fn mostly_white(fb: &[u32], h: &Hotspot, percent: i32) -> bool {
    let (mut white, mut total) = (0, 0);
    for y in h.y0 as i32..=h.y1 as i32 {
        for x in h.x0 as i32..=h.x1 as i32 {
            if let Some(c) = touch_px(fb, x, y) {
                total += 1;
                if c.iter().all(|&v| v >= 235) {
                    white += 1;
                }
            }
        }
    }
    total > 0 && white * 100 >= total * percent
}

/// Outlines `spots` on the touch screen half of a 256x384 `0x00RRGGBB` framebuffer: green, the
/// back button yellow, the `focus` one thick red.
pub fn draw_overlay(fb: &mut [u32], spots: &[Hotspot], focus: Option<usize>) {
    for (i, h) in spots.iter().enumerate() {
        let (col, thick) = if Some(i) == focus {
            (0x00FF_2020, 2)
        } else if h.back {
            (0x00FF_E020, 1)
        } else {
            (0x0020_E040, 1)
        };
        for t in 0..thick {
            outline(
                fb,
                h.x0 as i32 + t,
                h.y0 as i32 + t,
                h.x1 as i32 - t,
                h.y1 as i32 - t,
                col,
            );
        }
    }
}

fn outline(fb: &mut [u32], x0: i32, y0: i32, x1: i32, y1: i32, col: u32) {
    let mut put = |x: i32, y: i32| {
        if (0..256).contains(&x) && (0..192).contains(&y) {
            if let Some(p) = fb.get_mut((192 + y as usize) * 256 + x as usize) {
                *p = col;
            }
        }
    };
    for x in x0..=x1 {
        put(x, y0);
        put(x, y1);
    }
    for y in y0..=y1 {
        put(x0, y);
        put(x1, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_is_the_bottom_left_corner_button() {
        let mut v = vec![
            Hotspot::new(17, 42, 241, 94),
            Hotspot::new(41, 163, 101, 191),
            Hotspot::new(0, 162, 29, 191),
        ];
        mark_back_corner(&mut v);
        assert_eq!(
            v.iter().map(|h| h.back).collect::<Vec<_>>(),
            [false, false, true]
        );
        // A screen without a corner button has no back.
        let mut w = vec![
            Hotspot::new(17, 42, 241, 94),
            Hotspot::new(106, 163, 166, 191),
        ];
        mark_back_corner(&mut w);
        assert!(w.iter().all(|h| !h.back));
    }

    #[test]
    fn an_open_st_menu_bar_is_closed_by_its_corner_toggle() {
        let mut v = vec![
            Hotspot::new(9, 162, 48, 186),
            Hotspot::new(224, 164, 253, 190),
            Hotspot::new(199, 103, 254, 128),
        ];
        mark_back_corner(&mut v);
        assert_eq!(
            v.iter().map(|h| h.back).collect::<Vec<_>>(),
            [false, true, false]
        );
        let mut hud = vec![Hotspot::new(201, 167, 253, 191)];
        mark_back_corner(&mut hud);
        assert!(!hud[0].back, "the plain HUD has nothing to go back from");
    }

    #[test]
    fn empty_and_white_regions_are_detected() {
        let mut fb = vec![0x0030_9040u32; 256 * 384];
        let at = |x: usize, y: usize| (192 + y) * 256 + x;
        // A button: lighter box with a border on the flat bar.
        for y in 170..190 {
            for x in 20..60 {
                fb[at(x, y)] = if x == 20 || x == 59 || y == 170 || y == 189 {
                    0x00ff_8000
                } else {
                    0x00ff_ffff
                };
            }
        }
        assert!(!looks_empty(&fb, &Hotspot::new(20, 170, 59, 189)));
        assert!(mostly_white(&fb, &Hotspot::new(20, 170, 59, 189), 60));
        assert!(looks_empty(&fb, &Hotspot::new(100, 170, 140, 189)));
        assert!(!mostly_white(&fb, &Hotspot::new(100, 170, 140, 189), 20));
    }

    #[test]
    fn centre_and_containment_use_inclusive_corners() {
        let h = Hotspot::new(10, 20, 20, 40);
        assert_eq!(h.center(), (15, 30));
        assert!(h.contains(10, 20) && h.contains(20, 40) && !h.contains(21, 40));
    }

    #[test]
    fn the_menu_button_is_a_small_edge_button_at_the_bottom_on_either_side() {
        assert!(
            is_menu_button(&Hotspot::new(0, 165, 56, 191)),
            "PH, left-handed layout"
        );
        assert!(
            is_menu_button(&Hotspot::new(200, 168, 255, 191)),
            "mirrored"
        );
        assert!(
            !is_menu_button(&Hotspot::new(0, 162, 18, 191)),
            "back arrow"
        );
        assert!(
            !is_menu_button(&Hotspot::new(100, 165, 156, 191)),
            "not at an edge"
        );
        assert!(
            !is_menu_button(&Hotspot::new(0, 100, 56, 126)),
            "not at the bottom"
        );
        assert!(!is_menu_button(&Hotspot::new(0, 120, 255, 191)), "too big");
    }
}
