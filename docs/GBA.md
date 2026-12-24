# GBA engine (crates `gba`, `gba-ppu`, `gba-apu`, `nds::hle::gba`)

Goal: a Game Boy Advance machine reusing the DS ARM7 interpreter (`nds::cpu::Cpu`, ARMv4T ARM+Thumb, `Cpu::new_gba()`), later lifted by `nds-lift` like the DS games. Interpreter first, lifter second. First consumer: `top-recomp` (Tales of Phantasia GBA, `AN8P`).

Rules: original hardware knowledge only (GBATEK-style, from memory). Never copy emulator source. No ROM, BIOS or decompiled output in git. No BIOS dump exists: BIOS is HLE. Run cargo with `nice -n 19 ionice -c3 cargo ... -j4 --offline`.

## Timing
CPU 16 777 216 Hz. Line = 1232 cycles (960 visible, 272 HBlank), frame = 228 lines = 280 896 cycles. Audio out 32 768 Hz stereo i16.

## `gba-ppu` (no dependencies)
```rust
pub const W: usize = 240; pub const H: usize = 160;
pub struct Ppu { pub frame: Vec<u32> /* W*H, 0x00RRGGBB, 5->8 bit as (v<<3)|(v>>2) */ }
impl Ppu {
    pub fn new() -> Self;
    /// Absolute IO offsets 0x00..=0x56 (even). Write-only registers read as 0.
    pub fn read_reg(&self, off: u32) -> u16;
    pub fn write_reg(&mut self, off: u32, v: u16);
    /// Called once at the start of every frame (line 0): latch BG2/BG3 affine reference points.
    pub fn start_frame(&mut self);
    /// Render visible line `y` (0..160) into `frame`, then advance the affine reference points by dmx/dmy
    /// (only BG2/BG3 in an affine mode, with mosaic as hardware does). vram = 0x18000 bytes, pal = 0x400, oam = 0x400.
    /// Forced blank (DISPCNT bit 7) renders white.
    pub fn render_line(&mut self, y: usize, vram: &[u8], pal: &[u8], oam: &[u8]);
}
```
Scope: modes 0-5, text and affine BGs (wrap, size), sprites (normal/affine/double size, 1D/2D, 4/8bpp, semi-transparent and OBJ-window sprites, mosaic), windows 0/1/OBJ/outside, BLDCNT alpha/brighten/darken, priorities. Registers: DISPCNT 00, (GREENSWAP 02 ignored), BG0-3CNT 08-0E, BGxHOFS/VOFS 10-1E, BG2/3 PA..PD and X/Y 20-3E, WIN0/1H/V 40-46, WININ 48, WINOUT 4A, MOSAIC 4C, BLDCNT 50, BLDALPHA 52, BLDY 54. DISPSTAT/VCOUNT (04/06) are handled by the machine, not the PPU.

## `gba-apu` (no dependencies)
```rust
pub const SAMPLE_RATE: u32 = 32_768;
pub struct Apu;
impl Apu {
    pub fn new() -> Self;
    /// Absolute IO offsets 0x60..=0x9F: PSG 1-4, SOUNDCNT_L/H/X, SOUNDBIAS (0x88), WAVE_RAM (0x90..0x9F incl. bank select).
    pub fn read_reg8(&self, off: u32) -> u8;
    pub fn write_reg8(&mut self, off: u32, v: u8);
    /// A 32-bit write to FIFO_A (ch 0, 0xA0) or FIFO_B (ch 1, 0xA4): four 8-bit signed samples.
    pub fn fifo_push(&mut self, ch: usize, word: u32);
    /// Timer `timer` (0 or 1) overflowed: if a FIFO is clocked by it, pop one sample into the Direct Sound output.
    /// Returns, per FIFO, true when it now holds <= 16 bytes and the machine must run its sound DMA (DMA1 for A, DMA2 for B).
    pub fn timer_overflow(&mut self, timer: usize) -> [bool; 2];
    /// Advance by `cycles` CPU cycles (frame sequencer, PSG channels, sample generation at 32 768 Hz).
    pub fn tick(&mut self, cycles: u32);
    /// Append interleaved L,R samples produced since the last call.
    pub fn drain(&mut self, out: &mut Vec<i16>);
}
```
Scope: channel 1 (sweep), 2, 3 (wave, 2 banks, 32/64 samples), 4 (noise, 7/15-bit); length counters, envelopes, frame sequencer, panning/master volume, PSG volume ratio, Direct Sound A/B volume/enable L/R/timer select/FIFO reset, SOUNDBIAS (level + clipping at 9-bit), SOUNDCNT_X master enable (all PSG registers cleared and read-only while off; status bits 0-3).

## `nds::hle::gba` (file `crates/nds/src/hle/gba.rs`, `Cpu::swi_gba`)
GBA BIOS SWIs, same contract as `Cpu::swi`. Interrupt flags word at 0x03007FF8 (reached as 0x0380FFF8 through the IWRAM mirror, which `Cpu::bios_irq_flags_addr` returns). IRQ entry/return stays in `Cpu::take_irq`/`irq_return` (already GBA-compatible: handler pointer at 0x03007FFC). The machine mirrors IWRAM so both addresses work.
Table: 00 SoftReset, 01 RegisterRamReset, 02 Halt, 03 Stop, 04 IntrWait, 05 VBlankIntrWait, 06 Div, 07 DivArm, 08 Sqrt, 09 ArcTan, 0A ArcTan2, 0B CpuSet, 0C CpuFastSet, 0D GetBiosChecksum, 0E BgAffineSet, 0F ObjAffineSet, 10 BitUnPack, 11 LZ77UnCompWram, 12 LZ77UnCompVram, 13 HuffUnComp, 14 RLUnCompWram, 15 RLUnCompVram, 16 Diff8bitUnFilterWram, 17 Diff8bitUnFilterVram, 18 Diff16bitUnFilter, 19 SoundBias, 1A..1F sound driver family (SoundDriverInit/Mode/Main/Vsync/..., MidiKey2Freq, MultiBoot: implement what the game needs, log unknowns via `crashed`-free no-op).
Halt (02): `halted = true`. The machine wakes the CPU when `IE & IF != 0` (regardless of IME). The DS `hle/decomp.rs` already has LZ77/Huffman/RLE/Diff for the DS; GBA differs in the VRAM variants (16-bit writes) only.

## `gba` (the machine; owner: lead)
`Gba::new(rom, save) -> Gba`, `run_frame()`, `frame() -> &[u32]` (240x160), `set_keys(mask)` (bit set = pressed, hardware order A,B,Select,Start,Right,Left,Up,Down,R,L), `drain_audio(&mut Vec<i16>)`, `save_data() -> Option<&[u8]>`, `set_code_provider(..)` later.

### Code the game copies into IWRAM

`CodeProvider::ram_windows()` lists routines the game copies from the cartridge into internal work RAM (`RamWindow { start, len, hash }`, `hash` = FNV-1a 64 of the bytes). The machine hashes a window when it is first entered and again after any store into it (`Bus::watch_code`: every IWRAM write compares its address with the watched range and sets a flag; DMA writes go through the same paths), and looks blocks up with the window hash as the `page_hash` while the RAM holds exactly the lifted bytes; any other content runs on the interpreter. `nds-lift` takes the windows from `ram ADDR LEN ROMADDR` lines of the coverage file (`gen::parse_ram_windows`, `Options::ram_windows`), reads the routine from the ROM at `ROMADDR`, lifts it at `ADDR` with the covered instruction addresses as entry points, and keys its blocks by the hash of the whole window. `Gba::coverage_text` records IWRAM execution as well and writes the `ram` lines (a cluster of executed IWRAM instructions, extended over its literal pool, that is found byte for byte in the ROM).

### Sessions

`Gba::snapshot()` / `restore()` keep the whole machine (CPU, bus, devices) in memory. `gba_frontend::run_repl` (`--repl` of `gba-run` and of the game players) reads commands from stdin (`run N [KEYS]`, `shot`, `peek`, `poke`, `watch ADDR [LEN]` / `unwatch` (log the writes into work RAM with the storing instruction: `Gba::watch_ram`, the machine runs on the interpreter meanwhile and its results do not change; `run` then adds `hit` and `writer` lines), `trap PC...` / `untrap` (log the registers each time the instruction at PC is about to execute: `Gba::trap_pc`, interpreter only meanwhile, results unchanged; `run` then adds `trap` lines, the first 64, and one `trapped` count per address; how the game's script variable reads were traced: trap the read routine, the register holding the variable id and the caller's `lr` are in the line), `regs`, `snap`, `restore`, `wav`, `save`, `reset`, `stats`, `quit`; see `crates/gba-frontend/src/repl.rs`) and answers on stdout: a scripted or interactive play session with cheats, pictures, audio and power cycles, driven by the game repositories' `tools/gba_session.py`.
