//! Bus + system IO. Owner: SYS. See docs/DESIGN.md.
//! CONTRACT with CPU (fixed signatures; SYS implements bodies, CPU only calls these):
use crate::iface::CpuId;

pub struct Bus {
    /// ARM9-cycle master counter (see Time model). CPUs add to it as they execute; the CPU owner charges cycles by `bus.cycles += n`.
    pub cycles: u64,
    /// Debug hook for the lifter verifier: called at every block boundary when Some.
    pub trace: Option<Box<dyn FnMut(CpuId, u32, &[u32; 16], u32)>>,
    // ... everything else private to SYS
}

impl Bus {
    /// Memory accessors as seen by `cpu`. Unaligned addresses: callers pass the raw address; Bus aligns (addr & !1 / !3) and the CPU does rotation for unaligned LDR itself. Instruction fetches use the same functions. Include ITCM/DTCM routing for ARM9.
    pub fn read8(&mut self, cpu: CpuId, addr: u32) -> u8 { todo!() }
    pub fn read16(&mut self, cpu: CpuId, addr: u32) -> u16 { todo!() }
    pub fn read32(&mut self, cpu: CpuId, addr: u32) -> u32 { todo!() }
    pub fn write8(&mut self, cpu: CpuId, addr: u32, v: u8) { todo!() }
    pub fn write16(&mut self, cpu: CpuId, addr: u32, v: u16) { todo!() }
    pub fn write32(&mut self, cpu: CpuId, addr: u32, v: u32) { todo!() }
    /// Extra cycles (ARM9 units) a non-sequential access to `addr` costs beyond the base; CPU calls it to charge memory timing. May return a flat estimate (e.g. main RAM 18 vs TCM/WRAM 2); never 0 for main RAM.
    pub fn access_cost(&self, cpu: CpuId, addr: u32, is_32: bool) -> u32 { todo!() }
    /// CP15 configures the ARM9 TCMs; CPU calls these on CP15 c9 writes. size in bytes (0 = disabled).
    pub fn set_itcm(&mut self, enabled: bool, size: u32) { todo!() }
    pub fn set_dtcm(&mut self, enabled: bool, base: u32, size: u32) { todo!() }
    /// (IE & IF) != 0 && IME for that CPU. CPU takes the IRQ if this is true and CPSR.I is clear.
    pub fn irq_line(&self, cpu: CpuId) -> bool { todo!() }
    /// Raw (IE & IF) != 0: used to wake a halted CPU.
    pub fn irq_wake(&self, cpu: CpuId) -> bool { todo!() }
    /// Acknowledge / BIOS-HLE helper: the BIOS flag word for IntrWait lives in memory (ARM9: DTCM+0x3FF8, ARM7: 0x0380FFF8); CPU reads it with read32/write32.
    /// Recompiled-code lookup: SYS owns page-hash tracking (see "Code validity"). None = interpret.
    pub fn provider_find(&mut self, cpu: CpuId, pc: u32) -> Option<crate::BlockFn> { todo!() }
}
