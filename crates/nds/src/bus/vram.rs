//! VRAM banks A..I and their VRAMCNT-driven mapping into the various address spaces.
//!
//! All nine banks live in one flat buffer (the LCDC layout, 0xA4000 bytes). Every mapped address
//! space (engine BG/OBJ windows, ext palettes, texture, ARM7 window, LCDC) is described by a
//! page table whose entries list the (up to 4) physical pages overlapping at that position;
//! reads OR the overlapping banks together and writes go to all of them (like the hardware).

use crate::iface::{TexMem, Vram2d};

pub const VRAM_SIZE: usize = 0xA4000;
const BANK_OFF: [u32; 9] = [
    0, 0x20000, 0x40000, 0x60000, 0x80000, 0x90000, 0x94000, 0x98000, 0xA0000,
];
const BANK_SIZE: [u32; 9] = [
    0x20000, 0x20000, 0x20000, 0x20000, 0x10000, 0x4000, 0x4000, 0x8000, 0x4000,
];
const NONE: u32 = u32::MAX;

#[derive(Clone)]
struct PageMap {
    shift: u32,
    e: Vec<[u32; 4]>,
}

impl PageMap {
    fn new(shift: u32, pages: usize) -> Self {
        PageMap {
            shift,
            e: vec![[NONE; 4]; pages],
        }
    }
    fn clear(&mut self) {
        for e in self.e.iter_mut() {
            *e = [NONE; 4];
        }
    }
    /// Map `len` bytes of vram starting at `vram_off` at map offset `at`.
    fn add(&mut self, at: u32, vram_off: u32, len: u32) {
        let ps = 1u32 << self.shift;
        let mut o = 0;
        while o < len {
            let page = ((at + o) >> self.shift) as usize;
            if let Some(en) = self.e.get_mut(page) {
                if let Some(slot) = en.iter_mut().find(|s| **s == NONE) {
                    *slot = vram_off + o;
                }
            }
            o += ps;
        }
    }
    #[inline]
    fn entry(&self, off: u32) -> Option<(&[u32; 4], usize)> {
        let en = self.e.get((off >> self.shift) as usize)?;
        if en[0] == NONE {
            return None;
        }
        Some((en, (off & ((1 << self.shift) - 1)) as usize))
    }
    #[inline]
    fn r8(&self, mem: &[u8], off: u32) -> u8 {
        let Some((en, p)) = self.entry(off) else {
            return 0;
        };
        let mut v = 0;
        for &b in en.iter().take_while(|b| **b != NONE) {
            v |= mem[b as usize + p];
        }
        v
    }
    #[inline]
    fn r16(&self, mem: &[u8], off: u32) -> u16 {
        let Some((en, p)) = self.entry(off) else {
            return 0;
        };
        let mut v = 0;
        for &b in en.iter().take_while(|b| **b != NONE) {
            let a = b as usize + p;
            v |= u16::from_le_bytes([mem[a], mem[a + 1]]);
        }
        v
    }
    #[inline]
    fn r32(&self, mem: &[u8], off: u32) -> u32 {
        let Some((en, p)) = self.entry(off) else {
            return 0;
        };
        let mut v = 0;
        for &b in en.iter().take_while(|b| **b != NONE) {
            let a = b as usize + p;
            v |= u32::from_le_bytes([mem[a], mem[a + 1], mem[a + 2], mem[a + 3]]);
        }
        v
    }
    #[inline]
    fn w(&self, mem: &mut [u8], off: u32, val: u32, sz: u8) {
        let Some((en, p)) = self.entry(off) else {
            return;
        };
        let en = *en;
        let bytes = val.to_le_bytes();
        for &b in en.iter().take_while(|b| **b != NONE) {
            let a = b as usize + p;
            mem[a..a + sz as usize].copy_from_slice(&bytes[..sz as usize]);
        }
    }
}

pub struct Vram {
    pub mem: Vec<u8>,
    pub cnt: [u8; 9],
    abg: PageMap,
    bbg: PageMap,
    aobj: PageMap,
    bobj: PageMap,
    abgext: PageMap,
    bbgext: PageMap,
    aobjext: PageMap,
    bobjext: PageMap,
    arm7: PageMap,
    lcdc: PageMap,
    tex: PageMap,
    texpal: PageMap,
}

impl Vram {
    pub fn new() -> Self {
        Vram {
            mem: vec![0; VRAM_SIZE],
            cnt: [0; 9],
            abg: PageMap::new(14, 32),
            bbg: PageMap::new(14, 8),
            aobj: PageMap::new(14, 16),
            bobj: PageMap::new(14, 8),
            abgext: PageMap::new(13, 4),
            bbgext: PageMap::new(13, 4),
            aobjext: PageMap::new(13, 1),
            bobjext: PageMap::new(13, 1),
            arm7: PageMap::new(14, 16),
            lcdc: PageMap::new(14, VRAM_SIZE >> 14),
            tex: PageMap::new(14, 32),
            texpal: PageMap::new(14, 6),
        }
    }

    pub fn set_cnt(&mut self, bank: usize, v: u8) {
        let v = match bank {
            0 | 1 => v & 0x9B,
            2 | 3 => v & 0x9F,
            4 => v & 0x87,
            5 | 6 => v & 0x9F,
            7 => v & 0x83,
            _ => v & 0x83,
        };
        if self.cnt[bank] != v {
            self.cnt[bank] = v;
            self.rebuild();
        }
    }

    /// VRAMSTAT bits 0 (C mapped to ARM7) and 1 (D mapped to ARM7).
    pub fn vramstat(&self) -> u8 {
        let c = (self.cnt[2] & 0x87) == 0x82;
        let d = (self.cnt[3] & 0x87) == 0x82;
        c as u8 | (d as u8) << 1
    }

    fn rebuild(&mut self) {
        for m in [
            &mut self.abg,
            &mut self.bbg,
            &mut self.aobj,
            &mut self.bobj,
            &mut self.abgext,
            &mut self.bbgext,
            &mut self.aobjext,
            &mut self.bobjext,
            &mut self.arm7,
            &mut self.lcdc,
            &mut self.tex,
            &mut self.texpal,
        ] {
            m.clear();
        }
        for b in 0..9 {
            let c = self.cnt[b];
            if c & 0x80 == 0 {
                continue;
            }
            let mst = (c & 7) as u32;
            let ofs = ((c >> 3) & 3) as u32;
            let base = BANK_OFF[b];
            let size = BANK_SIZE[b];
            if mst == 0 {
                self.lcdc.add(base, base, size);
                continue;
            }
            match b {
                0..=3 => match mst {
                    1 => self.abg.add(ofs * 0x20000, base, size),
                    2 => {
                        if b < 2 {
                            self.aobj.add((ofs & 1) * 0x20000, base, size)
                        } else {
                            self.arm7.add((ofs & 1) * 0x20000, base, size)
                        }
                    }
                    3 => self.tex.add(ofs * 0x20000, base, size),
                    4 => {
                        if b == 2 {
                            self.bbg.add(0, base, size)
                        } else if b == 3 {
                            self.bobj.add(0, base, size)
                        }
                    }
                    _ => {}
                },
                4 => match mst {
                    1 => self.abg.add(0, base, size),
                    2 => self.aobj.add(0, base, size),
                    3 => self.texpal.add(0, base, size),
                    4 => self.abgext.add(0, base, 0x8000),
                    _ => {}
                },
                5 | 6 => {
                    let foff = (ofs & 1) * 0x4000 + (ofs >> 1) * 0x10000;
                    match mst {
                        1 => self.abg.add(foff, base, size),
                        2 => self.aobj.add(foff, base, size),
                        3 => self
                            .texpal
                            .add(((ofs & 1) + (ofs >> 1) * 4) * 0x4000, base, size),
                        4 => self.abgext.add((ofs & 1) * 0x4000, base, size),
                        5 => self.aobjext.add(0, base, 0x2000),
                        _ => {}
                    }
                }
                7 => match mst {
                    1 => self.bbg.add(0, base, size),
                    2 => self.bbgext.add(0, base, size),
                    _ => {}
                },
                _ => match mst {
                    1 => self.bbg.add(0x8000, base, size),
                    2 => self.bobj.add(0, base, size),
                    3 => self.bobjext.add(0, base, 0x2000),
                    _ => {}
                },
            }
        }
    }

    // ---- ARM9 CPU view -------------------------------------------------------------------

    #[inline]
    pub fn cpu9_read(&self, addr: u32, sz: u8) -> u32 {
        let (map, off) = match (addr >> 21) & 7 {
            0 => (&self.abg, addr & 0x7FFFF),
            1 => (&self.bbg, addr & 0x1FFFF),
            2 => (&self.aobj, addr & 0x3FFFF),
            3 => (&self.bobj, addr & 0x1FFFF),
            _ => (&self.lcdc, addr & 0x1FFFFF),
        };
        match sz {
            1 => map.r8(&self.mem, off) as u32,
            2 => map.r16(&self.mem, off) as u32,
            _ => map.r32(&self.mem, off),
        }
    }

    #[inline]
    pub fn cpu9_write(&mut self, addr: u32, val: u32, sz: u8) {
        let (map, off) = match (addr >> 21) & 7 {
            0 => (&self.abg, addr & 0x7FFFF),
            1 => (&self.bbg, addr & 0x1FFFF),
            2 => (&self.aobj, addr & 0x3FFFF),
            3 => (&self.bobj, addr & 0x1FFFF),
            _ => (&self.lcdc, addr & 0x1FFFFF),
        };
        map.w(&mut self.mem, off, val, sz);
    }

    // ---- ARM7 CPU view (banks C/D) -------------------------------------------------------

    #[inline]
    pub fn cpu7_read(&self, addr: u32, sz: u8) -> u32 {
        let off = addr & 0x3FFFF;
        match sz {
            1 => self.arm7.r8(&self.mem, off) as u32,
            2 => self.arm7.r16(&self.mem, off) as u32,
            _ => self.arm7.r32(&self.mem, off),
        }
    }

    #[inline]
    pub fn cpu7_write(&mut self, addr: u32, val: u32, sz: u8) {
        self.arm7.w(&mut self.mem, addr & 0x3FFFF, val, sz);
    }
}

impl TexMem for Vram {
    fn tex8(&self, off: u32) -> u8 {
        self.tex.r8(&self.mem, off & 0x7FFFF)
    }
    fn tex_pal16(&self, off: u32) -> u16 {
        self.texpal.r16(&self.mem, off)
    }
}

/// Per-engine view handed to the 2D renderers.
pub struct VramView<'a> {
    pub vram: &'a mut Vram,
    pub engine_b: bool,
}

impl Vram2d for VramView<'_> {
    #[inline]
    fn bg16(&self, off: u32) -> u16 {
        let v = &*self.vram;
        if self.engine_b {
            v.bbg.r16(&v.mem, off & 0x1FFFF)
        } else {
            v.abg.r16(&v.mem, off & 0x7FFFF)
        }
    }
    #[inline]
    fn obj16(&self, off: u32) -> u16 {
        let v = &*self.vram;
        if self.engine_b {
            v.bobj.r16(&v.mem, off & 0x1FFFF)
        } else {
            v.aobj.r16(&v.mem, off & 0x3FFFF)
        }
    }
    fn bg_ext_pal16(&self, off: u32) -> u16 {
        let v = &*self.vram;
        let m = if self.engine_b { &v.bbgext } else { &v.abgext };
        m.r16(&v.mem, off & 0x7FFF)
    }
    fn obj_ext_pal16(&self, off: u32) -> u16 {
        let v = &*self.vram;
        let m = if self.engine_b {
            &v.bobjext
        } else {
            &v.aobjext
        };
        m.r16(&v.mem, off & 0x1FFF)
    }
    fn lcdc16(&self, off: u32) -> u16 {
        let o = off as usize;
        if o + 1 < VRAM_SIZE {
            u16::from_le_bytes([self.vram.mem[o], self.vram.mem[o + 1]])
        } else {
            0
        }
    }
    fn lcdc_write16(&mut self, off: u32, val: u16) {
        let o = off as usize;
        if o + 1 < VRAM_SIZE {
            self.vram.mem[o..o + 2].copy_from_slice(&val.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_a_bg_with_offset_and_mirror() {
        let mut v = Vram::new();
        v.set_cnt(0, 0x80 | 1 | (2 << 3)); // A -> BG at +0x40000
        v.cpu9_write(0x0604_0000, 0x1234, 2);
        assert_eq!(v.mem[0], 0x34);
        assert_eq!(v.cpu9_read(0x0604_0000, 2), 0x1234);
        // mirror every 512KB inside the 2MB region
        assert_eq!(v.cpu9_read(0x060C_0000, 2), 0x1234);
        assert_eq!(v.cpu9_read(0x0600_0000, 2), 0);
        let view = VramView {
            vram: &mut v,
            engine_b: false,
        };
        assert_eq!(view.bg16(0x40000), 0x1234);
    }

    #[test]
    fn lcdc_and_disable() {
        let mut v = Vram::new();
        v.set_cnt(1, 0x80); // B -> LCDC
        v.cpu9_write(0x0682_0004, 0xDEADBEEF, 4);
        assert_eq!(v.mem[0x20004], 0xEF);
        assert_eq!(v.cpu9_read(0x0682_0004, 4), 0xDEADBEEF);
        v.set_cnt(1, 0); // disabled
        assert_eq!(v.cpu9_read(0x0682_0004, 4), 0);
        assert_eq!(v.mem[0x20004], 0xEF); // data persists
    }

    #[test]
    fn engine_b_banks_and_arm7() {
        let mut v = Vram::new();
        v.set_cnt(2, 0x80 | 4); // C -> B BG
        v.set_cnt(7, 0x80 | 1); // H -> B BG (overlaps first 32K of C)
        v.set_cnt(8, 0x80 | 2); // I -> B OBJ
        v.mem[0x40000] = 0x11;
        v.mem[0x98000] = 0x22;
        v.mem[0xA0000] = 0x33;
        assert_eq!(v.cpu9_read(0x0620_0000, 1), 0x11 | 0x22);
        assert_eq!(v.cpu9_read(0x0660_0000, 1), 0x33);
        let view = VramView {
            vram: &mut v,
            engine_b: true,
        };
        assert_eq!(view.obj16(0), 0x33);
        v.set_cnt(2, 0x80 | 2 | (1 << 3)); // C -> ARM7 at +0x20000
        assert_eq!(v.vramstat(), 1);
        v.cpu7_write(0x0602_0010, 0xAB, 1);
        assert_eq!(v.mem[0x40010], 0xAB);
        assert_eq!(v.cpu7_read(0x0606_0010, 1), 0xAB); // 256KB mirror
    }

    #[test]
    fn texture_and_ext_palettes() {
        let mut v = Vram::new();
        v.set_cnt(3, 0x80 | 3 | (2 << 3)); // D -> tex slot 2
        v.mem[0x60005] = 0x77;
        assert_eq!(v.tex8(2 * 0x20000 + 5), 0x77);
        assert_eq!(v.tex8(5), 0);
        v.set_cnt(5, 0x80 | 3 | (3 << 3)); // F -> tex pal slot 5
        let f = BANK_OFF[5] as usize;
        v.mem[f + 2] = 0x5A;
        assert_eq!(v.tex_pal16(5 * 0x4000 + 2) & 0xFF, 0x5A);
        v.set_cnt(6, 0x80 | 5); // G -> OBJ ext pal
        v.mem[BANK_OFF[6] as usize + 4] = 0x42;
        let view = VramView {
            vram: &mut v,
            engine_b: false,
        };
        assert_eq!(view.obj_ext_pal16(4) & 0xFF, 0x42);
        v.set_cnt(4, 0x80 | 4); // E -> BG ext pal
        v.mem[BANK_OFF[4] as usize + 0x6002] = 0x99;
        let view = VramView {
            vram: &mut v,
            engine_b: false,
        };
        assert_eq!(view.bg_ext_pal16(0x6002) & 0xFF, 0x99);
    }
}
