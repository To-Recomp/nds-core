//! Key mapping, touch mapping and input scripts.
#[cfg(feature = "plain-window")]
use winit::keyboard::KeyCode;

pub const KEY_A: u16 = 1 << 0;
pub const KEY_B: u16 = 1 << 1;
pub const KEY_SELECT: u16 = 1 << 2;
pub const KEY_START: u16 = 1 << 3;
pub const KEY_RIGHT: u16 = 1 << 4;
pub const KEY_LEFT: u16 = 1 << 5;
pub const KEY_UP: u16 = 1 << 6;
pub const KEY_DOWN: u16 = 1 << 7;
pub const KEY_R: u16 = 1 << 8;
pub const KEY_L: u16 = 1 << 9;
pub const KEY_X: u16 = 1 << 10;
pub const KEY_Y: u16 = 1 << 11;

/// Keyboard -> DS key bit (0 if unmapped).
#[cfg(feature = "plain-window")]
pub fn map_key(code: KeyCode) -> u16 {
    match code {
        KeyCode::ArrowUp => KEY_UP,
        KeyCode::ArrowDown => KEY_DOWN,
        KeyCode::ArrowLeft => KEY_LEFT,
        KeyCode::ArrowRight => KEY_RIGHT,
        KeyCode::KeyZ => KEY_A,
        KeyCode::KeyX => KEY_B,
        KeyCode::KeyA => KEY_Y,
        KeyCode::KeyS => KEY_X,
        KeyCode::KeyQ => KEY_L,
        KeyCode::KeyW => KEY_R,
        KeyCode::Enter | KeyCode::NumpadEnter => KEY_START,
        KeyCode::ShiftRight => KEY_SELECT,
        _ => 0,
    }
}

/// Map a window pixel position to the DS lower screen, given the letterboxed layout used by the
/// renderer (`layout`). Coordinates are clamped to 0..255 / 0..191. `None` if the point lies on
/// the top screen and `must_be_on_lower` is set.
pub fn window_to_touch(
    layout: &Layout,
    px: f64,
    py: f64,
    must_be_on_lower: bool,
) -> Option<(u8, u8)> {
    let fx = (px - layout.ox as f64) / layout.scale;
    let fy = (py - layout.oy as f64) / layout.scale;
    if must_be_on_lower && !(fy >= 192.0 && fy < 384.0 && fx >= 0.0 && fx < 256.0) {
        return None;
    }
    let x = fx.floor().clamp(0.0, 255.0) as u8;
    let y = (fy - 192.0).floor().clamp(0.0, 191.0) as u8;
    Some((x, y))
}

/// Placement of the 256x384 image within a window of the given size: uniform scale, centred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub scale: f64,
    pub ox: u32,
    pub oy: u32,
    pub w: u32,
    pub h: u32,
}

impl Layout {
    /// Integer scales are used when they fit, so pixels stay crisp; otherwise fractional.
    pub fn new(win_w: u32, win_h: u32) -> Layout {
        let s = (win_w as f64 / 256.0).min(win_h as f64 / 384.0).max(0.01);
        let scale = if s >= 1.0 { s.floor() } else { s };
        let w = (256.0 * scale) as u32;
        let h = (384.0 * scale) as u32;
        Layout {
            scale,
            ox: (win_w.saturating_sub(w)) / 2,
            oy: (win_h.saturating_sub(h)) / 2,
            w,
            h,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptEntry {
    pub frame: u64,
    pub keys: u16,
    pub touch: Option<(u8, u8)>,
}

/// Parsed `frame keys_hex [touch_x touch_y]` script; each entry holds until the next one.
#[derive(Default, Debug)]
pub struct Script {
    entries: Vec<ScriptEntry>,
    next: usize,
    cur: (u16, Option<(u8, u8)>),
}

impl Script {
    pub fn parse(text: &str) -> Result<Script, String> {
        let mut entries = Vec::new();
        for (ln, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let err = |m: &str| format!("line {}: {m}", ln + 1);
            let t: Vec<&str> = line.split_whitespace().collect();
            if t.len() != 2 && t.len() != 4 {
                return Err(err("expected `frame keys_hex [x y]`"));
            }
            let frame: u64 = t[0].parse().map_err(|_| err("bad frame number"))?;
            let hex = t[1].trim_start_matches("0x").trim_start_matches("0X");
            let keys = u16::from_str_radix(hex, 16).map_err(|_| err("bad keys hex"))?;
            let touch = if t.len() == 4 {
                let x: u32 = t[2].parse().map_err(|_| err("bad touch x"))?;
                let y: u32 = t[3].parse().map_err(|_| err("bad touch y"))?;
                Some((x.min(255) as u8, y.min(191) as u8))
            } else {
                None
            };
            entries.push(ScriptEntry { frame, keys, touch });
        }
        entries.sort_by_key(|e| e.frame); // stable: later lines win for equal frames
        Ok(Script {
            entries,
            next: 0,
            cur: (0, None),
        })
    }

    /// Input state for `frame` (frames must be queried in non-decreasing order).
    pub fn at(&mut self, frame: u64) -> (u16, Option<(u8, u8)>) {
        while self.next < self.entries.len() && self.entries[self.next].frame <= frame {
            let e = self.entries[self.next];
            self.cur = (e.keys, e.touch);
            self.next += 1;
        }
        self.cur
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "plain-window")]
    #[test]
    fn key_map() {
        assert_eq!(map_key(KeyCode::KeyZ), KEY_A);
        assert_eq!(map_key(KeyCode::KeyX), KEY_B);
        assert_eq!(map_key(KeyCode::KeyA), KEY_Y);
        assert_eq!(map_key(KeyCode::KeyS), KEY_X);
        assert_eq!(map_key(KeyCode::KeyQ), KEY_L);
        assert_eq!(map_key(KeyCode::KeyW), KEY_R);
        assert_eq!(map_key(KeyCode::Enter), 1 << 3);
        assert_eq!(map_key(KeyCode::ShiftRight), 1 << 2);
        assert_eq!(map_key(KeyCode::ArrowRight), 1 << 4);
        assert_eq!(map_key(KeyCode::ArrowLeft), 1 << 5);
        assert_eq!(map_key(KeyCode::ArrowUp), 1 << 6);
        assert_eq!(map_key(KeyCode::ArrowDown), 1 << 7);
        assert_eq!(map_key(KeyCode::KeyP), 0);
    }

    #[test]
    fn script_parse_and_hold() {
        let mut s = Script::parse("# c\n10 0x8\n20 1 100 50 # touch\n\n30 0\n").unwrap();
        assert_eq!(s.at(0), (0, None));
        assert_eq!(s.at(9), (0, None));
        assert_eq!(s.at(10), (8, None));
        assert_eq!(s.at(19), (8, None));
        assert_eq!(s.at(20), (1, Some((100, 50))));
        assert_eq!(s.at(29), (1, Some((100, 50))));
        assert_eq!(s.at(30), (0, None));
    }

    #[test]
    fn script_errors_and_clamp() {
        assert!(Script::parse("1").is_err());
        assert!(Script::parse("x 1").is_err());
        assert!(Script::parse("1 zz").is_err());
        let mut s = Script::parse("0 0 999 999").unwrap();
        assert_eq!(s.at(0).1, Some((255, 191)));
    }

    #[test]
    fn touch_mapping() {
        let l = Layout::new(512, 768);
        assert_eq!(l.scale, 2.0);
        assert_eq!(window_to_touch(&l, 0.0, 384.0, true), Some((0, 0)));
        assert_eq!(window_to_touch(&l, 511.0, 767.0, true), Some((255, 191)));
        assert_eq!(window_to_touch(&l, 100.0, 100.0, true), None); // top screen
                                                                   // dragging outside clamps
        assert_eq!(window_to_touch(&l, -50.0, 900.0, false), Some((0, 191)));
        assert_eq!(window_to_touch(&l, 1000.0, 100.0, false), Some((255, 0)));
        // letterboxed: wider window
        let l = Layout::new(1024, 768);
        assert_eq!(l.ox, 256);
        assert_eq!(
            window_to_touch(&l, 256.0 + 2.0 * 10.0, 384.0 + 2.0 * 20.0, true),
            Some((10, 20))
        );
    }
}
