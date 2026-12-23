//! Push/pull block arrows (Phantom Hourglass dungeons): next to a movable block the game draws round arrow buttons
//! on the touch screen, one per direction the block can move; tapping one moves it. They are not menu widgets
//! (the game hit-tests a 3D point with a radius), but each button is a cluster of OBJ sprites of priority 3 on the
//! touch screen's engine, about 32x32 pixels (docs/playtest/BLOCKS.md). The pad detects those clusters from OAM
//! (tile numbers are VRAM-layout dependent, so only the size / priority structure is used), derives each arrow's
//! direction from where it sits relative to Link (or to the other arrow) and taps it with the left stick.
use crate::hotspot::Hotspot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowDir {
    Left,
    Right,
    Up,
    Down,
}

/// One arrow button: its screen rectangle (the tap target) and the direction the block moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrow {
    pub rect: Hotspot,
    pub dir: ArrowDir,
}

/// Bounding box of one visible sprite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Obj {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub prio: u8,
}

/// Sprite priority of the arrow buttons (the HUD is priority 0).
const ARROW_PRIO: u8 = 3;
/// Sprites closer than this (pixels, between bounding boxes) belong to the same button.
const LINK_GAP: i32 = 6;
/// A button is at least this many sprites and 26..=44 pixels wide and high.
const MIN_SPRITES: usize = 6;
const SIZE_RANGE: std::ops::RangeInclusive<i32> = 26..=44;

/// Decodes engine OAM (128 entries of 8 bytes) into the bounding boxes of the visible sprites.
pub fn parse_oam(oam: &[u8]) -> Vec<Obj> {
    let mut v = Vec::new();
    for e in oam.chunks_exact(8).take(128) {
        let (a0, a1, a2) = (
            u16::from_le_bytes([e[0], e[1]]) as i32,
            u16::from_le_bytes([e[2], e[3]]) as i32,
            u16::from_le_bytes([e[4], e[5]]) as i32,
        );
        let affine = a0 & 0x100 != 0;
        if !affine && a0 & 0x200 != 0 {
            continue; // disabled
        }
        let (shape, size) = ((a0 >> 14) & 3, (a1 >> 14) & 3);
        let (w, h) = match (shape, size) {
            (0, s) => ([8, 16, 32, 64][s as usize], [8, 16, 32, 64][s as usize]),
            (1, s) => ([16, 32, 32, 64][s as usize], [8, 8, 16, 32][s as usize]),
            (2, s) => ([8, 8, 16, 32][s as usize], [16, 32, 32, 64][s as usize]),
            _ => continue,
        };
        let mut y = a0 & 0xFF;
        let mut x = a1 & 0x1FF;
        if x >= 256 {
            x -= 512;
        }
        if y >= 192 {
            y -= 256;
        }
        v.push(Obj {
            x,
            y,
            w,
            h,
            prio: ((a2 >> 10) & 3) as u8,
        });
    }
    v
}

fn gap(a: &Obj, b: &Obj) -> i32 {
    let dx = (a.x - (b.x + b.w)).max(b.x - (a.x + a.w)).max(0);
    let dy = (a.y - (b.y + b.h)).max(b.y - (a.y + a.h)).max(0);
    dx.max(dy)
}

/// Rectangles (x0, y0, x1, y1) of the button-like clusters of priority-3 sprites.
pub fn clusters(objs: &[Obj]) -> Vec<(i32, i32, i32, i32)> {
    let cand: Vec<&Obj> = objs.iter().filter(|o| o.prio == ARROW_PRIO).collect();
    let mut group = vec![usize::MAX; cand.len()];
    let mut n = 0;
    for i in 0..cand.len() {
        if group[i] != usize::MAX {
            continue;
        }
        group[i] = n;
        let mut stack = vec![i];
        while let Some(a) = stack.pop() {
            for b in 0..cand.len() {
                if group[b] == usize::MAX && gap(cand[a], cand[b]) <= LINK_GAP {
                    group[b] = n;
                    stack.push(b);
                }
            }
        }
        n += 1;
    }
    let mut out = Vec::new();
    for g in 0..n {
        let m: Vec<&&Obj> = cand
            .iter()
            .enumerate()
            .filter(|(i, _)| group[*i] == g)
            .map(|(_, o)| o)
            .collect();
        let (x0, y0) = (
            m.iter().map(|o| o.x).min().unwrap(),
            m.iter().map(|o| o.y).min().unwrap(),
        );
        let (x1, y1) = (
            m.iter().map(|o| o.x + o.w).max().unwrap(),
            m.iter().map(|o| o.y + o.h).max().unwrap(),
        );
        if m.len() >= MIN_SPRITES
            && SIZE_RANGE.contains(&(x1 - x0))
            && SIZE_RANGE.contains(&(y1 - y0))
        {
            out.push((x0, y0, x1, y1));
        }
    }
    out.sort();
    out
}

fn dir_of(dx: i32, dy: i32) -> ArrowDir {
    if dx.abs() >= dy.abs() {
        if dx < 0 {
            ArrowDir::Left
        } else {
            ArrowDir::Right
        }
    } else if dy < 0 {
        ArrowDir::Up
    } else {
        ArrowDir::Down
    }
}

/// The arrow buttons in `oam` (engine of the touch screen). The direction is the button's offset from the
/// middle of the buttons when there are several (they flank the block), else from Link (`link`, default screen centre).
pub fn detect(oam: &[u8], link: Option<(u8, u8)>) -> Vec<Arrow> {
    let cl = clusters(&parse_oam(oam));
    let centres: Vec<(i32, i32)> = cl
        .iter()
        .map(|c| ((c.0 + c.2) / 2, (c.1 + c.3) / 2))
        .collect();
    let r = if centres.len() >= 2 {
        (
            centres.iter().map(|c| c.0).sum::<i32>() / centres.len() as i32,
            centres.iter().map(|c| c.1).sum::<i32>() / centres.len() as i32,
        )
    } else {
        link.map_or((128, 96), |l| (l.0 as i32, l.1 as i32))
    };
    cl.iter()
        .zip(&centres)
        .map(|(c, m)| Arrow {
            rect: Hotspot::new(
                c.0.clamp(0, 255) as u8,
                c.1.clamp(0, 191) as u8,
                (c.2 - 1).clamp(0, 255) as u8,
                (c.3 - 1).clamp(0, 191) as u8,
            ),
            dir: dir_of(m.0 - r.0, m.1 - r.1),
        })
        .collect()
}

/// The arrow to tap for a stick direction: the one with that direction nearest to `from` (Link).
pub fn pick(arrows: &[Arrow], dir: ArrowDir, from: (u8, u8)) -> Option<Arrow> {
    let d = |a: &Arrow| {
        let c = a.rect.center();
        (c.0 as i32 - from.0 as i32).pow(2) + (c.1 as i32 - from.1 as i32).pow(2)
    };
    arrows
        .iter()
        .filter(|a| a.dir == dir)
        .min_by_key(|a| d(a))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Engine A OBJ entries (x, y, shape, size, prio) of the live capture of the Mountain Passage block room (arrows left and right of the block).
    const LIVE: &[(i32, i32, u16, u16, u16)] = &[
        (0, 168, 1, 2, 0),
        (32, 168, 2, 0, 0),
        (0, 184, 1, 1, 0),
        (32, 184, 0, 0, 0),
        (40, 160, 2, 2, 0), // HUD, priority 0
        (170, 95, 1, 0, 3),
        (170, 87, 1, 0, 3),
        (162, 95, 2, 0, 3),
        (162, 79, 2, 0, 3),
        (186, 95, 2, 0, 3),
        (186, 79, 2, 0, 3),
        (170, 95, 0, 1, 3),
        (170, 79, 0, 1, 3),
        (180, 97, 0, 1, 3),
        (180, 81, 0, 1, 3),
        (164, 97, 0, 1, 3),
        (74, 95, 1, 0, 3),
        (74, 87, 1, 0, 3),
        (90, 95, 2, 0, 3),
        (90, 79, 2, 0, 3),
        (66, 95, 2, 0, 3),
        (66, 79, 2, 0, 3),
        (74, 95, 0, 1, 3),
        (74, 79, 0, 1, 3),
        (84, 97, 0, 1, 3),
        (84, 81, 0, 1, 3),
        (68, 97, 0, 1, 3),
        (20, 255, 0, 1, 0), // an off-screen / hidden-looking HUD sprite
    ];

    fn oam(objs: &[(i32, i32, u16, u16, u16)]) -> Vec<u8> {
        let mut v = vec![0u8; 0x400];
        for e in v.chunks_exact_mut(8) {
            e[1] = 0x02; // disabled
        }
        for (i, &(x, y, shape, size, prio)) in objs.iter().enumerate() {
            let a0 = (y as u16 & 0xFF) | shape << 14;
            let a1 = (x as u16 & 0x1FF) | size << 14;
            let a2 = prio << 10;
            v[i * 8..i * 8 + 2].copy_from_slice(&a0.to_le_bytes());
            v[i * 8 + 2..i * 8 + 4].copy_from_slice(&a1.to_le_bytes());
            v[i * 8 + 4..i * 8 + 6].copy_from_slice(&a2.to_le_bytes());
        }
        v
    }

    #[test]
    fn the_live_capture_gives_a_left_and_a_right_button_centred_where_the_user_tapped() {
        let a = detect(&oam(LIVE), Some((117, 98)));
        assert_eq!(a.len(), 2, "{a:?}");
        let (l, r) = (a[0], a[1]);
        assert_eq!((l.dir, r.dir), (ArrowDir::Left, ArrowDir::Right));
        // The user's taps were at (80,93) and (172,94).
        assert!(l.rect.contains(80, 93) && r.rect.contains(172, 94), "{a:?}");
        assert!(l.rect.contains(80, 93) && !l.rect.contains(172, 94));
    }

    #[test]
    fn the_hud_and_a_lone_small_group_are_not_arrows() {
        let hud: Vec<_> = LIVE.iter().copied().filter(|o| o.4 == 0).collect();
        assert!(detect(&oam(&hud), None).is_empty());
        // Two priority-3 sprites do not make a button.
        assert!(detect(&oam(&[(10, 10, 0, 1, 3), (20, 10, 0, 1, 3)]), None).is_empty());
    }

    #[test]
    fn vertical_buttons_get_up_and_down_and_a_single_one_is_judged_from_link() {
        let col = |x: i32, y: i32| -> Vec<(i32, i32, u16, u16, u16)> {
            vec![
                (x, y, 2, 0, 3),
                (x + 24, y, 2, 0, 3),
                (x + 8, y, 0, 1, 3),
                (x + 8, y + 16, 0, 1, 3),
                (x, y + 16, 2, 0, 3),
                (x + 24, y + 16, 2, 0, 3),
            ]
        };
        let mut o = col(100, 20);
        o.extend(col(100, 150));
        let a = detect(&oam(&o), Some((128, 96)));
        assert_eq!(
            a.iter().map(|a| a.dir).collect::<Vec<_>>(),
            vec![ArrowDir::Up, ArrowDir::Down]
        );
        // Only one button, above Link.
        let a = detect(&oam(&col(100, 20)), Some((116, 120)));
        assert_eq!(
            a.iter().map(|a| a.dir).collect::<Vec<_>>(),
            vec![ArrowDir::Up]
        );
    }

    #[test]
    fn pick_prefers_the_nearest_arrow_of_the_requested_direction() {
        let mk = |x, dir| Arrow {
            rect: Hotspot::new(x, 80, x + 30, 110),
            dir,
        };
        let arrows = [
            mk(10, ArrowDir::Left),
            mk(60, ArrowDir::Left),
            mk(180, ArrowDir::Right),
        ];
        assert_eq!(
            pick(&arrows, ArrowDir::Left, (120, 95)).unwrap().rect.x0,
            60
        );
        assert_eq!(
            pick(&arrows, ArrowDir::Right, (120, 95)).unwrap().rect.x0,
            180
        );
        assert!(pick(&arrows, ArrowDir::Up, (120, 95)).is_none());
    }
}
