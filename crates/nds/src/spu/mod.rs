//! Sound unit. Owner: SPU. See docs/DESIGN.md.
//! CONTRACT with SYS (fixed signatures; SPU implements bodies, keep them):
use crate::iface::{Arm7Read, Arm7Write};

/// Combined read+write view of ARM7 memory.
pub trait ArmMem: Arm7Read + Arm7Write {}
impl<T: Arm7Read + Arm7Write> ArmMem for T {}

pub struct Spu {
    // ... private
}

impl Spu {
    pub fn new() -> Self { todo!() }
    /// `off` relative to 0x04000400 on the ARM7 bus: 0x000..=0x0FF channel regs (16 x 0x10), 0x100 SOUNDCNT, 0x104 SOUNDBIAS, 0x108 SNDCAP0CNT, 0x109 SNDCAP1CNT, 0x110 SNDCAP0DAD, 0x114 SNDCAP0LEN, 0x118 SNDCAP1DAD, 0x11C SNDCAP1LEN. size = 1/2/4.
    pub fn read_reg(&self, off: u32, size: u8) -> u32 { todo!() }
    pub fn write_reg(&mut self, off: u32, size: u8, val: u32) { todo!() }
    /// Advance to ARM9-cycle time `now` (units; one output sample every 1024 units = 32768 Hz), fetching sample data through `mem`, writing capture data through `mem` too. Produced stereo samples are queued internally.
    pub fn run_to(&mut self, now: u64, mem: &mut dyn ArmMem) { todo!() }
    /// Append interleaved L,R i16 samples produced since last call.
    pub fn drain(&mut self, out: &mut Vec<i16>) { todo!() }
}
