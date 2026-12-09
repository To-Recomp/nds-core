//! HLE BIOS. Owner: CPU. See docs/DESIGN.md.
//!
//! SWIs run natively on the calling CPU state (no mode switch). [`Cpu::swi`] returns `false`
//! when the call must be re-executed after the CPU woke from `halted` (IntrWait/VBlankIntrWait):
//! the interpreter rewinds pc to the SWI instruction, a lifted block returns the SWI's own pc.
//! The BIOS IRQ entry/return stubs live in `cpu` (`Cpu::take_irq` / `Cpu::irq_return`).
//!
//! GetSineTable/GetPitchTable/GetVolumeTable return table *values* computed from formulas
//! (sine, pitch exact to the BIOS table in checked entries; volume table approximate).

mod decomp;

use crate::cpu::{Cpu, Mem};
use crate::iface::CpuId;

const REG_IME: u32 = 0x0400_0208;

impl Cpu {
    /// Address of the BIOS interrupt-flag word used by IntrWait.
    pub fn bios_irq_flags_addr(&self) -> u32 {
        if self.id == CpuId::Arm9 {
            self.cp15.dtcm_base.wrapping_add(0x3FF8)
        } else {
            0x0380_FFF8
        }
    }

    /// HLE BIOS call. `num` is the SWI number (ARM: comment bits 23..16, Thumb: low byte).
    /// Returns false if the SWI is blocked waiting for an interrupt and must be re-executed.
    pub fn swi<M: Mem>(&mut self, m: &mut M, num: u32) -> bool {
        let id = self.id;
        match num & 0xFF {
            0x03 => {
                // WaitByLoop: 4 cycles per iteration on ARM9, 4 cycles on ARM7 too.
                let n = self.r[0];
                if n != 0 {
                    self.tick(m, n.saturating_mul(4).min(1 << 28));
                }
                self.r[0] = 0;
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
            0x06 | 0x07 => self.halted = true,
            0x08 if id == CpuId::Arm7 => {
                m.write16(id, 0x0400_0504, self.r[0] as u16);
            }
            0x09 => {
                let (n, d) = (self.r[0] as i32, self.r[1] as i32);
                if d == 0 {
                    self.r[0] = if n < 0 { u32::MAX } else { 1 };
                    self.r[1] = n as u32;
                    self.r[3] = 1;
                } else if n == i32::MIN && d == -1 {
                    self.r[0] = 0x8000_0000;
                    self.r[1] = 0;
                    self.r[3] = 0x8000_0000;
                } else {
                    let q = n / d;
                    self.r[0] = q as u32;
                    self.r[1] = (n % d) as u32;
                    self.r[3] = q.unsigned_abs();
                }
                self.tick(m, 20);
            }
            0x0B => {
                let (src, dst, ctl) = (self.r[0], self.r[1], self.r[2]);
                let len = ctl & 0x1F_FFFF;
                let fill = ctl & (1 << 24) != 0;
                if ctl & (1 << 26) != 0 {
                    let (src, dst) = (src & !3, dst & !3);
                    let fv = if fill { m.read32(id, src) } else { 0 };
                    for i in 0..len {
                        let v = if fill { fv } else { m.read32(id, src.wrapping_add(i * 4)) };
                        m.write32(id, dst.wrapping_add(i * 4), v);
                    }
                } else {
                    let (src, dst) = (src & !1, dst & !1);
                    let fv = if fill { m.read16(id, src) } else { 0 };
                    for i in 0..len {
                        let v = if fill { fv } else { m.read16(id, src.wrapping_add(i * 2)) };
                        m.write16(id, dst.wrapping_add(i * 2), v);
                    }
                }
                self.tick(m, len * 2 + 20);
            }
            0x0C => {
                let (src, dst, ctl) = (self.r[0] & !3, self.r[1] & !3, self.r[2]);
                let len = ((ctl & 0x1F_FFFF) + 7) & !7;
                let fill = ctl & (1 << 24) != 0;
                let fv = if fill { m.read32(id, src) } else { 0 };
                for i in 0..len {
                    let v = if fill { fv } else { m.read32(id, src.wrapping_add(i * 4)) };
                    m.write32(id, dst.wrapping_add(i * 4), v);
                }
                self.tick(m, len + 20);
            }
            0x0D => {
                self.r[0] = isqrt(self.r[0]);
                self.tick(m, 20);
            }
            0x0E => {
                let mut crc = self.r[0] as u16;
                let (ptr, len) = (self.r[1] & !1, self.r[2]);
                for i in 0..len / 2 {
                    let h = m.read16(id, ptr.wrapping_add(i * 2));
                    crc = crc16_step(crc, h as u8);
                    crc = crc16_step(crc, (h >> 8) as u8);
                }
                self.r[0] = crc as u32;
                self.tick(m, len * 2 + 20);
            }
            0x0F => self.r[0] = 0,
            0x10 => self.bit_unpack(m),
            0x11 => self.lz77(m, false),
            0x12 => self.lz77(m, true),
            0x13 => self.huffman(m),
            0x14 => self.rle(m, false),
            0x15 => self.rle(m, true),
            0x16 => self.diff(m, false, false),
            0x17 => self.diff(m, true, false),
            0x18 => self.diff(m, true, true),
            0x1A if id == CpuId::Arm7 => {
                let i = (self.r[0] & 0x3F) as f64;
                self.r[0] = (32768.0 * (i * std::f64::consts::PI / 128.0).sin()).round() as u32;
            }
            0x1B if id == CpuId::Arm7 => {
                let i = self.r[0].min(0x2FF) as f64;
                self.r[0] = (65536.0 * (2f64.powf(i / 768.0) - 1.0)).round() as u32 & 0xFFFF;
            }
            0x1C if id == CpuId::Arm7 => {
                let i = self.r[0].min(0x2D3) as f64;
                self.r[0] = (127.0 * 10f64.powf((i - 723.0) * 0.0062241)).round() as u32;
            }
            0x1E if id == CpuId::Arm7 => self.halted = true,
            _ => {}
        }
        true
    }

    fn intr_wait<M: Mem>(&mut self, m: &mut M, discard: bool, flags: u32) -> bool {
        let id = self.id;
        let addr = self.bios_irq_flags_addr();
        if !self.iw_active && discard {
            let f = m.read32(id, addr);
            m.write32(id, addr, f & !flags);
        }
        let f = m.read32(id, addr);
        if f & flags != 0 {
            m.write32(id, addr, f & !flags);
            self.iw_active = false;
            return true;
        }
        self.iw_active = true;
        m.write32(id, REG_IME, 1);
        self.halted = true;
        false
    }
}

fn crc16_step(mut crc: u16, b: u8) -> u16 {
    crc ^= b as u16;
    for _ in 0..8 {
        crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
    }
    crc
}

fn isqrt(v: u32) -> u32 {
    let mut r = (v as f64).sqrt() as u32;
    while (r as u64) * (r as u64) > v as u64 {
        r -= 1;
    }
    while ((r + 1) as u64) * ((r + 1) as u64) <= v as u64 {
        r += 1;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqrt_exact() {
        assert_eq!(isqrt(0), 0);
        assert_eq!(isqrt(0xFFFF_FFFF), 65535);
        assert_eq!(isqrt(1 << 30), 32768);
        assert_eq!(isqrt(99), 9);
    }
    #[test]
    fn crc_known() {
        // CRC-16/MODBUS of "123456789" is 0x4B37
        let mut c = 0xFFFFu16;
        for b in b"123456789" {
            c = crc16_step(c, *b);
        }
        assert_eq!(c, 0x4B37);
    }
}
