//! CPU state + interpreter. Owner: CPU. See docs/DESIGN.md.
//! CONTRACT (fixed signatures; implement the bodies, keep the signatures):
use crate::bus::Bus;
use crate::iface::CpuId;

pub struct Cpu {
    pub id: CpuId,
    /// r0-r15 of the current mode view (banking is internal). r15 = address of the NEXT instruction to fetch + pipeline offset handled internally; `pc()` gives the architectural next-fetch address.
    pub r: [u32; 16],
    pub cpsr: u32,
    /// Waiting for interrupt (halt SWI / CP15 wait-for-interrupt). Bus clears it when an enabled IRQ becomes pending (IE & IF != 0, regardless of IME/CPSR.I).
    pub halted: bool,
    // ... private banked regs, SPSRs, CP15 state, etc.
}

impl Cpu {
    /// Reset to the state BIOS leaves after direct boot: system mode, given entry/stack pointers (the Bus loader calls `set_entry`).
    pub fn new(id: CpuId) -> Self { todo!() }
    /// Set pc (bit0 = Thumb) and SP values for system/irq/svc modes as the BIOS boot code would.
    pub fn set_entry(&mut self, pc: u32, sp_sys: u32, sp_irq: u32, sp_svc: u32) { todo!() }
    pub fn pc(&self) -> u32 { todo!() }
    /// Execute until `bus.cycles >= until` (ARM9) / `bus.cycles >= until` too for ARM7 (the CPU charges ARM7 instructions 2 units per cycle itself) or until halted with nothing pending. Takes IRQs between instructions/blocks when `bus.irq_line(self.id)` && !CPSR.I. If `bus.provider_find(...)` returns a recompiled block use it, else interpret.
    pub fn run(&mut self, bus: &mut Bus, until: u64) { todo!() }
}
