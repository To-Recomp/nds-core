//! ARM946E-S system control coprocessor (ARM9 only): control register, TCM regions, wait-for-interrupt.
use super::{Cpu, Mem};
use crate::bus::cache::{BUFFERABLE, CACHE_D, CACHE_I};
use crate::iface::CpuId;

#[derive(Clone)]
pub struct Cp15 {
    /// c1,c0,0 control register.
    pub control: u32,
    /// c9,c1,0 DTCM region register.
    pub dtcm_reg: u32,
    /// c9,c1,1 ITCM region register.
    pub itcm_reg: u32,
    /// Current DTCM base (bits 31..12 of `dtcm_reg`); used by the HLE IRQ entry.
    pub dtcm_base: u32,
    /// Readback storage for every other register, indexed (crn<<7)|(crm<<3)|op2.
    regs: Box<[u32; 2048]>,
}

fn region_size(reg: u32) -> u32 {
    let f = (reg >> 1) & 0x1F;
    if f >= 23 {
        u32::MAX
    } else {
        512u32 << f
    }
}

impl Cp15 {
    pub fn new() -> Self {
        Cp15 {
            control: 0x0005_2078,
            dtcm_reg: 0x027C_000A,
            itcm_reg: 0x0000_0020,
            dtcm_base: 0x027C_0000,
            regs: Box::new([0; 2048]),
        }
    }
    /// ITCM enable bit (control bit 18).
    pub fn itcm_enabled(&self) -> bool {
        self.control & (1 << 18) != 0
    }
    pub fn dtcm_enabled(&self) -> bool {
        self.control & (1 << 16) != 0
    }
}

impl Default for Cp15 {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn key(crn: u32, crm: u32, op2: u32) -> usize {
    (((crn & 15) << 7) | ((crm & 15) << 3) | (op2 & 7)) as usize
}

impl Cpu {
    /// Push the current TCM configuration to the bus.
    pub fn cp15_apply<M: Mem>(&mut self, m: &mut M) {
        let c = &self.cp15;
        m.set_itcm(c.itcm_enabled(), region_size(c.itcm_reg));
        m.set_dtcm(
            c.dtcm_enabled(),
            c.dtcm_reg & 0xFFFF_F000,
            region_size(c.dtcm_reg),
        );
        // Cache timing model: per-4KiB-page attributes of the 16 MiB main-RAM window from the PU regions.
        let pu = c.control & 1 != 0;
        let (i_on, d_on) = (
            pu && c.control & (1 << 12) != 0,
            pu && c.control & (1 << 2) != 0,
        );
        let mut pages = vec![0u8; 4096];
        if i_on || d_on {
            let (dc, ic, wb) = (
                c.regs[key(2, 0, 0)],
                c.regs[key(2, 0, 1)],
                c.regs[key(3, 0, 0)],
            );
            for r in 0..8u32 {
                let reg = c.regs[key(6, r, 0)];
                if reg & 1 == 0 {
                    continue;
                }
                let size = 2u64 << ((reg >> 1) & 0x1F);
                let base = (reg & 0xFFFF_F000) as u64 & !(size - 1);
                let attr = (if dc >> r & 1 != 0 { CACHE_D } else { 0 })
                    | (if ic >> r & 1 != 0 { CACHE_I } else { 0 })
                    | (if wb >> r & 1 != 0 { BUFFERABLE } else { 0 });
                // Higher region numbers take priority, so later regions overwrite.
                for (i, p) in pages.iter_mut().enumerate() {
                    let a = 0x0200_0000u64 + (i as u64) * 4096;
                    if a >= base && a < base + size {
                        *p = attr;
                    }
                }
            }
        }
        m.set_cache(i_on, d_on, &pages);
    }

    /// MRC p15, op1, Rd, CRn, CRm, op2
    pub fn cp15_read<M: Mem>(
        &mut self,
        _m: &mut M,
        _op1: u32,
        crn: u32,
        crm: u32,
        op2: u32,
    ) -> u32 {
        match (crn, crm, op2) {
            (0, 0, 1) => 0x0F0D_2112,
            (0, 0, 2) => 0x0014_0180,
            (0, 0, _) => 0x4105_9461,
            (1, 0, 0) => self.cp15.control,
            (9, 1, 0) => self.cp15.dtcm_reg,
            (9, 1, 1) => self.cp15.itcm_reg,
            _ => self.cp15.regs[key(crn, crm, op2)],
        }
    }

    /// MCR p15, op1, Rd, CRn, CRm, op2
    pub fn cp15_write<M: Mem>(
        &mut self,
        m: &mut M,
        _op1: u32,
        crn: u32,
        crm: u32,
        op2: u32,
        v: u32,
    ) {
        if self.id != CpuId::Arm9 {
            return;
        }
        match (crn, crm, op2) {
            (1, 0, 0) => {
                self.cp15.control = (v & 0x000F_F085) | 0x78;
                self.cp15_apply(m);
            }
            (9, 1, 0) => {
                self.cp15.dtcm_reg = v;
                self.cp15.dtcm_base = v & 0xFFFF_F000;
                self.cp15_apply(m);
            }
            (9, 1, 1) => {
                self.cp15.itcm_reg = v;
                self.cp15_apply(m);
            }
            (7, 0, 4) => self.halted = true,
            (7, 8, 2) => self.halted = true,
            (7, 5, 0) => m.invalidate_cache(true, false),
            (7, 6, 0) | (7, 14, 0) => m.invalidate_cache(false, true),
            (7, 7, 0) => m.invalidate_cache(true, true),
            (7, _, _) => {}
            (2 | 3 | 6, _, _) => {
                self.cp15.regs[key(crn, crm, op2)] = v;
                self.cp15_apply(m);
            }
            _ => self.cp15.regs[key(crn, crm, op2)] = v,
        }
    }
}
