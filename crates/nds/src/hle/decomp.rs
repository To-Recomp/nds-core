//! BIOS decompression / unpack SWIs.
use crate::cpu::{Cpu, Mem};
use crate::iface::CpuId;

/// Destination writer: byte stores (WRAM variants) or buffered halfword stores (VRAM variants).
struct Out {
    base: u32,
    pos: u32,
    vram: bool,
    half: u16,
}

impl Out {
    fn new(base: u32, vram: bool) -> Self {
        Out {
            base,
            pos: 0,
            vram,
            half: 0,
        }
    }
    fn put<M: Mem>(&mut self, m: &mut M, id: CpuId, b: u8) {
        if !self.vram {
            m.write8(id, self.base.wrapping_add(self.pos), b);
        } else if self.pos & 1 == 0 {
            self.half = b as u16;
        } else {
            self.half |= (b as u16) << 8;
            m.write16(id, self.base.wrapping_add(self.pos - 1), self.half);
        }
        self.pos += 1;
    }
    fn get<M: Mem>(&self, m: &mut M, id: CpuId, back: u32) -> u8 {
        let p = self.pos.wrapping_sub(back);
        if self.vram && self.pos & 1 == 1 && p == self.pos - 1 {
            self.half as u8
        } else {
            m.read8(id, self.base.wrapping_add(p))
        }
    }
    /// Flush a dangling low byte (size not a multiple of 2).
    fn finish<M: Mem>(&mut self, m: &mut M, id: CpuId) {
        if self.vram && self.pos & 1 == 1 {
            m.write16(id, self.base.wrapping_add(self.pos - 1), self.half);
        }
    }
}

impl Cpu {
    pub(super) fn lz77<M: Mem>(&mut self, m: &mut M, vram: bool) {
        let id = self.id;
        let mut src = self.r[0];
        let hdr = m.read32(id, src);
        src = src.wrapping_add(4);
        let size = hdr >> 8;
        let mut out = Out::new(self.r[1], vram);
        while out.pos < size {
            let flags = m.read8(id, src);
            src = src.wrapping_add(1);
            for bit in (0..8).rev() {
                if out.pos >= size {
                    break;
                }
                if flags & (1 << bit) == 0 {
                    let b = m.read8(id, src);
                    src = src.wrapping_add(1);
                    out.put(m, id, b);
                } else {
                    let b0 = m.read8(id, src) as u32;
                    let b1 = m.read8(id, src.wrapping_add(1)) as u32;
                    src = src.wrapping_add(2);
                    let len = (b0 >> 4) + 3;
                    let disp = (((b0 & 0xF) << 8) | b1) + 1;
                    for _ in 0..len {
                        if out.pos >= size {
                            break;
                        }
                        let b = out.get(m, id, disp);
                        out.put(m, id, b);
                    }
                }
            }
        }
        out.finish(m, id);
        self.tick(m, size + 20);
    }

    pub(super) fn rle<M: Mem>(&mut self, m: &mut M, vram: bool) {
        let id = self.id;
        let mut src = self.r[0];
        let hdr = m.read32(id, src);
        src = src.wrapping_add(4);
        let size = hdr >> 8;
        let mut out = Out::new(self.r[1], vram);
        while out.pos < size {
            let f = m.read8(id, src);
            src = src.wrapping_add(1);
            if f & 0x80 != 0 {
                let len = (f & 0x7F) as u32 + 3;
                let b = m.read8(id, src);
                src = src.wrapping_add(1);
                for _ in 0..len {
                    if out.pos >= size {
                        break;
                    }
                    out.put(m, id, b);
                }
            } else {
                let len = (f & 0x7F) as u32 + 1;
                for _ in 0..len {
                    let b = m.read8(id, src);
                    src = src.wrapping_add(1);
                    if out.pos < size {
                        out.put(m, id, b);
                    }
                }
            }
        }
        out.finish(m, id);
        self.tick(m, size + 20);
    }

    pub(super) fn huffman<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let mut src = self.r[0];
        let dst = self.r[1];
        let hdr = m.read32(id, src);
        src = src.wrapping_add(4);
        let db = hdr & 0xF;
        let size = hdr >> 8;
        let tree = src;
        let tree_len = (m.read8(id, tree) as u32 + 1) * 2;
        src = tree.wrapping_add(tree_len);
        if db == 0 || db > 8 {
            return;
        }
        let mut written = 0u32;
        let mut word = 0u32;
        let mut wbits = 0u32;
        let mut node = tree.wrapping_add(1);
        let mut bits = 0u32;
        let mut nbits = 0;
        while written < size {
            if nbits == 0 {
                bits = m.read32(id, src);
                src = src.wrapping_add(4);
                nbits = 32;
            }
            let bit = bits >> 31;
            bits <<= 1;
            nbits -= 1;
            let nv = m.read8(id, node) as u32;
            let next = tree
                .wrapping_add(node.wrapping_sub(tree) & !1)
                .wrapping_add(((nv & 0x3F) + 1) * 2)
                .wrapping_add(bit);
            let is_data = nv & (0x80 >> bit) != 0;
            if is_data {
                let d = m.read8(id, next) as u32 & ((1 << db) - 1);
                word |= d << wbits;
                wbits += db;
                if wbits >= 32 {
                    m.write32(id, dst.wrapping_add(written), word);
                    written += 4;
                    word = 0;
                    wbits = 0;
                }
                node = tree.wrapping_add(1);
            } else {
                node = next;
            }
        }
        self.tick(m, size + 20);
    }

    pub(super) fn diff<M: Mem>(&mut self, m: &mut M, vram: bool, wide: bool) {
        let id = self.id;
        let mut src = self.r[0];
        let hdr = m.read32(id, src);
        src = src.wrapping_add(4);
        let size = hdr >> 8;
        let dst = self.r[1];
        if wide {
            let mut acc = 0u16;
            let mut i = 0;
            while i < size {
                acc = acc.wrapping_add(m.read16(id, src.wrapping_add(i)));
                m.write16(id, dst.wrapping_add(i), acc);
                i += 2;
            }
        } else {
            let mut out = Out::new(dst, vram);
            let mut acc = 0u8;
            for i in 0..size {
                acc = acc.wrapping_add(m.read8(id, src.wrapping_add(i)));
                out.put(m, id, acc);
            }
            out.finish(m, id);
        }
        self.tick(m, size + 20);
    }

    pub(super) fn bit_unpack<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let (src, dst, info) = (self.r[0], self.r[1], self.r[2]);
        let src_len = m.read16(id, info) as u32;
        let sw = m.read8(id, info.wrapping_add(2)) as u32;
        let dw = m.read8(id, info.wrapping_add(3)) as u32;
        let off = m.read32(id, info.wrapping_add(4));
        let zero_flag = off & 0x8000_0000 != 0;
        let off = off & 0x7FFF_FFFF;
        if sw == 0 || sw > 8 || dw == 0 || dw > 32 {
            return;
        }
        let mask = (1u32 << sw) - 1;
        let mut word = 0u32;
        let mut wbits = 0u32;
        let mut o = 0u32;
        for i in 0..src_len {
            let b = m.read8(id, src.wrapping_add(i)) as u32;
            let mut p = 0;
            while p < 8 {
                let mut v = (b >> p) & mask;
                if v != 0 || zero_flag {
                    v = v.wrapping_add(off);
                }
                if dw < 32 {
                    v &= (1 << dw) - 1;
                }
                word |= v << wbits;
                wbits += dw;
                if wbits >= 32 {
                    m.write32(id, dst.wrapping_add(o), word);
                    o += 4;
                    word = 0;
                    wbits = 0;
                }
                p += sw;
            }
        }
        self.tick(m, src_len * 4 + 20);
    }
}
