//! Cross-module contracts. Leaf modules (gpu2d, gpu3d, spu) depend ONLY on these traits,
//! never on `bus`. The bus implements them and hands them to the leaf modules.

/// Which CPU is performing an access.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CpuId {
    Arm9 = 0,
    Arm7 = 1,
}

/// VRAM as seen by one 2D engine, already resolved through VRAMCNT mapping.
/// All offsets are relative to the engine's own address space; unmapped reads return 0.
/// Offsets are byte offsets, must be even for `*16` reads.
pub trait Vram2d {
    /// BG VRAM: engine A base 0x06000000 (512KB window), engine B base 0x06200000 (128KB window).
    fn bg16(&self, off: u32) -> u16;
    /// OBJ VRAM: engine A base 0x06400000 (256KB window), engine B base 0x06600000 (128KB window).
    fn obj16(&self, off: u32) -> u16;
    /// BG extended palette: 32KB (4 slots x 8KB).
    fn bg_ext_pal16(&self, off: u32) -> u16;
    /// OBJ extended palette: 8KB.
    fn obj_ext_pal16(&self, off: u32) -> u16;
    /// LCDC view of banks A..I (0x06800000 + off, up to 0xA4000 bytes). Used by display mode 2 and capture.
    fn lcdc16(&self, off: u32) -> u16;
    /// Capture writes into LCDC space.
    fn lcdc_write16(&mut self, off: u32, val: u16);
}

/// Texture memory for the 3D engine (VRAM banks mapped as texture/texture-palette).
pub trait TexMem {
    /// 512KB texture image space (slots 0..3 x 128KB). Unmapped slots read 0.
    fn tex8(&self, off: u32) -> u8;
    /// 96KB texture palette space (slots 0..5 x 16KB). Offsets even.
    fn tex_pal16(&self, off: u32) -> u16;
}

/// ARM7-side memory access for the sound unit (sample fetch).
pub trait Arm7Read {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;
}

/// ARM7-side memory write access for sound capture.
pub trait Arm7Write {
    fn write16(&mut self, addr: u32, val: u16);
    fn write32(&mut self, addr: u32, val: u32);
}

pub const SCREEN_W: usize = 256;
pub const SCREEN_H: usize = 192;
/// ARM9 clock in Hz. Scheduler counts ARM9 cycles; ARM7 and the bus run at half rate.
pub const ARM9_HZ: u64 = 67_027_964;
/// Scanline length in ARM9 cycles (355 dots * 6 bus cycles * 2).
pub const CYCLES_PER_LINE: u64 = 4260;
pub const LINES_PER_FRAME: u32 = 263;
