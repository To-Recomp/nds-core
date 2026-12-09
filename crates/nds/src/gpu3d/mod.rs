//! 3D geometry + rasterizer. Owner: GPU3D. See docs/DESIGN.md.
//! CONTRACT with SYS (fixed signatures; GPU3D implements bodies, keep them):
use crate::iface::TexMem;

#[derive(Clone, Copy, Default, Debug)]
pub struct FifoState {
    /// GXSTAT bit26 (fifo < half full) and bit27 (empty); SYS raises the GXFIFO IRQ per GXSTAT bits 30-31 using these, and triggers DMA mode 7 (GX FIFO) when `dma_request`.
    pub less_than_half: bool,
    pub empty: bool,
    pub dma_request: bool,
}

pub struct Gpu3d {
    // ... private
}

impl Gpu3d {
    pub fn new() -> Self { todo!() }
    /// Registers: absolute addresses 0x04000060 (DISP3DCNT), 0x04000320..=0x040003FF (RDLINES, EDGE_COLOR, ALPHA_TEST_REF, CLEAR_COLOR, CLEAR_DEPTH, CLRIMAGE_OFFSET, FOG_*, TOON_TABLE, ...), 0x04000600 (GXSTAT), 0x04000604.. (POLY/VTX counts), 0x04000620..0x040006A4 (POS_RESULT, VEC_RESULT, CLIPMTX_RESULT, VECMTX_RESULT). `addr` absolute; 1/2/4 bytes.
    pub fn read_reg(&mut self, addr: u32, size: u8) -> u32 { todo!() }
    pub fn write_reg(&mut self, addr: u32, size: u8, val: u32) { todo!() }
    /// Packed command word written to 0x04000400..=0x0400043F.
    pub fn gx_fifo_write(&mut self, word: u32) { todo!() }
    /// Direct command port 0x04000440..=0x040005FF: cmd = ((addr - 0x04000400) >> 2) as the GX command id (e.g. 0x40 BEGIN_VTXS), param = written word.
    pub fn gx_cmd_port(&mut self, cmd: u8, param: u32) { todo!() }
    /// Advance geometry engine by `units` ARM9 cycles (consumes FIFO). Returns true if SYS must re-check `fifo_state`.
    pub fn step(&mut self, units: u64) -> bool { todo!() }
    pub fn fifo_state(&self) -> FifoState { todo!() }
    /// SYS calls this at the first line of vblank (line 192). If SWAP_BUFFERS was executed, the geometry buffer is rasterized now (lazily is fine) into the frame buffer displayed during the next frame.
    pub fn vblank_start(&mut self, tex: &dyn TexMem) { todo!() }
    /// Rendered line of the last swapped frame, 256 px 0xAARRGGBB (8-bit alpha, 0 = transparent / clear plane with alpha 0). `line` 0..191. Honors DISP3DCNT enable.
    pub fn line(&self, line: u32) -> &[u32; 256] { todo!() }
    /// GXSTAT geometry busy / IRQ-needed for swap (GXSTAT bit 27/ "geometry engine busy").
    pub fn busy(&self) -> bool { todo!() }
}
