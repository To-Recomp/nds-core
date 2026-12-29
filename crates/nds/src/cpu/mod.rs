//! CPU state + interpreter. Owner: CPU. See docs/DESIGN.md.
//!
//! One `Cpu` struct implements both the ARM9 (ARMv5TE) and the ARM7 (ARMv4T), ARM and Thumb.
//! Instruction semantics are generic over [`Mem`] (implemented by `Bus` and by test fakes);
//! `Cpu::run(&mut Bus, until)` is the contract entry point used by the scheduler.
//!
//! Conventions
//! - `r[15]` always holds the address of the NEXT instruction to execute (bit0 clear; Thumb state
//!   is in `cpsr` bit 5). Inside an instruction it is already advanced past it. Reading r15 as an
//!   operand therefore yields `r[15] + 4` (ARM) / `r[15] + 2` (Thumb) – see [`Cpu::get_reg`].
//! - Block dispatch / provider lookup pcs carry the Thumb flag in bit 0 (`Cpu::pc_state`).
//! - Cycles are charged to `bus.cycles` in ARM9 units (ARM7 instruction = 2 units per cycle).
//! - The BIOS is HLE: SWIs run natively (`Cpu::swi`), IRQs enter IRQ mode, push
//!   `{r0-r3,r12,lr}`, and jump to the user handler pointer (ARM9: DTCM base + 0x3FFC,
//!   ARM7: 0x0380FFFC) with `lr` = a magic BIOS return address that is intercepted.
//!   Undefined/abort exceptions that would vector into the (absent) BIOS set `Cpu::crashed`.
//!
//! # Lifter API
//! Everything recompiled code needs is `pub` on `Cpu` (all memory helpers charge cycles):
//! - State: `r`, `cpsr`, `halted`, `crashed`; `id`, `is_v5()`.
//! - Registers: `get_reg(n)` (n==15 reads `r[15]` + pipeline offset: set `r[15] = insn_addr + size`
//!   first, or substitute constants), `set_reg(n, v)` (n==15 = plain branch, no interworking),
//!   `write_reg_pc(v)` (ARM9 `LDR pc`/`LDM pc`/`POP pc`/`BX` style: bit0 -> Thumb on v5; on v4 plain
//!   word/halfword-aligned branch), `bx(v)` (always interworks), `set_pc_state(v)` (bit0 = Thumb),
//!   `pc_state()`, `branch_link_ex(target)`.
//! - Flags: `flag_n/z/c/v/q()`, `set_flags_nz(res)`, `set_flags_nzcv(res, c, v)`, `set_flag_c(c)`,
//!   `set_flag_q()`, `cond_pass(cond)`, `add_with_carry(a, b, cin) -> (res, c, v)` (assoc fn),
//!   `adds/subs/adcs/sbcs(a, b)` (set NZCV, return result), `shift(val, ty, amt, cin) -> (res, c)`.
//! - Modes: `set_cpsr(v)` (full write with bank switching), `set_mode(m)`, `spsr()`, `set_spsr(v)`,
//!   `restore_spsr()` (cpsr <- spsr), `msr(field_mask, v, spsr)`, `user_reg/set_user_reg`.
//! - Memory (generic `M: Mem`, e.g. `Bus`): `ldr8, ldrsb, ldrh, ldrsh, ldr32_rot, str8, str16, str32`,
//!   plus `fetch_cost(m, addr, size)` to charge a non-sequential fetch, `tick(m, n)` to charge `n` cpu cycles.
//! - Saturating/DSP: `qadd, qsub` (set Q), `smul16(a, hi_a, b, hi_b)`.
//! - System: `swi(m, num) -> bool` (false = SWI must be re-executed after the CPU woke from `halted`;
//!   the caller returns the pc of the SWI instruction), `cp15_read/cp15_write`, `undefined(m, pc)`.
//! - Block ABI: `BlockFn(&mut Cpu, &mut Bus) -> u32` returns the next pc (bit0 = Thumb); `run` calls
//!   `set_pc_state` and handles IRQs/halts between blocks.

mod arm;
mod cp15;
mod thumb;

#[cfg(test)]
mod tests;

use crate::bus::Bus;
use crate::iface::CpuId;

pub use cp15::Cp15;

pub const FLAG_N: u32 = 1 << 31;
pub const FLAG_Z: u32 = 1 << 30;
pub const FLAG_C: u32 = 1 << 29;
pub const FLAG_V: u32 = 1 << 28;
pub const FLAG_Q: u32 = 1 << 27;
pub const FLAG_I: u32 = 1 << 7;
pub const FLAG_F: u32 = 1 << 6;
pub const FLAG_T: u32 = 1 << 5;

pub const MODE_USR: u32 = 0x10;
pub const MODE_FIQ: u32 = 0x11;
pub const MODE_IRQ: u32 = 0x12;
pub const MODE_SVC: u32 = 0x13;
pub const MODE_ABT: u32 = 0x17;
pub const MODE_UND: u32 = 0x1B;
pub const MODE_SYS: u32 = 0x1F;

/// Magic BIOS addresses the HLE IRQ entry returns to (intercepted in `step`).
pub const ARM9_IRQ_RET: u32 = 0xFFFF_0F00;
pub const ARM7_IRQ_RET: u32 = 0x0000_0F00;

/// Memory as seen by one CPU. `Bus` implements it; tests use a flat fake.
pub trait Mem {
    fn read8(&mut self, id: CpuId, addr: u32) -> u8;
    fn read16(&mut self, id: CpuId, addr: u32) -> u16;
    fn read32(&mut self, id: CpuId, addr: u32) -> u32;
    /// Debug: interpreter pc of the store about to be issued (watchpoints only).
    #[inline]
    fn store_pc(&mut self, _id: CpuId, _pc: u32, _lr: u32, _sp: u32) {}
    /// Debug: data load about to be issued (read watchpoints only).
    #[inline]
    fn load_note(&mut self, _id: CpuId, _addr: u32, _pc: u32, _lr: u32) {}
    fn write8(&mut self, id: CpuId, addr: u32, v: u8);
    fn write16(&mut self, id: CpuId, addr: u32, v: u16);
    fn write32(&mut self, id: CpuId, addr: u32, v: u32);
    /// Extra ARM9-unit cycles for a non-sequential access.
    fn cost(&self, id: CpuId, addr: u32, is32: bool) -> u32;
    /// Instruction-fetch flavour of [`Mem::cost`] (ARM9 I-cache aware).
    fn cost_i(&self, id: CpuId, addr: u32, is32: bool) -> u32 {
        self.cost(id, addr, is32)
    }
    /// Store flavour of [`Mem::cost`] (ARM9 write buffer aware).
    fn cost_w(&self, id: CpuId, addr: u32, is32: bool) -> u32 {
        self.cost(id, addr, is32)
    }
    /// True when sequential fetches at `addr` still cross cache lines that must be charged (ARM9 I-cache on).
    fn icache_active(&self, _addr: u32) -> bool {
        false
    }
    /// CP15 cache configuration: enables and the per-4KiB-page attribute table of the main-RAM window.
    fn set_cache(&mut self, _i_on: bool, _d_on: bool, _pages: &[u8]) {}
    /// CP15 c7 invalidate operations.
    fn invalidate_cache(&mut self, _instr: bool, _data: bool) {}
    fn add_cycles(&mut self, n: u32);
    /// GBA lifted code, between two instructions of a block: true when the interpreter would now leave its inner loop
    /// (slice end, halt request) or take an interrupt, so the block must return at this instruction boundary and let
    /// the dispatcher decide. Keeps recompiled and interpreted runs cycle- and event-exact.
    #[inline]
    fn must_yield(&self, _cpsr: u32) -> bool {
        false
    }
    fn set_itcm(&mut self, enabled: bool, size: u32);
    fn set_dtcm(&mut self, enabled: bool, base: u32, size: u32);
}

impl Mem for Bus {
    #[inline]
    fn load_note(&mut self, id: CpuId, addr: u32, pc: u32, lr: u32) {
        if self.rwatch.is_some() {
            self.rwatch_note(id, addr, pc, lr);
        }
    }
    #[inline]
    fn store_pc(&mut self, id: CpuId, pc: u32, lr: u32, sp: u32) {
        if let Some(w) = self.watch.as_mut() {
            w.sp[id as usize & 1] = sp;
            w.pc[id as usize & 1] = pc;
            w.lr[id as usize & 1] = lr;
        }
    }
    #[inline]
    fn read8(&mut self, id: CpuId, addr: u32) -> u8 {
        Bus::read8(self, id, addr)
    }
    #[inline]
    fn read16(&mut self, id: CpuId, addr: u32) -> u16 {
        Bus::read16(self, id, addr)
    }
    #[inline]
    fn read32(&mut self, id: CpuId, addr: u32) -> u32 {
        Bus::read32(self, id, addr)
    }
    #[inline]
    fn write8(&mut self, id: CpuId, addr: u32, v: u8) {
        Bus::write8(self, id, addr, v)
    }
    #[inline]
    fn write16(&mut self, id: CpuId, addr: u32, v: u16) {
        Bus::write16(self, id, addr, v)
    }
    #[inline]
    fn write32(&mut self, id: CpuId, addr: u32, v: u32) {
        Bus::write32(self, id, addr, v)
    }
    #[inline]
    fn cost(&self, id: CpuId, addr: u32, is32: bool) -> u32 {
        Bus::access_cost(self, id, addr, is32)
    }
    #[inline]
    fn cost_i(&self, id: CpuId, addr: u32, is32: bool) -> u32 {
        Bus::fetch_cost(self, id, addr, is32)
    }
    #[inline]
    fn cost_w(&self, id: CpuId, addr: u32, is32: bool) -> u32 {
        Bus::store_cost(self, id, addr, is32)
    }
    #[inline]
    fn icache_active(&self, addr: u32) -> bool {
        self.cache.icache_active(addr)
    }
    fn set_cache(&mut self, i_on: bool, d_on: bool, pages: &[u8]) {
        self.cache.configure(i_on, d_on, pages)
    }
    fn invalidate_cache(&mut self, instr: bool, data: bool) {
        self.cache.invalidate(instr, data)
    }
    #[inline]
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    fn set_itcm(&mut self, enabled: bool, size: u32) {
        Bus::set_itcm(self, enabled, size)
    }
    fn set_dtcm(&mut self, enabled: bool, base: u32, size: u32) {
        Bus::set_dtcm(self, enabled, base, size)
    }
}

#[inline]
fn mode_idx(mode: u32) -> usize {
    match mode & 0x1F {
        0x11 => 1,
        0x12 => 2,
        0x13 => 3,
        0x17 => 4,
        0x1B => 5,
        _ => 0,
    }
}

#[derive(Clone)]
pub struct Cpu {
    pub id: CpuId,
    /// r0-r15 of the current mode view (banking is internal). r15 = address of the next instruction.
    pub r: [u32; 16],
    pub cpsr: u32,
    /// Waiting for interrupt (halt SWI / CP15 wait-for-interrupt). Bus clears it when an enabled IRQ becomes pending.
    pub halted: bool,
    /// Hit an exception that vectors into the absent BIOS (undefined instruction etc.). The CPU stops.
    pub crashed: bool,
    pub fault_pc: u32,
    pub(crate) v5: bool,
    /// GBA mode: SWI numbers follow the GBA BIOS table (`hle/gba.rs`) instead of the DS one.
    pub gba: bool,
    bank_sp: [u32; 6],
    bank_lr: [u32; 6],
    spsr: [u32; 6],
    fiq_hi: [u32; 5],
    usr_hi: [u32; 5],
    pub cp15: Cp15,
    /// IntrWait in progress (flags to wait for are still in r0/r1).
    pub(crate) iw_active: bool,
    tcm_synced: bool,
    /// Next sequential fetch address (to charge only non-sequential fetches).
    next_seq: u32,
}

impl Cpu {
    /// The registers, modes and flags of an ARM7 (the Game Boy Advance's CPU) for save states (see `nds_state`). CP15 is
    /// not saved: an ARM7 has none. The core type (`id`, `v5`, `gba`) is the machine's, not the state's.
    pub fn state_arm7(&mut self, s: &mut dyn nds_state::Stream) {
        let Cpu {
            id: _,
            r,
            cpsr,
            halted,
            crashed,
            fault_pc,
            v5: _,
            gba: _,
            bank_sp,
            bank_lr,
            spsr,
            fiq_hi,
            usr_hi,
            cp15: _,
            iw_active,
            tcm_synced: _,
            next_seq,
        } = self;
        s.u32s(r);
        s.u32(cpsr);
        s.bool(halted);
        s.bool(crashed);
        s.u32(fault_pc);
        s.u32s(bank_sp);
        s.u32s(bank_lr);
        s.u32s(spsr);
        s.u32s(fiq_hi);
        s.u32s(usr_hi);
        s.bool(iw_active);
        s.u32(next_seq);
    }

    /// Reset to the state BIOS leaves after direct boot: system mode, given entry/stack pointers.
    pub fn new(id: CpuId) -> Self {
        Cpu {
            id,
            r: [0; 16],
            cpsr: MODE_SYS | FLAG_I | FLAG_F,
            halted: false,
            crashed: false,
            fault_pc: 0,
            v5: id == CpuId::Arm9,
            gba: false,
            bank_sp: [0; 6],
            bank_lr: [0; 6],
            spsr: [0; 6],
            fiq_hi: [0; 5],
            usr_hi: [0; 5],
            cp15: Cp15::new(),
            iw_active: false,
            tcm_synced: id == CpuId::Arm7,
            next_seq: u32::MAX,
        }
    }

    /// ARM7TDMI of a Game Boy Advance (ARMv4T, GBA BIOS HLE). Same state and interpreter as the DS ARM7.
    pub fn new_gba() -> Self {
        let mut c = Cpu::new(CpuId::Arm7);
        c.gba = true;
        c
    }

    /// Set pc (bit0 = Thumb) and SP values for system/irq/svc modes as the BIOS boot code would.
    /// Leaves the CPU in system mode with IRQs enabled.
    pub fn set_entry(&mut self, pc: u32, sp_sys: u32, sp_irq: u32, sp_svc: u32) {
        self.set_cpsr(MODE_SYS | FLAG_I | FLAG_F);
        self.bank_sp[2] = sp_irq;
        self.bank_sp[3] = sp_svc;
        self.bank_sp[0] = sp_sys;
        self.r[13] = sp_sys;
        self.set_pc_state(pc);
        self.cpsr &= !(FLAG_I | FLAG_F);
        self.halted = false;
        self.crashed = false;
    }

    /// Address of the next instruction to execute (no Thumb flag).
    #[inline]
    pub fn pc(&self) -> u32 {
        self.r[15]
    }

    /// Next pc with bit0 = Thumb (block ABI / provider convention).
    #[inline]
    pub fn pc_state(&self) -> u32 {
        self.r[15] | ((self.cpsr >> 5) & 1)
    }

    #[inline]
    pub fn is_thumb(&self) -> bool {
        self.cpsr & FLAG_T != 0
    }
    #[inline]
    pub fn is_v5(&self) -> bool {
        self.v5
    }

    /// Branch to `v` where bit0 selects Thumb state.
    #[inline]
    pub fn set_pc_state(&mut self, v: u32) {
        if v & 1 != 0 {
            self.cpsr |= FLAG_T;
            self.r[15] = v & !1;
        } else {
            self.cpsr &= !FLAG_T;
            self.r[15] = v & !3;
        }
    }

    /// Always-interworking branch (BX).
    #[inline]
    pub fn bx(&mut self, v: u32) {
        self.set_pc_state(v);
    }

    /// Write to pc from a load / pop: interworks on ARMv5, plain aligned branch on ARMv4T.
    #[inline]
    pub fn write_reg_pc(&mut self, v: u32) {
        if self.v5 {
            self.set_pc_state(v);
        } else if self.cpsr & FLAG_T != 0 {
            self.r[15] = v & !1;
        } else {
            self.r[15] = v & !3;
        }
    }

    /// BL/BLX: link register = address after the branch (given as already computed `lr`).
    #[inline]
    pub fn branch_link_ex(&mut self, lr: u32, target_state: u32) {
        self.r[14] = lr;
        self.set_pc_state(target_state);
    }

    /// Register read with pipeline offset for r15 (`r[15]` + 4 in ARM, + 2 in Thumb).
    #[inline]
    pub fn get_reg(&self, n: usize) -> u32 {
        if n == 15 {
            self.r[15].wrapping_add(if self.cpsr & FLAG_T != 0 { 2 } else { 4 })
        } else {
            self.r[n]
        }
    }

    /// Register write; n==15 is a plain branch to the aligned address (no interworking).
    #[inline]
    pub fn set_reg(&mut self, n: usize, v: u32) {
        if n == 15 {
            self.r[15] = v & if self.cpsr & FLAG_T != 0 { !1 } else { !3 };
        } else {
            self.r[n] = v;
        }
    }

    // ---- flags ----
    #[inline]
    pub fn flag_n(&self) -> bool {
        self.cpsr & FLAG_N != 0
    }
    #[inline]
    pub fn flag_z(&self) -> bool {
        self.cpsr & FLAG_Z != 0
    }
    #[inline]
    pub fn flag_c(&self) -> bool {
        self.cpsr & FLAG_C != 0
    }
    #[inline]
    pub fn flag_v(&self) -> bool {
        self.cpsr & FLAG_V != 0
    }
    #[inline]
    pub fn flag_q(&self) -> bool {
        self.cpsr & FLAG_Q != 0
    }
    #[inline]
    pub fn set_flags_nz(&mut self, res: u32) {
        self.cpsr =
            (self.cpsr & !(FLAG_N | FLAG_Z)) | (res & FLAG_N) | if res == 0 { FLAG_Z } else { 0 };
    }
    #[inline]
    pub fn set_flag_c(&mut self, c: bool) {
        self.cpsr = (self.cpsr & !FLAG_C) | if c { FLAG_C } else { 0 };
    }
    #[inline]
    pub fn set_flag_q(&mut self) {
        self.cpsr |= FLAG_Q;
    }
    #[inline]
    pub fn set_flags_nzcv(&mut self, res: u32, c: bool, v: bool) {
        self.cpsr = (self.cpsr & !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V))
            | (res & FLAG_N)
            | if res == 0 { FLAG_Z } else { 0 }
            | if c { FLAG_C } else { 0 }
            | if v { FLAG_V } else { 0 };
    }
    #[inline]
    pub fn cond_pass(&self, cond: u32) -> bool {
        let f = self.cpsr >> 28;
        let (n, z, c, v) = (f & 8 != 0, f & 4 != 0, f & 2 != 0, f & 1 != 0);
        match cond & 0xF {
            0 => z,
            1 => !z,
            2 => c,
            3 => !c,
            4 => n,
            5 => !n,
            6 => v,
            7 => !v,
            8 => c && !z,
            9 => !c || z,
            10 => n == v,
            11 => n != v,
            12 => !z && n == v,
            13 => z || n != v,
            14 => true,
            _ => false,
        }
    }
    /// a + b + cin -> (result, carry, overflow)
    #[inline]
    pub fn add_with_carry(a: u32, b: u32, cin: bool) -> (u32, bool, bool) {
        let (r1, c1) = a.overflowing_add(b);
        let (r2, c2) = r1.overflowing_add(cin as u32);
        let v = ((a ^ r2) & (b ^ r2)) >> 31 != 0;
        (r2, c1 | c2, v)
    }
    #[inline]
    pub fn adds(&mut self, a: u32, b: u32) -> u32 {
        let (r, c, v) = Self::add_with_carry(a, b, false);
        self.set_flags_nzcv(r, c, v);
        r
    }
    #[inline]
    pub fn adcs(&mut self, a: u32, b: u32) -> u32 {
        let (r, c, v) = Self::add_with_carry(a, b, self.flag_c());
        self.set_flags_nzcv(r, c, v);
        r
    }
    #[inline]
    pub fn subs(&mut self, a: u32, b: u32) -> u32 {
        let (r, c, v) = Self::add_with_carry(a, !b, true);
        self.set_flags_nzcv(r, c, v);
        r
    }
    #[inline]
    pub fn sbcs(&mut self, a: u32, b: u32) -> u32 {
        let (r, c, v) = Self::add_with_carry(a, !b, self.flag_c());
        self.set_flags_nzcv(r, c, v);
        r
    }

    /// Barrel shifter. `ty`: 0 LSL, 1 LSR, 2 ASR, 3 ROR. `amt` is the effective amount: for
    /// immediate encodings the caller maps LSR/ASR #0 -> 32 and handles ROR #0 (RRX) itself; for
    /// register shifts pass the low byte of Rs. amt == 0 leaves value and carry unchanged.
    #[inline]
    pub fn shift(val: u32, ty: u32, amt: u32, cin: bool) -> (u32, bool) {
        if amt == 0 {
            return (val, cin);
        }
        match ty & 3 {
            0 => {
                if amt < 32 {
                    (val << amt, (val >> (32 - amt)) & 1 != 0)
                } else if amt == 32 {
                    (0, val & 1 != 0)
                } else {
                    (0, false)
                }
            }
            1 => {
                if amt < 32 {
                    (val >> amt, (val >> (amt - 1)) & 1 != 0)
                } else if amt == 32 {
                    (0, val >> 31 != 0)
                } else {
                    (0, false)
                }
            }
            2 => {
                if amt < 32 {
                    (((val as i32) >> amt) as u32, (val >> (amt - 1)) & 1 != 0)
                } else {
                    (((val as i32) >> 31) as u32, val >> 31 != 0)
                }
            }
            _ => {
                let r = amt & 31;
                if r == 0 {
                    (val, val >> 31 != 0)
                } else {
                    (val.rotate_right(r), (val >> (r - 1)) & 1 != 0)
                }
            }
        }
    }

    // ---- modes ----
    #[inline]
    pub fn mode(&self) -> u32 {
        self.cpsr & 0x1F
    }

    fn switch_banks(&mut self, old: u32, new: u32) {
        let (oi, ni) = (mode_idx(old), mode_idx(new));
        if oi == ni {
            return;
        }
        self.bank_sp[oi] = self.r[13];
        self.bank_lr[oi] = self.r[14];
        if oi == 1 {
            self.fiq_hi.copy_from_slice(&self.r[8..13]);
            self.r[8..13].copy_from_slice(&self.usr_hi);
        }
        if ni == 1 {
            self.usr_hi.copy_from_slice(&self.r[8..13]);
            self.r[8..13].copy_from_slice(&self.fiq_hi);
        }
        self.r[13] = self.bank_sp[ni];
        self.r[14] = self.bank_lr[ni];
    }

    /// Full CPSR write (switches register banks if the mode changes).
    pub fn set_cpsr(&mut self, v: u32) {
        let old = self.cpsr & 0x1F;
        self.cpsr = v;
        self.switch_banks(old, v & 0x1F);
    }

    /// Change only the mode bits.
    pub fn set_mode(&mut self, mode: u32) {
        let v = (self.cpsr & !0x1F) | (mode & 0x1F);
        self.set_cpsr(v);
    }

    #[inline]
    pub fn has_spsr(&self) -> bool {
        mode_idx(self.cpsr) != 0
    }
    pub fn spsr(&self) -> u32 {
        let i = mode_idx(self.cpsr);
        if i == 0 {
            self.cpsr
        } else {
            self.spsr[i]
        }
    }
    pub fn set_spsr(&mut self, v: u32) {
        let i = mode_idx(self.cpsr);
        if i != 0 {
            self.spsr[i] = v;
        }
    }
    /// cpsr <- spsr (no-op in user/system mode).
    pub fn restore_spsr(&mut self) {
        let i = mode_idx(self.cpsr);
        if i != 0 {
            let s = self.spsr[i];
            self.set_cpsr(s);
        }
    }

    /// MSR: `fields` = bits 3..0 of the field mask (c, x, s, f). Returns nothing.
    pub fn msr(&mut self, fields: u32, val: u32, to_spsr: bool) {
        let mut mask = 0u32;
        if to_spsr {
            if fields & 1 != 0 {
                mask |= 0xFF;
            }
            if fields & 2 != 0 {
                mask |= 0xFF00;
            }
            if fields & 4 != 0 {
                mask |= 0xFF_0000;
            }
            if fields & 8 != 0 {
                mask |= if self.v5 { 0xFF00_0000 } else { 0xF000_0000 };
            }
            if !self.has_spsr() {
                return;
            }
            let o = self.spsr();
            self.set_spsr((o & !mask) | (val & mask));
        } else {
            let priv_mode = self.mode() != MODE_USR;
            if fields & 8 != 0 {
                mask |= if self.v5 { 0xF800_0000 } else { 0xF000_0000 };
            }
            if fields & 1 != 0 && priv_mode {
                mask |= 0xDF;
            }
            let v = (self.cpsr & !mask) | (val & mask);
            self.set_cpsr(v);
        }
    }

    /// Read register `n` of the user/system bank regardless of the current mode.
    pub fn user_reg(&self, n: usize) -> u32 {
        let m = mode_idx(self.cpsr);
        match n {
            8..=12 if m == 1 => self.usr_hi[n - 8],
            13 if m != 0 => self.bank_sp[0],
            14 if m != 0 => self.bank_lr[0],
            _ => self.r[n],
        }
    }
    pub fn set_user_reg(&mut self, n: usize, v: u32) {
        let m = mode_idx(self.cpsr);
        match n {
            8..=12 if m == 1 => self.usr_hi[n - 8] = v,
            13 if m != 0 => self.bank_sp[0] = v,
            14 if m != 0 => self.bank_lr[0] = v,
            _ => self.r[n] = v,
        }
    }

    // ---- timing ----
    /// Charge `n` CPU cycles (ARM7 cycles count double).
    #[inline]
    pub fn tick<M: Mem>(&self, m: &mut M, n: u32) {
        m.add_cycles(if self.id == CpuId::Arm9 { n } else { n * 2 });
    }
    /// Charge a non-sequential fetch of `size` bytes at `addr`, remembering the sequential continuation.
    #[inline]
    pub fn fetch_cost<M: Mem>(&mut self, m: &mut M, addr: u32, size: u32) {
        if addr != self.next_seq {
            let c = m.cost_i(self.id, addr, size == 4);
            m.add_cycles(c);
        } else if addr & 31 == 0 && self.id == CpuId::Arm9 && m.icache_active(addr) {
            // Sequential flow crossing into the next I-cache line.
            let c = m.cost_i(self.id, addr, size == 4);
            m.add_cycles(c);
        }
        self.next_seq = addr.wrapping_add(size);
    }
    #[inline]
    fn data_cost<M: Mem>(&self, m: &mut M, addr: u32, is32: bool) {
        m.load_note(self.id, addr, self.r[15], self.r[14]);
        let c = m.cost(self.id, addr, is32);
        m.add_cycles(c);
    }
    #[inline]
    fn store_cost<M: Mem>(&self, m: &mut M, addr: u32, is32: bool) {
        let c = m.cost_w(self.id, addr, is32);
        m.add_cycles(c);
    }

    // ---- memory helpers (charge cycles) ----
    #[inline]
    pub fn ldr8<M: Mem>(&self, m: &mut M, addr: u32) -> u32 {
        self.data_cost(m, addr, false);
        m.read8(self.id, addr) as u32
    }
    #[inline]
    pub fn ldrsb<M: Mem>(&self, m: &mut M, addr: u32) -> u32 {
        self.ldr8(m, addr) as u8 as i8 as i32 as u32
    }
    /// LDRH: ARM7 rotates an unaligned halfword, ARM9 reads the aligned halfword.
    #[inline]
    pub fn ldrh<M: Mem>(&self, m: &mut M, addr: u32) -> u32 {
        self.data_cost(m, addr, false);
        let v = m.read16(self.id, addr & !1) as u32;
        if !self.v5 && addr & 1 != 0 {
            v.rotate_right(8)
        } else {
            v
        }
    }
    /// LDRSH: ARM7 at an odd address behaves like LDRSB.
    #[inline]
    pub fn ldrsh<M: Mem>(&self, m: &mut M, addr: u32) -> u32 {
        if !self.v5 && addr & 1 != 0 {
            return self.ldrsb(m, addr);
        }
        self.data_cost(m, addr, false);
        m.read16(self.id, addr & !1) as i16 as i32 as u32
    }
    /// LDR with the unaligned rotation.
    #[inline]
    pub fn ldr32_rot<M: Mem>(&self, m: &mut M, addr: u32) -> u32 {
        self.data_cost(m, addr, true);
        m.read32(self.id, addr & !3).rotate_right((addr & 3) * 8)
    }
    #[inline]
    pub fn str8<M: Mem>(&self, m: &mut M, addr: u32, v: u32) {
        self.store_cost(m, addr, false);
        m.store_pc(self.id, self.r[15], self.r[14], self.r[13]);
        m.write8(self.id, addr, v as u8);
    }
    #[inline]
    pub fn str16<M: Mem>(&self, m: &mut M, addr: u32, v: u32) {
        self.store_cost(m, addr, false);
        m.store_pc(self.id, self.r[15], self.r[14], self.r[13]);
        m.write16(self.id, addr & !1, v as u16);
    }
    #[inline]
    pub fn str32<M: Mem>(&self, m: &mut M, addr: u32, v: u32) {
        self.store_cost(m, addr, true);
        m.store_pc(self.id, self.r[15], self.r[14], self.r[13]);
        m.write32(self.id, addr & !3, v);
    }

    // ---- saturating / DSP ----
    /// Signed saturating add; sets Q on saturation.
    pub fn qadd(&mut self, a: u32, b: u32) -> u32 {
        match (a as i32).checked_add(b as i32) {
            Some(v) => v as u32,
            None => {
                self.set_flag_q();
                if (a as i32) < 0 {
                    i32::MIN as u32
                } else {
                    i32::MAX as u32
                }
            }
        }
    }
    pub fn qsub(&mut self, a: u32, b: u32) -> u32 {
        match (a as i32).checked_sub(b as i32) {
            Some(v) => v as u32,
            None => {
                self.set_flag_q();
                if (a as i32) < 0 {
                    i32::MIN as u32
                } else {
                    i32::MAX as u32
                }
            }
        }
    }
    /// Signed 16x16 multiply selecting top/bottom halves.
    #[inline]
    pub fn smul16(a: u32, a_hi: bool, b: u32, b_hi: bool) -> i32 {
        let x = if a_hi { (a >> 16) as i16 } else { a as i16 } as i32;
        let y = if b_hi { (b >> 16) as i16 } else { b as i16 } as i32;
        x * y
    }

    // ---- exceptions / IRQ ----
    /// Vector base for undefined/abort exceptions and whether it points into the (absent) BIOS.
    fn vector_base(&self) -> (u32, bool) {
        if self.id == CpuId::Arm9 {
            if self.cp15.control & (1 << 13) != 0 {
                (0xFFFF_0000, true)
            } else {
                (0, false)
            }
        } else {
            (0, true)
        }
    }

    /// Undefined instruction at `addr` (r15 already advanced past it).
    pub fn undefined<M: Mem>(&mut self, _m: &mut M, addr: u32) {
        let (base, bios) = self.vector_base();
        if bios {
            eprintln!(
                "[{:?}] undefined instruction at {:08X} (cpsr {:08X})",
                self.id, addr, self.cpsr
            );
            self.crashed = true;
            self.fault_pc = addr;
            return;
        }
        let lr = self.r[15];
        let old = self.cpsr;
        self.set_mode(MODE_UND);
        let i = mode_idx(MODE_UND);
        self.spsr[i] = old;
        self.cpsr = (self.cpsr & !FLAG_T) | FLAG_I;
        self.r[14] = lr;
        self.r[15] = base + 4;
    }

    /// HLE BIOS IRQ entry.
    pub fn take_irq<M: Mem>(&mut self, m: &mut M) {
        let ret = self.r[15];
        let old = self.cpsr;
        self.set_mode(MODE_IRQ);
        self.spsr[2] = old;
        self.cpsr = (self.cpsr & !FLAG_T) | FLAG_I;
        self.r[14] = ret.wrapping_add(4);
        let mut sp = self.r[13].wrapping_sub(24);
        self.r[13] = sp;
        for i in [0usize, 1, 2, 3, 12, 14] {
            m.write32(self.id, sp, self.r[i]);
            sp = sp.wrapping_add(4);
        }
        let (ret_addr, handler_addr) = if self.id == CpuId::Arm9 {
            (ARM9_IRQ_RET, self.cp15.dtcm_base.wrapping_add(0x3FFC))
        } else {
            (ARM7_IRQ_RET, 0x0380_FFFC)
        };
        let handler = m.read32(self.id, handler_addr);
        self.tick(m, 6);
        self.r[0] = 0x0400_0000;
        self.r[14] = ret_addr;
        self.next_seq = u32::MAX;
        if handler == 0 {
            self.irq_return(m);
        } else {
            self.cpsr &= !FLAG_T;
            self.write_reg_pc(handler);
        }
    }

    /// HLE BIOS IRQ return path (pc reached the magic return address).
    pub fn irq_return<M: Mem>(&mut self, m: &mut M) {
        let mut sp = self.r[13];
        for i in [0usize, 1, 2, 3, 12, 14] {
            self.r[i] = m.read32(self.id, sp);
            sp = sp.wrapping_add(4);
        }
        self.r[13] = sp;
        let ret = self.r[14].wrapping_sub(4);
        self.restore_spsr();
        self.r[15] = ret & if self.cpsr & FLAG_T != 0 { !1 } else { !3 };
        self.tick(m, 6);
        self.next_seq = u32::MAX;
    }

    #[inline]
    fn irq_ret_addr(&self) -> u32 {
        if self.id == CpuId::Arm9 {
            ARM9_IRQ_RET
        } else {
            ARM7_IRQ_RET
        }
    }

    /// A recompiled block returned `next` (bit0 = Thumb): continue there, sequential fetch state as the interpreter leaves it.
    #[inline]
    pub fn block_done(&mut self, next: u32) {
        self.set_pc_state(next);
        let size = if next & 1 != 0 { 2 } else { 4 };
        // A taken branch charged its target (`branch_fetch`), which leaves `next_seq` one instruction past it.
        if self.next_seq != (next & !1).wrapping_add(size) {
            self.next_seq = next & !1;
        }
    }

    /// Lifted code: charge the fetch of a taken branch's target exactly like the interpreter's branch refill.
    /// `seq_after` is the address following the branch instruction (where the interpreter's fetch stream stood).
    #[inline]
    pub fn branch_fetch<M: Mem>(&mut self, m: &mut M, target: u32, seq_after: u32) {
        self.next_seq = seq_after;
        let size = if target & 1 != 0 { 2 } else { 4 };
        self.fetch_cost(m, target & !1, size);
    }

    /// Execute one instruction (or the HLE IRQ-return stub). Does not check IRQs or halt state.
    pub fn step<M: Mem>(&mut self, m: &mut M) {
        if self.r[15] == self.irq_ret_addr() {
            self.irq_return(m);
            return;
        }
        if self.cpsr & FLAG_T != 0 {
            self.exec_thumb(m);
        } else {
            self.exec_arm(m);
        }
    }

    /// Run until `bus.cycles >= until`, taking IRQs, using recompiled blocks when available.
    pub fn run(&mut self, bus: &mut Bus, until: u64) {
        if !self.tcm_synced {
            self.tcm_synced = true;
            self.cp15_apply(bus);
        }
        while bus.cycles < until {
            if self.halted {
                if bus.irq_wake(self.id) {
                    self.halted = false;
                } else {
                    if bus.cycles < until {
                        bus.cycles = until;
                    }
                    return;
                }
            }
            if self.crashed {
                bus.cycles = bus.cycles.max(until);
                return;
            }
            if self.cpsr & FLAG_I == 0 && bus.irq_line(self.id) {
                self.take_irq(bus);
            }
            let pcs = self.pc_state();
            if let Some(t) = bus.trace.as_mut() {
                t(self.id, pcs, &self.r, self.cpsr);
            }
            if let Some(l) = bus.block_log.as_mut() {
                if self.id == CpuId::Arm9 {
                    *l.entry(pcs).or_insert(0) += 1;
                }
            }
            if !bus.entry_writes.is_empty() {
                bus.run_entry_writes(self.id, pcs, &self.r);
            }
            if !bus.entry_hooks.is_empty() {
                bus.run_entry_hooks(self.id, pcs, &mut self.r);
            }
            if self.r[15] != self.irq_ret_addr() {
                if let Some(f) = bus.provider_find(self.id, pcs) {
                    let next = f(self, bus);
                    self.set_pc_state(next);
                    // The interpreter would leave next_seq at the end of the last instruction: a
                    // fall-through (or not-taken conditional branch) continues sequentially.
                    self.next_seq = next & !1;
                    continue;
                }
            }
            // Interpret one sequential run; re-consult the provider at the next discontinuity.
            loop {
                let a = self.r[15];
                let t = self.cpsr & FLAG_T;
                let sz = if t != 0 { 2 } else { 4 };
                self.step(bus);
                if self.halted
                    || self.crashed
                    || self.r[15] != a.wrapping_add(sz)
                    || self.cpsr & FLAG_T != t
                    || bus.cycles >= until
                {
                    break;
                }
                if self.cpsr & FLAG_I == 0 && bus.irq_line(self.id) {
                    break;
                }
            }
        }
    }
}
