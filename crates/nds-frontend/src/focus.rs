//! Spatial focus navigation over touch hotspots: the focus jumps from button to button with the
//! stick / D-pad like on a console menu. Pure (no pad library, no emulator), unit-tested.
use crate::hotspot::Hotspot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Stick magnitude (on the dominant axis) from which it counts as a direction press.
const STICK_THRESHOLD: f32 = 0.55;
/// Frames before a held direction starts repeating, and the repeat period afterwards.
const REPEAT_DELAY: u32 = 18;
const REPEAT_PERIOD: u32 = 6;
/// A new hotspot list takes over the old focus when its best match overlaps at least this much (IoU).
const IOU_KEEP: f32 = 0.5;

/// Direction of a stick (y up positive) or `None` inside the dead zone; the dominant axis wins.
pub fn stick_dir(v: (f32, f32)) -> Option<Dir> {
    let (ax, ay) = (v.0.abs(), v.1.abs());
    if ax.max(ay) < STICK_THRESHOLD {
        return None;
    }
    Some(if ax >= ay {
        if v.0 > 0.0 {
            Dir::Right
        } else {
            Dir::Left
        }
    } else if v.1 > 0.0 {
        Dir::Up
    } else {
        Dir::Down
    })
}

fn center2(h: &Hotspot) -> (i32, i32) {
    (h.x0 as i32 + h.x1 as i32, h.y0 as i32 + h.y1 as i32) // doubled, to stay integral
}

/// Index of the hotspot to jump to from `cur` in direction `d`, or `None` when nothing lies that way.
///
/// Candidates must have their centre beyond the current one along `d` (and within 45 degrees of it,
/// unless their extents overlap the current one on the perpendicular axis). The best is the one with
/// the smallest `along d + 4 * perpendicular offset of the centres`; a candidate whose extent
/// overlaps the current one on the perpendicular axis pays a quarter of that, so a
/// neighbour in the same row/column beats a nearer but diagonal one. Ties go to the earlier
/// hotspot in reading order (the list is sorted by the provider; otherwise to the lower index).
pub fn next_focus(spots: &[Hotspot], cur: usize, d: Dir) -> Option<usize> {
    let c = spots.get(cur)?;
    let (cx, cy) = center2(c);
    let mut best: Option<(i32, usize)> = None;
    for (i, h) in spots.iter().enumerate() {
        if i == cur {
            continue;
        }
        let (hx, hy) = center2(h);
        // Signed doubled distance along the direction, doubled perpendicular offset.
        let (along, perp, overlap) = match d {
            Dir::Right => (hx - cx, (hy - cy).abs(), h.y0 <= c.y1 && c.y0 <= h.y1),
            Dir::Left => (cx - hx, (hy - cy).abs(), h.y0 <= c.y1 && c.y0 <= h.y1),
            Dir::Down => (hy - cy, (hx - cx).abs(), h.x0 <= c.x1 && c.x0 <= h.x1),
            Dir::Up => (cy - hy, (hx - cx).abs(), h.x0 <= c.x1 && c.x0 <= h.x1),
        };
        // Beyond the current centre, and within 45 degrees of the direction unless the extents overlap.
        if along <= 0 || (!overlap && perp > along) {
            continue;
        }
        let score = along + if overlap { perp } else { perp * 4 };
        if best.map_or(true, |(s, _)| score < s) {
            best = Some((score, i));
        }
    }
    best.map(|(_, i)| i)
}

fn iou(a: &Hotspot, b: &Hotspot) -> f32 {
    let w = (a.x1.min(b.x1) as i32 - a.x0.max(b.x0) as i32 + 1).max(0);
    let h = (a.y1.min(b.y1) as i32 - a.y0.max(b.y0) as i32 + 1).max(0);
    let inter = (w * h) as f32;
    let area = |s: &Hotspot| ((s.x1 - s.x0) as i32 + 1) as f32 * ((s.y1 - s.y0) as i32 + 1) as f32;
    inter / (area(a) + area(b) - inter)
}

/// Where the focus starts on a new screen: the first non-back hotspot in reading order.
pub fn default_focus(spots: &[Hotspot]) -> Option<usize> {
    spots
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.back)
        .min_by_key(|(_, h)| (h.y0, h.x0))
        .map(|(i, _)| i)
        .or(if spots.is_empty() { None } else { Some(0) })
}

/// Focus state across frames: remembers the focused rectangle (not an index) so a re-ordered or
/// slightly changed hotspot list keeps the same button focused, and repeats held directions.
#[derive(Default, Debug)]
pub struct FocusNav {
    focus: Option<Hotspot>,
    held: Option<Dir>,
    held_frames: u32,
}

impl FocusNav {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget everything (screen left the menu context).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The focused hotspot, if any (as of the last [`FocusNav::update`]).
    pub fn focused(&self) -> Option<Hotspot> {
        self.focus
    }

    /// One frame: re-acquires the focus in `spots` (keeping it while its rectangle is unchanged),
    /// then moves it when `dir` was just pressed or auto-repeats. Returns the focused index.
    pub fn update(&mut self, spots: &[Hotspot], dir: Option<Dir>) -> Option<usize> {
        let mut idx = self.acquire(spots);
        let fire = match (dir, self.held) {
            (None, _) => {
                self.held_frames = 0;
                false
            }
            (Some(d), Some(h)) if d == h => {
                self.held_frames += 1;
                self.held_frames >= REPEAT_DELAY
                    && (self.held_frames - REPEAT_DELAY) % REPEAT_PERIOD == 0
            }
            (Some(_), _) => {
                self.held_frames = 0;
                true
            }
        };
        self.held = dir;
        if let (true, Some(d), Some(i)) = (fire, dir, idx) {
            if let Some(n) = next_focus(spots, i, d) {
                idx = Some(n);
            }
        }
        self.focus = idx.map(|i| spots[i]);
        idx
    }

    fn acquire(&self, spots: &[Hotspot]) -> Option<usize> {
        if spots.is_empty() {
            return None;
        }
        let Some(old) = self.focus else {
            return default_focus(spots);
        };
        if let Some(i) = spots
            .iter()
            .position(|h| h.x0 == old.x0 && h.y0 == old.y0 && h.x1 == old.x1 && h.y1 == old.y1)
        {
            return Some(i);
        }
        // Same screen with a slightly moved/resized button, else a new screen.
        spots
            .iter()
            .enumerate()
            .map(|(i, h)| (i, iou(h, &old)))
            .filter(|&(_, v)| v >= IOU_KEEP)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
            .or_else(|| default_focus(spots))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(x0: u8, y0: u8, x1: u8, y1: u8) -> Hotspot {
        Hotspot::new(x0, y0, x1, y1)
    }

    /// File-select like screen: two wide buttons stacked, a small one below, back at the corner.
    fn file_select() -> Vec<Hotspot> {
        let mut back = h(0, 162, 29, 191);
        back.back = true;
        vec![
            h(17, 42, 241, 94),
            h(17, 100, 241, 152),
            h(50, 156, 208, 186),
            back,
        ]
    }

    #[test]
    fn moves_down_and_up_through_a_column() {
        let s = file_select();
        assert_eq!(next_focus(&s, 0, Dir::Down), Some(1));
        assert_eq!(next_focus(&s, 1, Dir::Down), Some(2));
        assert_eq!(next_focus(&s, 2, Dir::Up), Some(1));
        assert_eq!(next_focus(&s, 0, Dir::Up), None);
        assert_eq!(next_focus(&s, 3, Dir::Left), None);
    }

    #[test]
    fn column_neighbour_beats_a_nearer_diagonal() {
        // From the wide button going down, the wide button below wins over the small corner one.
        let s = file_select();
        assert_eq!(next_focus(&s, 1, Dir::Down), Some(2));
        // From the bottom one, left reaches the back button.
        assert_eq!(next_focus(&s, 2, Dir::Left), Some(3));
        assert_eq!(next_focus(&s, 3, Dir::Right), Some(2));
    }

    #[test]
    fn keyboard_grid_moves_row_and_column_wise() {
        // 3 columns x 2 rows of keys.
        let mut keys = Vec::new();
        for r in 0..2u8 {
            for c in 0..3u8 {
                keys.push(h(10 + c * 40, 20 + r * 30, 40 + c * 40, 40 + r * 30));
            }
        }
        assert_eq!(next_focus(&keys, 0, Dir::Right), Some(1));
        assert_eq!(next_focus(&keys, 1, Dir::Down), Some(4));
        assert_eq!(next_focus(&keys, 5, Dir::Left), Some(4));
        assert_eq!(next_focus(&keys, 4, Dir::Up), Some(1));
        assert_eq!(next_focus(&keys, 2, Dir::Right), None);
    }

    #[test]
    fn stick_direction_uses_the_dominant_axis_and_a_dead_zone() {
        assert_eq!(stick_dir((0.3, 0.2)), None);
        assert_eq!(stick_dir((0.9, 0.5)), Some(Dir::Right));
        assert_eq!(stick_dir((-0.6, 0.1)), Some(Dir::Left));
        assert_eq!(stick_dir((0.2, 0.9)), Some(Dir::Up));
        assert_eq!(stick_dir((0.2, -0.9)), Some(Dir::Down));
    }

    #[test]
    fn default_focus_is_the_first_non_back_hotspot() {
        assert_eq!(default_focus(&file_select()), Some(0));
        let mut only_back = h(0, 162, 29, 191);
        only_back.back = true;
        assert_eq!(default_focus(&[only_back]), Some(0));
        assert_eq!(default_focus(&[]), None);
    }

    #[test]
    fn a_press_moves_once_then_repeats_after_the_delay() {
        let s = file_select();
        let mut f = FocusNav::new();
        assert_eq!(f.update(&s, None), Some(0));
        assert_eq!(f.update(&s, Some(Dir::Down)), Some(1)); // press
        for _ in 0..REPEAT_DELAY - 1 {
            assert_eq!(f.update(&s, Some(Dir::Down)), Some(1)); // held, no repeat yet
        }
        assert_eq!(f.update(&s, Some(Dir::Down)), Some(2)); // first repeat
        for _ in 0..REPEAT_PERIOD - 1 {
            assert_eq!(f.update(&s, Some(Dir::Down)), Some(2));
        }
        // Nothing lies below the third button (the back corner is beside it, not below).
        assert_eq!(f.update(&s, Some(Dir::Down)), Some(2));
        // Releasing and pressing again moves immediately.
        f.update(&s, None);
        assert_eq!(f.update(&s, Some(Dir::Up)), Some(1));
    }

    #[test]
    fn focus_is_stable_while_the_list_is_unchanged_or_reordered() {
        let s = file_select();
        let mut f = FocusNav::new();
        f.update(&s, None);
        f.update(&s, Some(Dir::Down));
        for _ in 0..30 {
            assert_eq!(f.update(&s, None), Some(1));
        }
        // Same buttons in another order: the same rectangle stays focused.
        let mut rev = s.clone();
        rev.reverse();
        let i = f.update(&rev, None).unwrap();
        assert_eq!(rev[i], s[1]);
    }

    #[test]
    fn a_new_screen_reacquires_the_default_and_a_nudged_button_keeps_focus() {
        let s = file_select();
        let mut f = FocusNav::new();
        f.update(&s, None);
        f.update(&s, Some(Dir::Down));
        // The focused button slides by a pixel (animation): still the same button.
        let mut nudged = s.clone();
        nudged[1] = h(17, 101, 241, 153);
        assert_eq!(f.update(&nudged, None), Some(1));
        // A different screen: nothing overlaps, focus restarts at the first button.
        let other = vec![h(100, 20, 150, 40), h(100, 60, 150, 80)];
        assert_eq!(f.update(&other, None), Some(0));
        // An empty list loses the focus; the next list starts at its default again.
        assert_eq!(f.update(&[], None), None);
        assert_eq!(f.update(&s, None), Some(0));
    }
}
