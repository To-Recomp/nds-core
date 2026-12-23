//! GBA BIOS HLE (SWI table of the Game Boy Advance). Used when `Cpu::gba` is set.
//!
//! Cycle charges go straight to `Mem::add_cycles` (GBA cycles, no ARM7 DS double-speed factor) for the
//! routines implemented here; the shared decompressors keep the DS charge.

use super::isqrt;
use crate::cpu::{Cpu, Mem, MODE_IRQ, MODE_SVC, MODE_SYS};

const REG_SOUNDBIAS: u32 = 0x0400_0088;
const IO: u32 = 0x0400_0000;

/// BIOS sine table: 256 entries per full turn, 0x4000 = 1.0. Quarter wave computed, rest mirrored so the
/// table is exactly symmetric and hits 0 / ±0x4000 at the quadrant boundaries.
fn bios_sin(index: u8) -> i32 {
    let quarter =
        |i: u32| (16384.0 * (std::f64::consts::TAU * i as f64 / 256.0).sin()).round() as i32;
    let i = index as u32;
    match i {
        0..=64 => quarter(i),
        65..=128 => quarter(128 - i),
        129..=192 => -quarter(i - 128),
        _ => -quarter(256 - i),
    }
}

/// (sin, cos) for a 16-bit angle (0x10000 = 360 degrees), only the high 8 bits matter.
fn sin_cos(angle: u32) -> (i32, i32) {
    let i = (angle >> 8) as u8;
    (bios_sin(i), bios_sin(i.wrapping_add(64)))
}

/// BIOS ArcTan: input tan in 1.14 fixed point, output angle in 0x4000 = 90 degrees units.
fn arctan(i: i32) -> i32 {
    let a = i.wrapping_mul(i).wrapping_shr(14).wrapping_neg();
    let mut r = 0xA9i32;
    for k in [0x390, 0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
        r = (a.wrapping_mul(r) >> 14).wrapping_add(k);
    }
    i.wrapping_mul(r) >> 16
}

fn arctan2(x: i32, y: i32) -> u32 {
    if y == 0 {
        return ((x >> 16) & 0x8000) as u32;
    }
    if x == 0 {
        return (((y >> 16) & 0x8000) + 0x4000) as u32;
    }
    let (ax, ay) = (x.unsigned_abs(), y.unsigned_abs());
    if ax > ay || (ax == ay && !(x < 0 && y < 0)) {
        let t = arctan(((y as i64) << 14).wrapping_div(x as i64) as i32);
        if x < 0 {
            (0x8000 + t) as u32 & 0xFFFF
        } else {
            (0x10000 + t) as u32 & 0xFFFF
        }
    } else {
        let t = arctan(((x as i64) << 14).wrapping_div(y as i64) as i32);
        ((0x4000 + ((y >> 16) & 0x8000)) - t) as u32 & 0xFFFF
    }
}

/// Signed division as the BIOS reports it: (quotient, remainder, |quotient|).
fn divide(n: i32, d: i32) -> (u32, u32, u32) {
    if d == 0 {
        (if n < 0 { u32::MAX } else { 1 }, n as u32, 1)
    } else if n == i32::MIN && d == -1 {
        (0x8000_0000, 0, 0x8000_0000)
    } else {
        let q = n / d;
        (q as u32, (n % d) as u32, q.unsigned_abs())
    }
}

impl Cpu {
    /// Same contract as [`Cpu::swi`]: false = blocked, re-execute after wake-up.
    pub(super) fn swi_gba<M: Mem>(&mut self, m: &mut M, num: u32) -> bool {
        match num & 0xFF {
            0x00 => self.gba_soft_reset(m),
            0x01 => self.gba_ram_reset(m),
            0x02 => self.halted = true,
            // Stop writes HALTCNT bit 7 like the BIOS does, so the machine knows it has to wait for the keypad.
            0x03 => {
                m.write8(self.id, 0x0400_0301, 0x80);
                self.halted = true;
            }
            0x04 => {
                let (d, f) = (self.r[0] != 0, self.r[1]);
                return self.intr_wait(m, d, f);
            }
            0x05 => {
                self.r[0] = 1;
                self.r[1] = 1;
                return self.intr_wait(m, true, 1);
            }
            0x06 => {
                let (q, r, a) = divide(self.r[0] as i32, self.r[1] as i32);
                (self.r[0], self.r[1], self.r[3]) = (q, r, a);
                m.add_cycles(20);
            }
            0x07 => {
                let (q, r, a) = divide(self.r[1] as i32, self.r[0] as i32);
                (self.r[0], self.r[1], self.r[3]) = (q, r, a);
                m.add_cycles(20);
            }
            0x08 => {
                self.r[0] = isqrt(self.r[0]);
                m.add_cycles(20);
            }
            0x09 => {
                self.r[0] = arctan(self.r[0] as i32) as u32;
                m.add_cycles(20);
            }
            0x0A => {
                self.r[0] = arctan2(self.r[0] as i32, self.r[1] as i32);
                m.add_cycles(30);
            }
            0x0B => self.gba_cpu_set(m),
            0x0C => self.gba_cpu_fast_set(m),
            0x0D => self.r[0] = 0xBAAE_187F,
            0x0E => self.gba_bg_affine_set(m),
            0x0F => self.gba_obj_affine_set(m),
            0x10 => self.bit_unpack(m),
            0x11 => self.lz77(m, false),
            0x12 => self.lz77(m, true),
            0x13 => self.huffman(m),
            0x14 => self.rle(m, false),
            0x15 => self.rle(m, true),
            0x16 => self.diff(m, false, false),
            0x17 => self.diff(m, true, false),
            0x18 => self.diff(m, true, true),
            0x19 => {
                // The BIOS ramps the bias level to 0x000 (r0 = 0) or 0x200; set it directly.
                let cur = m.read16(self.id, REG_SOUNDBIAS);
                let level = if self.r[0] == 0 { 0 } else { 0x200 };
                m.write16(self.id, REG_SOUNDBIAS, (cur & !0x3FF) | level);
            }
            // Sound driver family, MIDI and MultiBoot: not provided, report 0.
            0x1A..=0x1F | 0x25 => self.r[0] = 0,
            _ => {}
        }
        true
    }

    fn gba_cpu_set<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let (src, dst, ctl) = (self.r[0], self.r[1], self.r[2]);
        let len = ctl & 0x1F_FFFF;
        let fill = ctl & (1 << 24) != 0;
        if ctl & (1 << 26) != 0 {
            let (src, dst) = (src & !3, dst & !3);
            let fv = if fill { m.read32(id, src) } else { 0 };
            for i in 0..len {
                let v = if fill {
                    fv
                } else {
                    m.read32(id, src.wrapping_add(i * 4))
                };
                m.write32(id, dst.wrapping_add(i * 4), v);
            }
        } else {
            let (src, dst) = (src & !1, dst & !1);
            let fv = if fill { m.read16(id, src) } else { 0 };
            for i in 0..len {
                let v = if fill {
                    fv
                } else {
                    m.read16(id, src.wrapping_add(i * 2))
                };
                m.write16(id, dst.wrapping_add(i * 2), v);
            }
        }
        m.add_cycles(len * 2 + 20);
    }

    fn gba_cpu_fast_set<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let (src, dst, ctl) = (self.r[0] & !3, self.r[1] & !3, self.r[2]);
        let len = ((ctl & 0x1F_FFFF) + 7) & !7;
        let fill = ctl & (1 << 24) != 0;
        let fv = if fill { m.read32(id, src) } else { 0 };
        for i in 0..len {
            let v = if fill {
                fv
            } else {
                m.read32(id, src.wrapping_add(i * 4))
            };
            m.write32(id, dst.wrapping_add(i * 4), v);
        }
        m.add_cycles(len * 2 + 20);
    }

    /// r0 = source (ox s32, oy s32, cx s16, cy s16, sx s16, sy s16, angle u16, pad), r1 = dest
    /// (pa pb pc pd s16, dx dy s32), r2 = count.
    fn gba_bg_affine_set<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let (mut src, mut dst) = (self.r[0], self.r[1]);
        for _ in 0..self.r[2] {
            let ox = m.read32(id, src) as i32;
            let oy = m.read32(id, src.wrapping_add(4)) as i32;
            let cx = m.read16(id, src.wrapping_add(8)) as i16 as i32;
            let cy = m.read16(id, src.wrapping_add(10)) as i16 as i32;
            let sx = m.read16(id, src.wrapping_add(12)) as i16 as i32;
            let sy = m.read16(id, src.wrapping_add(14)) as i16 as i32;
            let (s, c) = sin_cos(m.read16(id, src.wrapping_add(16)) as u32);
            let a = (sx * c) >> 14;
            let b = -((sx * s) >> 14);
            let cc = (sy * s) >> 14;
            let d = (sy * c) >> 14;
            let dx = ox.wrapping_sub(a.wrapping_mul(cx).wrapping_add(b.wrapping_mul(cy)));
            let dy = oy.wrapping_sub(cc.wrapping_mul(cx).wrapping_add(d.wrapping_mul(cy)));
            for (k, v) in [a, b, cc, d].into_iter().enumerate() {
                m.write16(id, dst.wrapping_add(k as u32 * 2), v as u16);
            }
            m.write32(id, dst.wrapping_add(8), dx as u32);
            m.write32(id, dst.wrapping_add(12), dy as u32);
            src = src.wrapping_add(20);
            dst = dst.wrapping_add(16);
        }
        m.add_cycles(self.r[2].wrapping_mul(30));
    }

    /// r0 = source (sx s16, sy s16, angle u16, pad), r1 = dest, r2 = count, r3 = byte stride between
    /// the four output halfwords (pa pb pc pd).
    fn gba_obj_affine_set<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let (mut src, mut dst, stride) = (self.r[0], self.r[1], self.r[3]);
        for _ in 0..self.r[2] {
            let sx = m.read16(id, src) as i16 as i32;
            let sy = m.read16(id, src.wrapping_add(2)) as i16 as i32;
            let (s, c) = sin_cos(m.read16(id, src.wrapping_add(4)) as u32);
            let vals = [
                (sx * c) >> 14,
                -((sx * s) >> 14),
                (sy * s) >> 14,
                (sy * c) >> 14,
            ];
            for (k, v) in vals.into_iter().enumerate() {
                m.write16(
                    id,
                    dst.wrapping_add(stride.wrapping_mul(k as u32)),
                    v as u16,
                );
            }
            src = src.wrapping_add(8);
            dst = dst.wrapping_add(stride.wrapping_mul(4));
        }
        m.add_cycles(self.r[2].wrapping_mul(30));
    }

    fn clear_mem<M: Mem>(&self, m: &mut M, base: u32, bytes: u32) {
        for i in 0..bytes / 4 {
            m.write32(self.id, base.wrapping_add(i * 4), 0);
        }
        m.add_cycles(bytes / 4);
    }

    fn gba_ram_reset<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let flags = self.r[0];
        // Force blank first so clearing VRAM/palette never races the display.
        m.write16(id, IO, 0x80);
        if flags & 0x01 != 0 {
            self.clear_mem(m, 0x0200_0000, 0x4_0000);
        }
        if flags & 0x02 != 0 {
            self.clear_mem(m, 0x0300_0000, 0x7E00);
        }
        if flags & 0x04 != 0 {
            self.clear_mem(m, 0x0500_0000, 0x400);
        }
        if flags & 0x08 != 0 {
            self.clear_mem(m, 0x0600_0000, 0x1_8000);
        }
        if flags & 0x10 != 0 {
            self.clear_mem(m, 0x0700_0000, 0x400);
        }
        let zero = |m: &mut M, from: u32, to: u32| {
            let mut o = from;
            while o < to {
                m.write16(id, IO + o, 0);
                o += 2;
            }
        };
        if flags & 0x20 != 0 {
            zero(m, 0x120, 0x12E);
            m.write16(id, IO + 0x134, 0x8000);
            zero(m, 0x140, 0x142);
            zero(m, 0x150, 0x15A);
        }
        if flags & 0x40 != 0 {
            // PSG registers only accept writes while the master enable is on.
            m.write16(id, IO + 0x84, 0x80);
            zero(m, 0x60, 0x82);
            zero(m, 0xA0, 0xA8);
            m.write16(id, IO + 0x84, 0);
            m.write16(id, REG_SOUNDBIAS, 0x200);
        }
        if flags & 0x80 != 0 {
            zero(m, 0x08, 0x20);
            m.write16(id, IO + 0x20, 0x100);
            m.write16(id, IO + 0x26, 0x100);
            m.write16(id, IO + 0x30, 0x100);
            m.write16(id, IO + 0x36, 0x100);
            for off in [
                0x22, 0x24, 0x28, 0x2A, 0x2C, 0x2E, 0x32, 0x34, 0x38, 0x3A, 0x3C, 0x3E,
            ] {
                m.write16(id, IO + off, 0);
            }
            zero(m, 0x40, 0x56);
            zero(m, 0xB0, 0xE0);
            zero(m, 0x100, 0x110);
            zero(m, 0x132, 0x134);
            zero(m, 0x200, 0x200 + 2);
            m.write16(id, IO + 0x202, 0xFFFF);
            m.write16(id, IO + 0x208, 0);
        }
    }

    fn gba_soft_reset<M: Mem>(&mut self, m: &mut M) {
        let id = self.id;
        let ret = if m.read8(id, 0x0300_7FFA) == 0 {
            0x0800_0000
        } else {
            0x0200_0000
        };
        self.clear_mem(m, 0x0300_7E00, 0x200);
        for mode in [MODE_SVC, MODE_IRQ, MODE_SYS] {
            self.set_mode(mode);
            self.r[14] = 0;
        }
        self.r = [0; 16];
        self.iw_active = false;
        // Post-BIOS state: system mode, ARM state, FIQ masked, IRQs enabled.
        self.set_entry(ret, 0x0300_7F00, 0x0300_7FA0, 0x0300_7FE0);
        self.cpsr |= 0x40;
    }
}

#[cfg(test)]
mod tests;
