//! Bus + system IO. Owner: SYS. See docs/DESIGN.md.
//!
//! Layout: `mod.rs` memory map / CPU-visible accessors / code-page tracking, `io.rs` IO register
//! dispatch + IRQ/timers/DMA/IPC/math, `video.rs` scheduler + per-line rendering + composition,
//! `boot.rs` direct-boot loader, `vram.rs` VRAM bank mapping, `cart.rs` card + save chips,
//! `spi.rs` SPI devices + RTC.
//!
//! Leaf modules (gpu2d x2, gpu3d, spu) are `Option<Box<_>>`: `Bus::new_bare` builds a bus without
//! them (used by unit tests of the bus pieces), `Bus::new` wires them all.

use std::collections::VecDeque;

use crate::gpu2d::Gpu2d;
use crate::gpu3d::Gpu3d;
use crate::iface::{Arm7Read, Arm7Write, CpuId};
use crate::spu::Spu;
use crate::CodeProvider;

pub mod boot;
pub mod cache;
pub mod cart;
mod io;
pub mod spi;
mod video;
pub mod vram;

use cart::{Cart, SaveChip, SaveType};
use spi::{Rtc, Spi};
use vram::Vram;

const PAGE_MAIN: usize = 0;
const PAGE_SWRAM: usize = 1024;
const PAGE_WRAM7: usize = 1032;
const N_PAGES: usize = 1048;

/// FNV-1a 64 over the bytes of one 4KB guest page. Public: the lifter keys its block table with it.
pub fn page_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Timer {
    pub reload: u16,
    pub counter: u16,
    pub ctrl: u16,
    pub t0: u64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Dma {
    pub sad: u32,
    pub dad: u32,
    /// raw 32-bit control word: count in the low bits, control (bit 31 = enable) in the high half.
    pub cnt: u32,
    pub isad: u32,
    pub idad: u32,
    pub icnt: u32,
}

#[derive(Default)]
pub(crate) struct DispFifo {
    pub buf: Vec<u32>,
    pub pos: usize,
}

impl DispFifo {
    pub fn pop(&mut self) -> u32 {
        let v = self.buf.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        v
    }
}

/// A one-shot guest memory write performed when `cpu` enters `pc` (block entry) with `r0 == r0` (any r0 when
/// `None`), used by game
/// runtimes to inject an event (a UI activation) at the exact point of the guest's frame where it is
/// consumed, instead of between frames. Dropped after firing or once `bus.cycles > until`.
#[derive(Clone, Copy, Debug)]
pub struct EntryWrite {
    pub cpu: CpuId,
    pub pc: u32,
    pub r0: Option<u32>,
    /// When `Some(n)`, `addr` is an offset from register `rn` at the moment the entry fires.
    pub addr_reg: Option<usize>,
    pub addr: u32,
    pub value: u32,
    /// Write only the low 16 bits (`write16`), e.g. into a struct that is not word aligned.
    pub half: bool,
    pub until: u64,
}

/// A persistent callback run at every entry of `pc` by `cpu` (checked once per block entry), with the machine's bus and the registers.
/// Unlike [`EntryWrite`] it can compute what it writes from guest state at that exact point of the frame.
pub struct EntryHook {
    pub cpu: CpuId,
    pub pc: u32,
    pub f: Box<dyn FnMut(&mut Bus, &mut [u32; 16])>,
}

/// One logged write of a watched range.
#[derive(Clone, Copy, Debug)]
pub struct WatchHit {
    pub cpu: CpuId,
    /// Interpreter r15 at the store (instruction address + 8/4); 0 for DMA/other writers.
    pub pc: u32,
    /// Link register of the storing CPU (debug call-site hint).
    pub lr: u32,
    pub sp: u32,
    pub addr: u32,
    pub value: u32,
    pub size: u8,
    pub cycles: u64,
}

pub struct Watch {
    pub addr: u32,
    pub len: u32,
    pub pc: [u32; 2],
    pub lr: [u32; 2],
    pub sp: [u32; 2],
    pub log: Vec<WatchHit>,
}

pub struct Bus {
    /// ARM9-cycle master counter (see Time model). CPUs add to it as they execute; the CPU owner charges cycles by `bus.cycles += n`.
    pub cycles: u64,
    /// Debug hook for the lifter verifier: called at every block boundary when Some.
    pub trace: Option<Box<dyn FnMut(CpuId, u32, &[u32; 16], u32)>>,
    /// Debug block-entry histogram (harness `blog`): ARM9 block entry pc -> times entered; None = off (one branch per block).
    pub block_log: Option<std::collections::BTreeMap<u32, u32>>,
    /// Pending one-shot writes at a code entry (empty = one `is_empty` check per block).
    pub entry_writes: Vec<EntryWrite>,
    /// Persistent callbacks at a code entry (empty = one `is_empty` check per block).
    pub entry_hooks: Vec<EntryHook>,
    /// Debug write watchpoint (harness `watch` command); None = off (one branch per write).
    pub watch: Option<Box<Watch>>,
    /// Debug read watchpoint (harness `rwatch`): logs (cpu, pc, lr, addr) of ARM data loads in the range.
    pub rwatch: Option<Box<Watch>>,

    // memories
    main: Vec<u8>,
    swram: Vec<u8>,
    wram7: Vec<u8>,
    itcm: Vec<u8>,
    dtcm: Vec<u8>,
    pal: Vec<u8>,
    oam: Vec<u8>,
    vram: Vram,
    pub(crate) cache: cache::ArmCache,
    itcm_en: bool,
    itcm_size: u32,
    dtcm_en: bool,
    dtcm_base: u32,
    dtcm_size: u32,
    wramcnt: u8,

    // leaf modules
    gpu2d_a: Option<Box<Gpu2d>>,
    gpu2d_b: Option<Box<Gpu2d>>,
    gpu3d: Option<Box<Gpu3d>>,
    spu: Option<Box<Spu>>,
    gx_irq_prev: bool,
    /// Set by GXSTAT / GX FIFO writes: the next time the FIFO condition holds, raise the GX IRQ.
    gx_irq_armed: bool,
    gx_irq_due: Option<u64>,
    last_3d_step: u64,

    // interrupts
    ime: [u32; 2],
    ie: [u32; 2],
    iflag: [u32; 2],

    // peripherals
    timers: [[Timer; 4]; 2],
    dma: [[Dma; 4]; 2],
    dma_fill: [u32; 4],
    ipc_out: [u8; 2],
    ipc_sync_irq: [bool; 2],
    ipc_cnt: [u16; 2],
    ipc_err: [bool; 2],
    ipc_last: [u32; 2],
    fifo: [VecDeque<u32>; 2],
    cart: Cart,
    spi: Spi,
    rtc: Rtc,
    exmem: u16,
    postflg: [u8; 2],
    powcnt1: u16,
    powcnt2: u8,
    /// Touch-screen context sampled at each vblank (see `Bus::touch_screen_is_3d`).
    touch3d_raw: bool,
    touch3d_age: u8,
    biosprot: u32,
    divcnt: u16,
    div_numer: u64,
    div_denom: u64,
    div_result: u64,
    div_rem: u64,
    sqrtcnt: u16,
    sqrt_param: u64,
    sqrt_result: u32,
    keys: u16,
    keycnt: [u16; 2],
    pub(crate) halt_req: [bool; 2],

    // video timing
    vcount: u32,
    line_t: u64,
    hblank_done: bool,
    dispstat_en: [u16; 2],
    vc_cmp: [u16; 2],
    pub(crate) frame_done: bool,
    fb: Vec<u32>,
    disp_fifo: DispFifo,

    // code validity tracking
    provider: Option<Box<dyn CodeProvider>>,
    dirty: Vec<bool>,
    hashes: Vec<u64>,
}

#[inline(always)]
fn ld(buf: &[u8], i: usize, sz: u8) -> u32 {
    match sz {
        1 => buf[i] as u32,
        2 => u16::from_le_bytes([buf[i], buf[i + 1]]) as u32,
        _ => u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]),
    }
}

#[inline(always)]
fn st(buf: &mut [u8], i: usize, v: u32, sz: u8) {
    match sz {
        1 => buf[i] = v as u8,
        2 => buf[i..i + 2].copy_from_slice(&(v as u16).to_le_bytes()),
        _ => buf[i..i + 4].copy_from_slice(&v.to_le_bytes()),
    }
}

#[inline(always)]
fn ones(sz: u8) -> u32 {
    match sz {
        1 => 0xFF,
        2 => 0xFFFF,
        _ => 0xFFFF_FFFF,
    }
}

impl Bus {
    /// Bus with all leaf modules (gpu2d x2, gpu3d, spu) constructed.
    pub fn new(rom: Vec<u8>, save: Option<Vec<u8>>) -> Bus {
        let ty = SaveType::from_len(save.as_ref().map_or(0, |s| s.len()));
        Bus::with_save_type(rom, save, ty)
    }

    pub fn with_save_type(rom: Vec<u8>, save: Option<Vec<u8>>, ty: SaveType) -> Bus {
        let mut b = Bus::new_bare(rom, save, ty);
        b.gpu2d_a = Some(Box::new(Gpu2d::new(false)));
        b.gpu2d_b = Some(Box::new(Gpu2d::new(true)));
        b.gpu3d = Some(Box::new(Gpu3d::new()));
        b.spu = Some(Box::new(Spu::new()));
        b
    }

    /// Bus without leaf modules (video/audio registers read 0 / ignore writes).
    pub fn new_bare(rom: Vec<u8>, save: Option<Vec<u8>>, ty: SaveType) -> Bus {
        let chip = SaveChip::new(ty, save.as_deref());
        Bus {
            cycles: 0,
            trace: None,
            block_log: None,
            entry_writes: Vec::new(),
            entry_hooks: Vec::new(),
            watch: None,
            rwatch: None,
            main: vec![0; 0x40_0000],
            swram: vec![0; 0x8000],
            wram7: vec![0; 0x1_0000],
            itcm: vec![0; 0x8000],
            dtcm: vec![0; 0x4000],
            pal: vec![0; 0x800],
            oam: vec![0; 0x800],
            vram: Vram::new(),
            cache: cache::ArmCache::new(),
            itcm_en: false,
            itcm_size: 0,
            dtcm_en: false,
            dtcm_base: 0,
            dtcm_size: 0,
            wramcnt: 3,
            gpu2d_a: None,
            gpu2d_b: None,
            gpu3d: None,
            spu: None,
            gx_irq_prev: false,
            gx_irq_armed: false,
            gx_irq_due: None,
            last_3d_step: 0,
            ime: [0; 2],
            ie: [0; 2],
            iflag: [0; 2],
            timers: [[Timer::default(); 4]; 2],
            dma: [[Dma::default(); 4]; 2],
            dma_fill: [0; 4],
            ipc_out: [0; 2],
            ipc_sync_irq: [false; 2],
            ipc_cnt: [0; 2],
            ipc_err: [false; 2],
            ipc_last: [0; 2],
            fifo: [VecDeque::new(), VecDeque::new()],
            cart: Cart::new(rom, chip),
            spi: Spi::new(),
            rtc: Rtc::new(),
            exmem: 0x6000,
            postflg: [0; 2],
            powcnt1: 0x820F,
            powcnt2: 0,
            touch3d_raw: false,
            touch3d_age: 0,
            biosprot: 0,
            divcnt: 0,
            div_numer: 0,
            div_denom: 0,
            div_result: 0,
            div_rem: 0,
            sqrtcnt: 0,
            sqrt_param: 0,
            sqrt_result: 0,
            keys: 0,
            keycnt: [0; 2],
            halt_req: [false; 2],
            vcount: 262,
            line_t: 0,
            hblank_done: false,
            dispstat_en: [0; 2],
            vc_cmp: [0; 2],
            frame_done: false,
            fb: vec![0; crate::SCREEN_W * crate::SCREEN_H * 2],
            disp_fifo: DispFifo::default(),
            provider: None,
            dirty: vec![true; N_PAGES],
            hashes: vec![0; N_PAGES],
        }
    }

    pub fn set_provider(&mut self, p: Option<Box<dyn CodeProvider>>) {
        self.provider = p;
        self.dirty.iter_mut().for_each(|d| *d = true);
    }

    pub fn framebuffer(&self) -> &[u32] {
        &self.fb
    }

    pub fn rom(&self) -> &[u8] {
        &self.cart.rom
    }

    pub fn take_save(&mut self) -> Option<Vec<u8>> {
        self.cart.save.take_dirty()
    }

    pub fn drain_audio(&mut self, out: &mut Vec<i16>) {
        if let Some(s) = self.spu.as_mut() {
            s.drain(out);
        }
    }

    // ---- memory ----------------------------------------------------------------------------

    /// `tcm = false` for DMA (the DMA bus does not see the TCMs).
    #[inline]
    pub(crate) fn read_sz(&mut self, cpu: CpuId, addr: u32, sz: u8, tcm: bool) -> u32 {
        match cpu {
            CpuId::Arm9 => self.read9(addr, sz, tcm),
            CpuId::Arm7 => self.read7(addr, sz),
        }
    }

    #[cold]
    pub(crate) fn rwatch_note(&mut self, cpu: CpuId, addr: u32, pc: u32, lr: u32) {
        let cycles = self.cycles;
        if let Some(w) = self.rwatch.as_mut() {
            if addr < w.addr.wrapping_add(w.len) && addr >= w.addr && w.log.len() < 50000 {
                w.log.push(WatchHit {
                    cpu,
                    pc,
                    lr,
                    sp: 0,
                    addr,
                    value: 0,
                    size: 0,
                    cycles,
                });
            }
        }
    }

    #[cold]
    fn watch_note(&mut self, cpu: CpuId, addr: u32, v: u32, sz: u8) {
        let cycles = self.cycles;
        if let Some(w) = self.watch.as_mut() {
            if addr < w.addr.wrapping_add(w.len)
                && addr.wrapping_add(sz as u32) > w.addr
                && w.log.len() < 20000
            {
                w.log.push(WatchHit {
                    cpu,
                    pc: w.pc[cpu as usize & 1],
                    lr: w.lr[cpu as usize & 1],
                    sp: w.sp[cpu as usize & 1],
                    addr,
                    value: v,
                    size: sz,
                    cycles,
                });
            }
        }
    }

    #[inline]
    pub(crate) fn write_sz(&mut self, cpu: CpuId, addr: u32, v: u32, sz: u8, tcm: bool) {
        if self.watch.is_some() {
            self.watch_note(cpu, addr, v, sz);
        }
        match cpu {
            CpuId::Arm9 => self.write9(addr, v, sz, tcm),
            CpuId::Arm7 => self.write7(addr, v, sz),
        }
    }

    #[inline]
    fn read9(&mut self, addr: u32, sz: u8, tcm: bool) -> u32 {
        if tcm {
            if self.itcm_en && addr < self.itcm_size {
                return ld(&self.itcm, (addr & 0x7FFF) as usize, sz);
            }
            if self.dtcm_en && addr.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                return ld(
                    &self.dtcm,
                    (addr.wrapping_sub(self.dtcm_base) & 0x3FFF) as usize,
                    sz,
                );
            }
        }
        match addr >> 24 {
            2 => ld(&self.main, (addr & 0x3F_FFFF) as usize, sz),
            3 => match self.wramcnt {
                0 => ld(&self.swram, (addr & 0x7FFF) as usize, sz),
                1 => ld(&self.swram, (0x4000 + (addr & 0x3FFF)) as usize, sz),
                2 => ld(&self.swram, (addr & 0x3FFF) as usize, sz),
                _ => 0,
            },
            4 => self.io_read(0, addr, sz),
            5 => ld(&self.pal, (addr & 0x7FF) as usize, sz),
            6 => self.vram.cpu9_read(addr, sz),
            7 => ld(&self.oam, (addr & 0x7FF) as usize, sz),
            8 | 9 => ones(sz),
            0xA => 0xFF,
            _ => 0,
        }
    }

    #[inline]
    fn write9(&mut self, addr: u32, v: u32, sz: u8, tcm: bool) {
        if tcm {
            if self.itcm_en && addr < self.itcm_size {
                st(&mut self.itcm, (addr & 0x7FFF) as usize, v, sz);
                return;
            }
            if self.dtcm_en && addr.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                st(
                    &mut self.dtcm,
                    (addr.wrapping_sub(self.dtcm_base) & 0x3FFF) as usize,
                    v,
                    sz,
                );
                return;
            }
        }
        match addr >> 24 {
            2 => {
                let a = (addr & 0x3F_FFFF) as usize;
                self.dirty[PAGE_MAIN + (a >> 12)] = true;
                st(&mut self.main, a, v, sz);
            }
            3 => {
                let a = match self.wramcnt {
                    0 => (addr & 0x7FFF) as usize,
                    1 => (0x4000 + (addr & 0x3FFF)) as usize,
                    2 => (addr & 0x3FFF) as usize,
                    _ => return,
                };
                self.dirty[PAGE_SWRAM + (a >> 12)] = true;
                st(&mut self.swram, a, v, sz);
            }
            4 => self.io_write(0, addr, sz, v),
            5 => {
                if sz != 1 {
                    st(&mut self.pal, (addr & 0x7FF) as usize, v, sz);
                }
            }
            6 => self.vram.cpu9_write(addr, v, sz),
            7 => {
                if sz != 1 {
                    st(&mut self.oam, (addr & 0x7FF) as usize, v, sz);
                }
            }
            _ => {}
        }
    }

    #[inline]
    fn read7(&mut self, addr: u32, sz: u8) -> u32 {
        match addr >> 24 {
            2 => ld(&self.main, (addr & 0x3F_FFFF) as usize, sz),
            3 => {
                if addr < 0x0380_0000 {
                    match self.wramcnt {
                        0 => ld(&self.wram7, (addr & 0xFFFF) as usize, sz),
                        1 => ld(&self.swram, (addr & 0x3FFF) as usize, sz),
                        2 => ld(&self.swram, (0x4000 + (addr & 0x3FFF)) as usize, sz),
                        _ => ld(&self.swram, (addr & 0x7FFF) as usize, sz),
                    }
                } else {
                    ld(&self.wram7, (addr & 0xFFFF) as usize, sz)
                }
            }
            4 => self.io_read(1, addr, sz),
            6 => self.vram.cpu7_read(addr, sz),
            8 | 9 => ones(sz),
            0xA => 0xFF,
            _ => 0,
        }
    }

    #[inline]
    fn write7(&mut self, addr: u32, v: u32, sz: u8) {
        match addr >> 24 {
            2 => {
                let a = (addr & 0x3F_FFFF) as usize;
                self.dirty[PAGE_MAIN + (a >> 12)] = true;
                st(&mut self.main, a, v, sz);
            }
            3 => {
                if addr < 0x0380_0000 && self.wramcnt != 0 {
                    let a = match self.wramcnt {
                        1 => (addr & 0x3FFF) as usize,
                        2 => (0x4000 + (addr & 0x3FFF)) as usize,
                        _ => (addr & 0x7FFF) as usize,
                    };
                    self.dirty[PAGE_SWRAM + (a >> 12)] = true;
                    st(&mut self.swram, a, v, sz);
                } else {
                    let a = (addr & 0xFFFF) as usize;
                    self.dirty[PAGE_WRAM7 + (a >> 12)] = true;
                    st(&mut self.wram7, a, v, sz);
                }
            }
            4 => self.io_write(1, addr, sz, v),
            6 => self.vram.cpu7_write(addr, v, sz),
            _ => {}
        }
    }

    /// Memory accessors as seen by `cpu`. Unaligned addresses: callers pass the raw address; Bus aligns (addr & !1 / !3) and the CPU does rotation for unaligned LDR itself. Instruction fetches use the same functions. Include ITCM/DTCM routing for ARM9.
    #[inline]
    pub fn read8(&mut self, cpu: CpuId, addr: u32) -> u8 {
        self.read_sz(cpu, addr, 1, true) as u8
    }
    #[inline]
    pub fn read16(&mut self, cpu: CpuId, addr: u32) -> u16 {
        self.read_sz(cpu, addr & !1, 2, true) as u16
    }
    #[inline]
    pub fn read32(&mut self, cpu: CpuId, addr: u32) -> u32 {
        self.read_sz(cpu, addr & !3, 4, true)
    }
    #[inline]
    pub fn write8(&mut self, cpu: CpuId, addr: u32, v: u8) {
        self.write_sz(cpu, addr, v as u32, 1, true)
    }
    #[inline]
    pub fn write16(&mut self, cpu: CpuId, addr: u32, v: u16) {
        self.write_sz(cpu, addr & !1, v as u32, 2, true)
    }
    /// Runs the [`EntryHook`]s registered for `pc` (hooks added by a hook take effect from the next entry).
    pub fn run_entry_hooks(&mut self, cpu: CpuId, pc: u32, r: &mut [u32; 16]) {
        let mut hooks = std::mem::take(&mut self.entry_hooks);
        for h in hooks.iter_mut() {
            if h.cpu as u8 == cpu as u8 && h.pc == pc {
                (h.f)(self, r);
            }
        }
        hooks.append(&mut self.entry_hooks);
        self.entry_hooks = hooks;
    }

    #[inline]
    /// Fires the pending [`EntryWrite`]s matching `pc` / `r0` and drops the expired ones. The queue keeps its order, so writes to one
    /// address fire oldest first and the newest value wins.
    pub fn run_entry_writes(&mut self, cpu: CpuId, pc: u32, r: &[u32; 16]) {
        let r0 = r[0];
        let now = self.cycles;
        let mut i = 0;
        while i < self.entry_writes.len() {
            let e = self.entry_writes[i];
            if now > e.until {
                self.entry_writes.remove(i);
            } else if e.cpu as u8 == cpu as u8 && e.pc == pc && e.r0.map_or(true, |x| x == r0) {
                self.entry_writes.remove(i);
                let addr = e.addr.wrapping_add(e.addr_reg.map_or(0, |n| r[n & 15]));
                if e.half {
                    self.write16(cpu, addr, e.value as u16);
                } else {
                    self.write32(cpu, addr, e.value);
                }
            } else {
                i += 1;
            }
        }
    }

    pub fn write32(&mut self, cpu: CpuId, addr: u32, v: u32) {
        self.write_sz(cpu, addr & !3, v, 4, true)
    }

    /// Extra cycles (ARM9 units) a non-sequential access to `addr` costs beyond the base; CPU calls it to charge memory timing. May return a flat estimate (e.g. main RAM 18 vs TCM/WRAM 2); never 0 for main RAM.
    pub fn access_cost(&self, cpu: CpuId, addr: u32, is_32: bool) -> u32 {
        if cpu == CpuId::Arm9 {
            if self.itcm_en && addr < self.itcm_size {
                return 1;
            }
            if self.dtcm_en && addr.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                return 1;
            }
            if let Some(c) = self.cache.load(addr) {
                return c;
            }
            self.flat_cost9(addr, is_32)
        } else {
            match addr >> 24 {
                2 => {
                    if is_32 {
                        12
                    } else {
                        10
                    }
                }
                8..=0xA => 20,
                _ => 2,
            }
        }
    }

    #[inline]
    fn flat_cost9(&self, addr: u32, is_32: bool) -> u32 {
        match addr >> 24 {
            2 => {
                if is_32 {
                    20
                } else {
                    18
                }
            }
            8..=0xA => 20,
            _ => 2,
        }
    }

    /// Instruction-fetch cost (ARM9: I-cache aware; ARM7 and uncached ARM9 use the flat costs).
    pub fn fetch_cost(&self, cpu: CpuId, addr: u32, is_32: bool) -> u32 {
        if cpu == CpuId::Arm9 {
            if self.itcm_en && addr < self.itcm_size {
                return 1;
            }
            if let Some(c) = self.cache.fetch(addr) {
                return c;
            }
        }
        self.access_cost_flat(cpu, addr, is_32)
    }

    /// Store cost (ARM9: write buffer aware).
    pub fn store_cost(&self, cpu: CpuId, addr: u32, is_32: bool) -> u32 {
        if cpu == CpuId::Arm9 {
            if self.dtcm_en && addr.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                return 1;
            }
            if let Some(c) = self.cache.store(addr) {
                return c;
            }
        }
        self.access_cost_flat(cpu, addr, is_32)
    }

    /// `access_cost` without the cache model.
    fn access_cost_flat(&self, cpu: CpuId, addr: u32, is_32: bool) -> u32 {
        if cpu == CpuId::Arm9 {
            if self.itcm_en && addr < self.itcm_size {
                return 1;
            }
            if self.dtcm_en && addr.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                return 1;
            }
            self.flat_cost9(addr, is_32)
        } else {
            self.access_cost(cpu, addr, is_32)
        }
    }

    /// CP15 configures the ARM9 TCMs; CPU calls these on CP15 c9 writes. size in bytes (0 = disabled).
    pub fn set_itcm(&mut self, enabled: bool, size: u32) {
        self.itcm_en = enabled && size != 0;
        self.itcm_size = size;
    }
    pub fn set_dtcm(&mut self, enabled: bool, base: u32, size: u32) {
        self.dtcm_en = enabled && size != 0;
        self.dtcm_base = base;
        self.dtcm_size = size;
    }

    /// (IE & IF) != 0 && IME for that CPU. CPU takes the IRQ if this is true and CPSR.I is clear.
    #[inline]
    pub fn irq_line(&self, cpu: CpuId) -> bool {
        let c = cpu as usize;
        self.ime[c] & 1 != 0 && self.ie[c] & self.iflag[c] != 0
    }
    /// Raw (IE & IF) != 0: used to wake a halted CPU.
    #[inline]
    pub fn irq_wake(&self, cpu: CpuId) -> bool {
        let c = cpu as usize;
        self.ie[c] & self.iflag[c] != 0
    }

    #[inline]
    pub(crate) fn raise_irq(&mut self, cpu: usize, bit: u32) {
        self.iflag[cpu] |= 1 << bit;
    }

    // ---- code validity -----------------------------------------------------------------------

    /// Physical page index (see `PAGE_*`) holding code at `pc` for `cpu`, if it is RAM we track.
    fn code_page(&self, cpu: CpuId, pc: u32) -> Option<usize> {
        match pc >> 24 {
            2 => Some(PAGE_MAIN + ((pc & 0x3F_FFFF) >> 12) as usize),
            3 => {
                if cpu == CpuId::Arm9 {
                    let a = match self.wramcnt {
                        0 => pc & 0x7FFF,
                        1 => 0x4000 + (pc & 0x3FFF),
                        2 => pc & 0x3FFF,
                        _ => return None,
                    };
                    Some(PAGE_SWRAM + (a >> 12) as usize)
                } else if pc < 0x0380_0000 && self.wramcnt != 0 {
                    let a = match self.wramcnt {
                        1 => pc & 0x3FFF,
                        2 => 0x4000 + (pc & 0x3FFF),
                        _ => pc & 0x7FFF,
                    };
                    Some(PAGE_SWRAM + (a >> 12) as usize)
                } else {
                    Some(PAGE_WRAM7 + ((pc & 0xFFFF) >> 12) as usize)
                }
            }
            _ => None,
        }
    }

    fn page_bytes(&self, idx: usize) -> &[u8] {
        if idx < PAGE_SWRAM {
            &self.main[idx << 12..(idx + 1) << 12]
        } else if idx < PAGE_WRAM7 {
            let i = idx - PAGE_SWRAM;
            &self.swram[i << 12..(i + 1) << 12]
        } else {
            let i = idx - PAGE_WRAM7;
            &self.wram7[i << 12..(i + 1) << 12]
        }
    }

    /// Recompiled-code lookup: SYS owns page-hash tracking (see "Code validity"). None = interpret.
    pub fn provider_find(&mut self, cpu: CpuId, pc: u32) -> Option<crate::BlockFn> {
        self.provider.as_ref()?;
        let a = pc & !1;
        if cpu == CpuId::Arm9 {
            if self.itcm_en && a < self.itcm_size {
                return None;
            }
            if self.dtcm_en && a.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                return None;
            }
        }
        let idx = self.code_page(cpu, a)?;
        if self.dirty[idx] {
            self.hashes[idx] = page_hash(self.page_bytes(idx));
            self.dirty[idx] = false;
        }
        let h = self.hashes[idx];
        self.provider.as_ref()?.find(cpu, pc, h)
    }

    // ---- debug helpers -------------------------------------------------------------------------

    /// Side-effect free byte read of RAM/VRAM/palette/OAM as `cpu` sees it (IO reads give 0).
    pub fn debug_peek8(&self, cpu: CpuId, addr: u32) -> u8 {
        if cpu == CpuId::Arm9 {
            if self.itcm_en && addr < self.itcm_size {
                return self.itcm[(addr & 0x7FFF) as usize];
            }
            if self.dtcm_en && addr.wrapping_sub(self.dtcm_base) < self.dtcm_size {
                return self.dtcm[(addr.wrapping_sub(self.dtcm_base) & 0x3FFF) as usize];
            }
        }
        match (cpu, addr >> 24) {
            (_, 2) => self.main[(addr & 0x3F_FFFF) as usize],
            (CpuId::Arm9, 3) => match self.wramcnt {
                0 => self.swram[(addr & 0x7FFF) as usize],
                1 => self.swram[(0x4000 + (addr & 0x3FFF)) as usize],
                2 => self.swram[(addr & 0x3FFF) as usize],
                _ => 0,
            },
            (CpuId::Arm7, 3) => {
                if addr < 0x0380_0000 && self.wramcnt != 0 {
                    match self.wramcnt {
                        1 => self.swram[(addr & 0x3FFF) as usize],
                        2 => self.swram[(0x4000 + (addr & 0x3FFF)) as usize],
                        _ => self.swram[(addr & 0x7FFF) as usize],
                    }
                } else {
                    self.wram7[(addr & 0xFFFF) as usize]
                }
            }
            (CpuId::Arm9, 5) => self.pal[(addr & 0x7FF) as usize],
            (CpuId::Arm9, 7) => self.oam[(addr & 0x7FF) as usize],
            (CpuId::Arm9, 6) => self.vram.cpu9_read(addr, 1) as u8,
            (CpuId::Arm7, 6) => self.vram.cpu7_read(addr, 1) as u8,
            _ => 0,
        }
    }

    pub fn debug_peek32(&self, cpu: CpuId, addr: u32) -> u32 {
        let a = addr & !3;
        u32::from_le_bytes([
            self.debug_peek8(cpu, a),
            self.debug_peek8(cpu, a + 1),
            self.debug_peek8(cpu, a + 2),
            self.debug_peek8(cpu, a + 3),
        ])
    }

    pub fn debug_peek_bytes(&self, cpu: CpuId, addr: u32, len: usize) -> Vec<u8> {
        (0..len as u32)
            .map(|i| self.debug_peek8(cpu, addr.wrapping_add(i)))
            .collect()
    }

    pub fn debug_irq_state(&self, cpu: CpuId) -> (u32, u32, u32) {
        let c = cpu as usize;
        (self.ime[c], self.ie[c], self.iflag[c])
    }

    /// Debug: log cartridge ROM commands to stderr.
    pub fn debug_cart_trace(&mut self, on: bool) {
        self.cart.trace = on;
    }

    /// Debug: enable/disable keeping the last swapped 3D frame for `debug_dump`.
    pub fn debug_keep_3d(&mut self, on: bool) {
        if let Some(g) = self.gpu3d.as_mut() {
            g.keep_last = on;
        }
    }

    /// Debug: active SPU channels.
    pub fn debug_spu(&self) -> String {
        self.spu
            .as_ref()
            .map(|s| s.debug_dump())
            .unwrap_or_default()
    }

    /// Debug: decoded texture of polygon `idx` of the last kept 3D frame.
    pub fn debug_poly_texture(&self, idx: usize) -> Option<(u32, u32, Vec<u32>)> {
        self.gpu3d.as_ref()?.debug_poly_texture(idx)
    }

    /// Debug: text dump of both engines' registers and OAM plus the last swapped 3D frame's polygon list.
    pub fn debug_dump(&self) -> String {
        let mut o = String::new();
        for (name, g, oam) in [
            ("A", &self.gpu2d_a, &self.oam[..0x400]),
            ("B", &self.gpu2d_b, &self.oam[0x400..]),
        ] {
            let Some(g) = g.as_ref() else { continue };
            let r = g.debug_regs();
            let r16 = |i: usize| r[i] as u32 | (r[i + 1] as u32) << 8;
            let dc = g.read_reg(0, 4);
            o += &format!(
                "ENGINE {name}: dispcnt={dc:08x} (bgmode={} 3d={} objen={} obj1d={} bgen={:05b} win={:03b}) bldcnt={:04x} bldalpha={:04x} bldy={:02x} bright={:04x}\n",
                dc & 7, dc >> 3 & 1, dc >> 12 & 1, dc >> 4 & 1, dc >> 8 & 31, dc >> 13 & 7, r16(0x50), r16(0x52), r[0x54], r16(0x6C)
            );
            for b in 0..4 {
                o += &format!(
                    "  BG{b}: cnt={:04x} hofs={} vofs={}\n",
                    r16(8 + b * 2),
                    r16(0x10 + b * 4) & 0x1FF,
                    r16(0x12 + b * 4) & 0x1FF
                );
            }
            for i in 0..128 {
                let a = &oam[i * 8..i * 8 + 6];
                let (a0, a1, a2) = (
                    a[0] as u32 | (a[1] as u32) << 8,
                    a[2] as u32 | (a[3] as u32) << 8,
                    a[4] as u32 | (a[5] as u32) << 8,
                );
                let affine = a0 & 0x100 != 0;
                if affine == false && a0 & 0x200 != 0 {
                    continue;
                }
                let mut y = (a0 & 0xFF) as i32;
                let mut x = (a1 & 0x1FF) as i32;
                if x >= 256 {
                    x -= 512;
                }
                if y >= 192 {
                    y -= 256;
                }
                o += &format!(
                    "  obj{i}: ({x},{y}) a0={a0:04x} a1={a1:04x} a2={a2:04x} shape={} size={} mode={} {}{}pal={} tile={} prio={}\n",
                    a0 >> 14, a1 >> 14, a0 >> 10 & 3, if affine { "affine " } else { "" }, if a0 & 0x2000 != 0 { "8bpp " } else { "" }, a2 >> 12, a2 & 0x3FF, a2 >> 10 & 3
                );
            }
        }
        if let Some(g) = self.gpu3d.as_ref() {
            o += &g.debug_dump();
        }
        o
    }

    /// One-line summary of the video state (DISPCNT/BRIGHT of both engines, POWCNT1, VRAMCNT-independent).
    pub fn debug_video(&self) -> String {
        let r = |g: &Option<Box<Gpu2d>>, o: u32, s: u8| g.as_ref().map_or(0, |g| g.read_reg(o, s));
        format!(
            "ts={} touch={:?} powcnt1={:04x} A: dispcnt={:08x} bright={:04x} bldcnt={:04x} | B: dispcnt={:08x} bright={:04x} touch3d={} objpx={}",
            self.spi.touch_samples,
            self.spi.touch,
            self.powcnt1,
            r(&self.gpu2d_a, 0, 4),
            r(&self.gpu2d_a, 0x6C, 2),
            r(&self.gpu2d_a, 0x50, 2),
            r(&self.gpu2d_b, 0, 4),
            r(&self.gpu2d_b, 0x6C, 2),
            self.touch_screen_is_3d(),
            self.touch_obj_cover_px(),
        )
    }

    /// Hex dump of the 2D register files (A, B).
    pub fn debug_2d_regs(&self) -> String {
        let h = |g: &Option<Box<Gpu2d>>| {
            g.as_ref().map_or(String::new(), |g| {
                g.debug_regs()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .chunks(16)
                    .map(|c| c.concat())
                    .collect::<Vec<_>>()
                    .join("\n  ")
            })
        };
        format!("A:\n  {}\nB:\n  {}", h(&self.gpu2d_a), h(&self.gpu2d_b))
    }

    /// Flat LCDC-layout VRAM (banks A..I back to back) and the nine VRAMCNT values.
    pub fn debug_vram(&self) -> (&[u8], [u8; 9]) {
        (&self.vram.mem, self.vram.cnt)
    }

    pub fn debug_vcount(&self) -> u32 {
        self.vcount
    }

    /// Backup chip type in use.
    pub fn debug_save_type(&self) -> SaveType {
        self.cart.save.ty
    }
}

/// ARM7-side memory seen by the sound unit.
pub(crate) struct Arm7Mem<'a>(pub &'a mut Bus);

impl Arm7Read for Arm7Mem<'_> {
    fn read8(&mut self, addr: u32) -> u8 {
        self.0.read8(CpuId::Arm7, addr)
    }
    fn read16(&mut self, addr: u32) -> u16 {
        self.0.read16(CpuId::Arm7, addr)
    }
    fn read32(&mut self, addr: u32) -> u32 {
        self.0.read32(CpuId::Arm7, addr)
    }
}

impl Arm7Write for Arm7Mem<'_> {
    fn write16(&mut self, addr: u32, val: u16) {
        self.0.write16(CpuId::Arm7, addr, val)
    }
    fn write32(&mut self, addr: u32, val: u32) {
        self.0.write32(CpuId::Arm7, addr, val)
    }
}

#[cfg(test)]
mod tests;
