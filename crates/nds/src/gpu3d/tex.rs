//! Texture memory snapshot and texel decoding (formats 1..7).
use crate::iface::TexMem;

const IMG_MASK: usize = 0x7FFFF;

/// Copy of texture image (512KB) and texture palette (96KB) memory taken at render time.
pub struct TexSnap {
    pub img: Vec<u8>,
    pub pal: Vec<u16>,
}

impl TexSnap {
    pub fn new() -> Self {
        TexSnap {
            img: vec![0; 0x80000],
            pal: vec![0; 0xC000],
        }
    }
    pub fn load(&mut self, t: &dyn TexMem) {
        for (i, b) in self.img.iter_mut().enumerate() {
            *b = t.tex8(i as u32);
        }
        for (i, p) in self.pal.iter_mut().enumerate() {
            *p = t.tex_pal16((i * 2) as u32);
        }
    }
    #[inline]
    fn pal(&self, i: usize) -> u16 {
        self.pal.get(i).copied().unwrap_or(0)
    }
    #[inline]
    fn b(&self, a: usize) -> u8 {
        self.img[a & IMG_MASK]
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct TexParam {
    pub addr: u32,
    pub rep_s: bool,
    pub rep_t: bool,
    pub flip_s: bool,
    pub flip_t: bool,
    pub w: u32,
    pub h: u32,
    pub fmt: u8,
    pub c0_transp: bool,
    /// Palette base in bytes.
    pub pal_base: u32,
}

#[inline]
fn wrap(c: i32, size: u32, rep: bool, flip: bool) -> usize {
    let sz = size as i32;
    if rep {
        let m = c.rem_euclid(sz);
        if flip && (c.div_euclid(sz) & 1) == 1 {
            (sz - 1 - m) as usize
        } else {
            m as usize
        }
    } else {
        c.clamp(0, sz - 1) as usize
    }
}

#[inline]
fn blend555(a: u16, b: u16, wa: u32, wb: u32) -> u16 {
    let ch = |sh: u32| -> u16 {
        ((((a >> sh) & 31) as u32 * wa + ((b >> sh) & 31) as u32 * wb) >> 3) as u16
    };
    ch(0) | (ch(5) << 5) | (ch(10) << 10)
}

impl TexParam {
    /// `param` = TEXIMAGE_PARAM (0-15 offset/8, 16 repS, 17 repT, 18 flipS, 19 flipT, 20-22 sizeS,
    /// 23-25 sizeT, 26-28 format, 29 color0 transparent), `pltt` = PLTT_BASE.
    pub fn new(param: u32, pltt: u32) -> Self {
        let fmt = ((param >> 26) & 7) as u8;
        TexParam {
            addr: (param & 0xFFFF) * 8,
            rep_s: param & (1 << 16) != 0,
            rep_t: param & (1 << 17) != 0,
            flip_s: param & (1 << 18) != 0,
            flip_t: param & (1 << 19) != 0,
            w: 8 << ((param >> 20) & 7),
            h: 8 << ((param >> 23) & 7),
            fmt,
            c0_transp: param & (1 << 29) != 0,
            pal_base: if fmt == 2 { pltt * 8 } else { pltt * 16 },
        }
    }

    /// Returns (rgb555, alpha 0..31) for integer texel coordinates.
    pub fn texel(&self, snap: &TexSnap, s: i32, t: i32) -> (u16, u8) {
        let x = wrap(s, self.w, self.rep_s, self.flip_s);
        let y = wrap(t, self.h, self.rep_t, self.flip_t);
        let idx = y * self.w as usize + x;
        let base = self.addr as usize;
        let pb = (self.pal_base / 2) as usize;
        match self.fmt {
            1 => {
                let b = snap.b(base + idx);
                let a3 = (b >> 5) as u32;
                (snap.pal(pb + (b & 31) as usize), (a3 * 4 + a3 / 2) as u8)
            }
            2 => {
                let b = snap.b(base + idx / 4);
                let i = (b >> ((idx & 3) * 2)) & 3;
                if i == 0 && self.c0_transp {
                    (0, 0)
                } else {
                    (snap.pal(pb + i as usize), 31)
                }
            }
            3 => {
                let b = snap.b(base + idx / 2);
                let i = (b >> ((idx & 1) * 4)) & 15;
                if i == 0 && self.c0_transp {
                    (0, 0)
                } else {
                    (snap.pal(pb + i as usize), 31)
                }
            }
            4 => {
                let i = snap.b(base + idx);
                if i == 0 && self.c0_transp {
                    (0, 0)
                } else {
                    (snap.pal(pb + i as usize), 31)
                }
            }
            5 => {
                let bpr = (self.w / 4) as usize;
                let blk = (y / 4) * bpr + x / 4;
                let row = snap.b(base + blk * 4 + (y & 3));
                let ti = (row >> ((x & 3) * 2)) & 3;
                let ia = ((base & 0x40000) | 0x20000) + ((base & 0x1FFFF) >> 1) + blk * 2;
                let pw = snap.b(ia) as u16 | ((snap.b(ia + 1) as u16) << 8);
                let mode = pw >> 14;
                let po = pb + ((pw & 0x3FFF) as usize) * 2;
                let c0 = snap.pal(po);
                let c1 = snap.pal(po + 1);
                match (ti, mode) {
                    (0, _) => (c0, 31),
                    (1, _) => (c1, 31),
                    (2, 0) => (snap.pal(po + 2), 31),
                    (2, 1) => (blend555(c0, c1, 4, 4), 31),
                    (2, 2) => (snap.pal(po + 2), 31),
                    (2, _) => (blend555(c0, c1, 5, 3), 31),
                    (_, 2) => (snap.pal(po + 3), 31),
                    (_, 3) => (blend555(c0, c1, 3, 5), 31),
                    _ => (0, 0),
                }
            }
            6 => {
                let b = snap.b(base + idx);
                (snap.pal(pb + (b & 7) as usize), b >> 3)
            }
            7 => {
                let a = base + idx * 2;
                let c = snap.b(a) as u16 | ((snap.b(a + 1) as u16) << 8);
                (c & 0x7FFF, if c & 0x8000 != 0 { 31 } else { 0 })
            }
            _ => (0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> TexSnap {
        TexSnap::new()
    }

    #[test]
    fn a5i3_decode_and_palette_base() {
        let mut s = snap();
        s.img[0] = (20 << 3) | 5; // alpha 20, index 5
        s.pal[16 + 5] = 0x4321; // PLTT_BASE 1 = 16 bytes = 8 entries... base 2 -> entry 16
        let p = TexParam::new((6 << 26) | 0, 2);
        assert_eq!(p.texel(&s, 0, 0), (0x4321, 20));
        s.img[1] = 0xFF; // alpha 31, index 7
        s.pal[16 + 7] = 0x0111;
        assert_eq!(p.texel(&s, 1, 0), (0x0111, 31));
        // alpha 0 texel stays transparent regardless of index
        s.img[2] = 3;
        assert_eq!(p.texel(&s, 2, 0).1, 0);
    }

    #[test]
    fn a3i5_decode() {
        let mut s = snap();
        s.img[0] = (7 << 5) | 3; // alpha 7, index 3
        s.pal[3] = 0x1234;
        let p = TexParam::new((1 << 26) | 0, 0); // fmt 1, 8x8
        let (c, a) = p.texel(&s, 0, 0);
        assert_eq!(c, 0x1234);
        assert_eq!(a, 31);
        s.img[1] = (2 << 5) | 3;
        assert_eq!(p.texel(&s, 1, 0).1, 9);
    }

    #[test]
    fn four_color_and_transparency() {
        let mut s = snap();
        s.img[0] = 0b11_10_01_00;
        s.pal[0] = 10;
        s.pal[1] = 11;
        s.pal[2] = 12;
        s.pal[3] = 13;
        let p = TexParam::new((2 << 26) | (1 << 29), 0);
        assert_eq!(p.texel(&s, 0, 0), (0, 0));
        assert_eq!(p.texel(&s, 1, 0), (11, 31));
        assert_eq!(p.texel(&s, 3, 0), (13, 31));
    }

    #[test]
    fn wrap_modes() {
        // repeat, flip: coordinate 8 (second tile, odd) mirrors to 7
        assert_eq!(wrap(8, 8, true, true), 7);
        assert_eq!(wrap(9, 8, true, true), 6);
        assert_eq!(wrap(8, 8, true, false), 0);
        assert_eq!(wrap(-1, 8, true, false), 7);
        assert_eq!(wrap(100, 8, false, false), 7);
        assert_eq!(wrap(-5, 8, false, false), 0);
    }

    #[test]
    fn compressed_4x4() {
        let mut s = snap();
        // block 0 at addr 0: row0 texels = [0,1,2,3]
        s.img[0] = 0b11_10_01_00;
        // index data at 0x20000: mode 1 (avg), palette offset 0
        s.img[0x20000] = 0;
        s.img[0x20001] = 0x40;
        s.pal[0] = 0x0000;
        s.pal[1] = 0x001F; // c1 red=31
        let p = TexParam::new((5 << 26) | 0, 0);
        assert_eq!(p.texel(&s, 0, 0), (0, 31));
        assert_eq!(p.texel(&s, 1, 0), (0x001F, 31));
        let (c, a) = p.texel(&s, 2, 0);
        assert_eq!((c & 31, a), (15, 31));
        assert_eq!(p.texel(&s, 3, 0).1, 0);
    }
}
