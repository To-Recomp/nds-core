# nds-core design

Goal: shared engine for two static-recompilation projects (Zelda Phantom Hourglass `AZEE`, Zelda Spirit Tracks `BKIE`).
Result must be PLAYABLE: boots to title, input, 2D + 3D video, audio, saves.

Approach: **interpreter first (ground truth + fallback), static recompiler second**, differentially tested against the interpreter.
Recompiled code and the interpreter share the exact same `Cpu` state and `Bus`.
ROMs are NEVER copied into repos. Find them at:
- PH  USA: `/mnt/library/games/The Legend of Zelda/Phantom Hourglass/DS/USA/The_Legend_of_Zelda_Phantom_Hourglass_USA_NDS-iND.nds` (sha1 4c8f52dd719918bbcd46e73a8bae8628139c1b85, code AZEE)
- ST  USA: `/mnt/library/games/The Legend of Zelda/Spirit Tracks/DS/USA/The_Legend_of_Zelda_Spirit_Tracks_USA_READNFO_NDS-XPA.nds` (sha1 b020c929e76c4dbfee0554fd2003d69815d13abf, code BKIE)
The user's D-Pad patched dumps (`*DPAD-Patch*`, `*D-Pad-Patched*`) are accepted by the game repos as variant `dpad` (Link walks by D-pad keys, see docs/playtest/WALK.md); the pad mapper never walks Link with the pen.
`config/rom.sha1` in the game repos: one line per accepted dump, `<sha1> <code> [original|dpad]`, parsed by `crates/nds-romcfg`.
No BIOS or firmware dumps exist: BIOS is HLE, boot is direct boot, firmware (user settings, touch calibration) is synthesized.

## Crates
- `crates/nds`: hardware, interpreter, HLE BIOS. Public API = `Nds` in `lib.rs` (see there; keep it stable).
- `crates/nds-lift`: ARM/Thumb -> Rust source lifter (lib + `nds-lift` bin). Output is Rust source implementing `nds::CodeProvider`.
- `crates/nds-frontend`: winit+softbuffer window, cpal audio, keyboard/mouse input, headless mode, `nds-run` bin.
- Game repos (`tetra-rapt-recomp`, `choo-choo-recomp`) depend on these by path (`../nds-core/crates/...`), read the ROM path from `config/local.toml`, run the lifter from `build.rs` into `OUT_DIR` (generated code is derived from copyrighted data: NEVER commit it), and provide a `main` that wires `CodeProvider` + frontend.

## Module ownership (files in `crates/nds/src`)
Each owner edits ONLY their files. Cross-module needs go through `iface.rs` (owned by the lead; ask via the final report if you need a change, or add a minimal backwards-compatible method and mention it).

| Owner | Files | Contents |
|---|---|---|
| CPU | `cpu/**`, `hle/**` | `Cpu` state, ARMv5TE (ARM9) and ARMv4T (ARM7) ARM+Thumb interpreter, CP15 (TCM config, control reg; caches no-op), exceptions/IRQ entry, SWI HLE BIOS for both CPUs (halt, IntrWait, VBlankIntrWait, Div, Sqrt, CpuSet/CpuFastSet, LZ77/Huffman/RLE/Diff decompress, GetCRC16, SoundBias, WaitByLoop, etc.), BIOS HLE of IRQ dispatch (jump through the handler pointer at DTCM+0x3FFC for ARM9, 0x0380FFFC for ARM7 incl. BIOS IRQ flags), `Cpu::run`, timing model |
| SYS | `bus/**`, `lib.rs` | memory map + all non-video/audio IO: `Bus`, main RAM, shared/ARM7 WRAM + WRAMCNT, ITCM/DTCM routing, VRAM banks + VRAMCNT mapping (implements `Vram2d`/`TexMem`), palette, OAM, IO dispatch to leaf modules, IRQ controllers (IE/IF/IME both CPUs), timers (4x2), DMA (4x2 incl. special start timings: hblank, vblank, cart, display FIFO, GX FIFO), IPCSYNC/IPCFIFO, cartridge ROM reads (ROMCTRL/command 0xB7 normal mode + DMA/word reads, KEY1 secure-area ignored since direct boot decrypts nothing) and AUXSPI save (EEPROM/FLASH/FRAM auto-detected by size from game code, default 512KB flash), SPI bus (touchscreen ADC, firmware flash w/ synthesized user settings, power management), RTC, hardware divider/sqrt (DIVCNT, SQRTCNT), KEYINPUT/EXTKEYIN/touch, scheduler (video timing: 355x263 dots, VCOUNT, DISPSTAT, vblank/hblank/vcount IRQs), direct-boot loader (copy ARM9/ARM7 binaries, header to 0x027FFE00, firmware settings, set up registers/stack as BIOS would), `Nds::run_frame`, final composition of the two screens into `framebuffer()` honoring POWCNT1 screen swap and DISPCNT display modes, `Nds` public API, `CodeProvider` hookup/page-hash validity tracking |
| GPU2D | `gpu2d/**` | two engines A/B: all BG modes (text 4/8bpp, affine, extended affine/bitmap, large bitmap), BG ext palettes, OBJ (normal/affine/bitmap, 1D/2D mapping, ext palettes, windows obj), windows 0/1/obj, color effects (alpha/brighten/darken), master brightness, mosaic, display modes (off/BG/VRAM/main-RAM FIFO), capture, engine-A BG0 3D layer input |
| GPU3D | `gpu3d/**` | geometry engine: command FIFO/PIPE with GXSTAT, all commands 0x10-0x72 (matrix stack ops, MTX_*, COLOR, NORMAL, TEXCOORD, VTX_*, DIF_AMB, SPE_EMI, LIGHT_VECTOR/COLOR, SHININESS, POLYGON_ATTR, TEXIMAGE_PARAM, PLTT_BASE, BEGIN_VTXS, END_VTXS, SWAP_BUFFERS, VIEWPORT, BOX/POS/VEC_TEST), the DS fixed-point math exactly (4.12, 20.12 matrices, clipping against all 6 planes), lighting, toon/highlight, texture formats (A3I5, 4/16/256 color pal, 4x4 compressed, A5I3, direct), software rasterizer (perspective-correct, W/Z buffer, alpha blending, edge marking, fog, translucent sort), output 256x192 RGBA line buffer consumed by gpu2d engine A BG0 |
| SPU | `spu/**` | 16 channels (PCM8/PCM16/IMA-ADPCM/PSG/noise), loops, volume/pan/shift, SOUNDCNT, 2 capture units, output 32768 Hz stereo ring via `drain` |
| FRONT | `crates/nds-frontend/**`, `crates/nds-romcfg/**` | see "Frontend" |
| LIFT | `crates/nds-lift/**` | see "Lifter" (starts after CPU+SYS are usable) |

## Time model
`Bus.cycles: u64` counts ARM9 cycles at 67.028 MHz (ARM9 clock). The ARM7 and the bus run at 33.514 MHz: 1 ARM7 cycle = 2 units. One scanline = 355 dots * 6 bus cycles = 2130 bus cycles = **4260 units**; 263 lines/frame = 1,120,380 units (~59.8 fps). The interpreter charges roughly 1-3 units per ARM9 instruction (more for memory access to main RAM; approximate is fine, but never charge zero so loops make progress). Run order: ARM9 until `next_event`, then ARM7 until it catches up, then process events. Halted CPUs (halt SWI / CP15 wait-for-interrupt / HALTCNT) fast-forward to the next event. Timers tick at 33.514 MHz.

## Interfaces
`iface.rs`: `CpuId`, `Vram2d`, `TexMem`, `Arm7Read`. Leaf modules never see `Bus`.
Leaf module shape (GPU2D/GPU3D/SPU): own all state for their registers; expose `read_reg(off, size)`/`write_reg(off, size, val)` taking offsets within their IO window, per-line/per-frame render entry points taking the iface traits, and plain `pub` flags/fields for IRQ-ish state the Bus polls. Document the API in a `//!` comment at the top of the module `mod.rs`; SYS wires them.
GPU3D is also written through the GXFIFO ports: write address 0x04000400..0x0400043F = packed command FIFO words; 0x04000440..0x040005FF = direct command ports (cmd = (addr-0x04000400)>>2); `gx_fifo_write(word)` + `gx_cmd_port(cmd, param)`; the FIFO depth/IRQ semantics (GXSTAT bits, <half empty / empty IRQ, DMA request) are GPU3D-owned, with a poll method `Gpu3d::fifo_state()` for SYS.

## Code validity (recompiled blocks vs memory)
Overlays are loaded into the same RAM address ranges at runtime, so addresses alone do not identify code. The core tracks, for main RAM and WRAM, 4KB pages: `page_hash[page]` is computed lazily (FNV-1a 64 of the page bytes) the first time a pc in a dirty page is looked up through `CodeProvider::find`, and invalidated (page marked dirty) by any write to that page by any master (CPU, DMA, cart). `find(cpu, pc, page_hash)` returns a block compiled for exactly that page content or None. Lifter blocks never cross a 4KB page boundary (they end by returning the fall-through pc). The lifter emits a table keyed by `(pc, page_hash)`.
Never trust the provider for ITCM/DTCM/BIOS/VRAM pcs: interpret them.

## Block function ABI (recompiled code)
`fn(&mut Cpu, &mut Bus) -> u32`: executes one basic-block region, mutates `Cpu` registers/flags/mode through the same helpers the interpreter uses, performs memory access through `Bus`, charges cycles to `Bus.cycles`, and returns the next guest pc (bit0 = Thumb). It must check for pending IRQs only at block exits via the dispatcher (the dispatcher, in `Cpu::run`, does it). Indirect control flow (BX/LDR pc/MOV pc/POP pc) simply returns the computed target; the dispatcher does the lookup. No Rust call stack is used for guest calls (BL = set LR, return target) so thread switching / stack switching in game code just works.

## Frontend
`nds-run <rom.nds> [--headless --frames N --dump-frames dir --script keys.txt --dump-every K]`. Windowed: 256x384 scaled integer 2x, keyboard map (arrows, Z=A, X=B, A=Y, S=X, Q=L, W=R, Enter=Start, RShift=Select), left mouse on bottom screen = touch, audio via cpal pulling `drain_audio`, 60 fps pacing, `.sav` next to the ROM. Headless mode runs unthrottled and writes PNG frames (so agents can look at them) and optional per-frame input scripts (`frame_number keys_hex [touch_x touch_y]`). Frontend takes an optional `Box<dyn CodeProvider>`. No panic on missing audio device.

## Lifter
Input: ARM9 binary (BLZ-compressed "footer" format: decompress; the compressed flag is in the module params at the ARM9 footer: nitrocode 0xDEC00621) + overlay table (y9) with per-overlay compression flags + ARM7 binary. Discovers code by recursive descent from entry/vectors/exported pointers, handles: ARM/Thumb interworking, literal pools, jump tables (`ADD pc, pc, rX`, `LDR pc,[pc,rX,LSL #2]`, TBB-style Thumb patterns), conditional execution (per instruction), flag-setting ops, long multiplies, saturating/DSP ops (ARMv5TE: CLZ, QADD, SMLA*, BLX, LDRD/STRD, PLD), CP15 and SWI (call into the core's HLE through `cpu.swi(n)`), data-in-code (never lift literal pool words). Emits Rust: one `fn` per basic block (or per small function with an inner `loop{match pc}` for intra-function jumps) plus a sorted lookup table. Falling back to the interpreter must be always possible, so partial coverage is OK; unknown targets are handled at runtime by the dispatcher. Verification harness (mandatory): run N frames interpreter-only and recompiled with identical input and compare CPU state + a RAM hash at block boundaries (`nds-lift verify`), first divergence reported with the instruction.

## Testing without game logic knowledge
- Unit tests per instruction class vs hand-computed expectations.
- Headless boot of the real ROMs, dump PNGs, read them with an image viewer (the lead looks at them).
- Public homebrew test ROMs are not available offline; only the two Zelda ROMs. Use them.

## Licensing hygiene
No Nintendo code or data in git. No decompiled output committed. Original hardware knowledge only from GBATEK-style public documentation (memory it from your own knowledge). Do not paste emulator source code from other projects.
