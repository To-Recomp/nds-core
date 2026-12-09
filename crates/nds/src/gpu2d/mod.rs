//! 2D engines A/B. Owner: GPU2D. See docs/DESIGN.md.
//! CONTRACT with SYS (fixed signatures; GPU2D implements bodies, keep them):
use crate::iface::Vram2d;

/// Per-scanline environment handed in by SYS.
pub struct Env2d<'a> {
    pub vram: &'a mut dyn Vram2d,
    /// This engine's own palette (1KB, BG 0..0x200 + OBJ 0x200..0x400), little endian.
    pub pal: &'a [u8],
    /// This engine's own OAM (1KB), little endian.
    pub oam: &'a [u8],
    /// Engine A only: 3D layer for this line, 256 px, 0xAARRGGBB with 8-bit alpha (0 = transparent). None for engine B / no 3D this frame.
    pub layer3d: Option<&'a [u32; 256]>,
    /// Display mode 3 (main RAM FIFO): returns next 32-bit word (2 pixels BGR555 packed).
    pub main_ram_fifo: &'a mut dyn FnMut() -> u32,
}

pub struct Gpu2d {
    pub is_b: bool,
    // ... private
}

impl Gpu2d {
    pub fn new(is_b: bool) -> Self { todo!() }
    /// `off` = register offset inside this engine's window: 0x000..=0x06F relative to 0x04000000 (A) or 0x04001000 (B). size = 1, 2 or 4 bytes. Includes DISPCNT/BGxCNT/scroll/affine/windows/MOSAIC/BLDCNT/BLDALPHA/BLDY/MASTER_BRIGHT/DISPCAPCNT(A only).
    pub fn read_reg(&self, off: u32, size: u8) -> u32 { todo!() }
    pub fn write_reg(&mut self, off: u32, size: u8, val: u32) { todo!() }
    /// Render scanline `line` (0..191) of this engine's final output (after display mode / master brightness) into `out` as 0x00RRGGBB. Called once per visible line in order (so affine reference-point latching per line is yours to do). Capture (engine A) writes through `env.vram.lcdc_write16`.
    pub fn render_line(&mut self, line: u32, env: &mut Env2d, out: &mut [u32; 256]) { todo!() }
    /// Call at the start of vblank so reference points / internal counters reload.
    pub fn vblank_start(&mut self) { todo!() }
    /// DISPCNT bit 15..? : true when engine A BG0 is in 3D mode (DISPCNT bit 3) so SYS knows to fetch layer3d.
    pub fn bg0_is_3d(&self) -> bool { todo!() }
}
