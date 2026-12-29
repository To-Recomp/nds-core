//! GBA memory map, IO registers, interrupts, timers, DMA and video timing. Implements `nds::cpu::Mem`.
//!
//! `cycles` counts DS-style units, 2 per GBA CPU cycle (`Cpu::tick` charges ARM7 cycles double), so the
//! interpreter and lifted blocks written for the DS core run unchanged. Hardware advances in whole GBA cycles.

use crate::save::{self, Eeprom, SaveType};
use gba_apu::Apu;
use gba_ppu::Ppu;
use nds::cpu::Mem;
use nds::CpuId;

pub const CYCLES_PER_LINE: u32 = 1232;
pub const HBLANK_START: u32 = 960;
pub const LINES: u32 = 228;

pub const IRQ_VBLANK: u16 = 1 << 0;
pub const IRQ_HBLANK: u16 = 1 << 1;
pub const IRQ_VCOUNT: u16 = 1 << 2;
pub const IRQ_TIMER0: u16 = 1 << 3;
pub const IRQ_DMA0: u16 = 1 << 8;
pub const IRQ_KEYPAD: u16 = 1 << 12;

#[derive(Clone, Copy, Default)]
struct Timer {
    reload: u16,
    counter: u16,
    ctrl: u16,
    /// Sub-tick accumulator for prescaled timers (in CPU cycles).
    acc: u32,
}

#[derive(Clone, Copy, Default)]
struct Dma {
    sad: u32,
    dad: u32,
    count: u16,
    ctrl: u16,
    /// Internal latched registers while enabled.
    isad: u32,
    idad: u32,
    icount: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DmaWhen {
    VBlank,
    HBlank,
    Fifo,
}

/// One write into a watched work-RAM range (`Bus::watch_ram`): address of the first byte, size in bytes (1, 2 or 4 is
/// reported as the bus sees it: a 32-bit store is two halfword writes), value before and after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamWrite {
    pub addr: u32,
    pub n: u8,
    pub old: u16,
    pub new: u16,
}

#[derive(Clone)]
pub struct Bus {
    pub cycles: u64,
    /// End of the current CPU slice (`Gba::run_slice`): lifted blocks return when the clock reaches it, like the interpreter loop.
    pub until: u64,
    hw: u64,
    ewram: Box<[u8; 0x40000]>,
    iwram: Box<[u8; 0x8000]>,
    pal: Box<[u8; 0x400]>,
    vram: Box<[u8; 0x18000]>,
    oam: Box<[u8; 0x400]>,
    rom: std::sync::Arc<Vec<u8>>,
    pub ppu: Ppu,
    pub apu: Apu,
    pub save_type: SaveType,
    sram: Vec<u8>,
    eeprom: Eeprom,
    pub sram_dirty: bool,
    // video timing
    line: u32,
    line_cycle: u32,
    dispstat: u16,
    pub frame_done: bool,
    // interrupts
    ie: u16,
    iflags: u16,
    ime: u16,
    waitcnt: u16,
    pub halt_req: bool,
    /// STOP mode (HALTCNT bit 7 written): the CPU sleeps until the keypad condition of KEYCNT holds (see `irq_wake`).
    pub stopped: bool,
    keys: u16,
    keycnt: u16,
    timers: [Timer; 4],
    dma: [Dma; 4],
    io_misc: [u8; 0x400],
    /// Debug: log of unmapped accesses is not kept; counts only.
    pub unmapped_reads: u64,
    /// Debug: one flag per work-RAM byte read since the log was enabled (EWRAM then IWRAM), see `Gba::enable_ram_read_log`.
    pub ram_reads: Option<Box<[bool]>>,
    /// Work-RAM window that holds recompiled code (`watch_code`): writes into it set `code_dirty`.
    code_lo: u32,
    code_len: u32,
    code_dirty: bool,
    /// Debug: watched work-RAM ranges `lo..hi` and the writes into them since the last `take_ram_writes`.
    watch: Vec<(u32, u32)>,
    ram_writes: Vec<RamWrite>,
}

impl Timer {
    fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Timer {
            reload,
            counter,
            ctrl,
            acc,
        } = self;
        s.u16(reload);
        s.u16(counter);
        s.u16(ctrl);
        s.u32(acc);
    }
}

impl Dma {
    fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Dma {
            sad,
            dad,
            count,
            ctrl,
            isad,
            idad,
            icount,
        } = self;
        s.u32(sad);
        s.u32(dad);
        s.u16(count);
        s.u16(ctrl);
        s.u32(isad);
        s.u32(idad);
        s.u32(icount);
    }
}

impl Bus {
    /// FNV-1a 64 of the whole cartridge image: what a save state is tied to.
    pub fn rom_fingerprint(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in self.rom.iter() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// Every device and memory, in order, for save states (see `nds_state`; not the ROM, which the state is tied to by
    /// [`Bus::rom_fingerprint`]). Backup memory (SRAM, EEPROM) is part of it; the file on disk is not touched. Debug
    /// logs, watches and the code-window flag are not state.
    pub fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Bus {
            cycles,
            until,
            hw,
            ewram,
            iwram,
            pal,
            vram,
            oam,
            rom: _,
            ppu,
            apu,
            save_type: _,
            sram,
            eeprom,
            sram_dirty: _,
            line,
            line_cycle,
            dispstat,
            frame_done,
            ie,
            iflags,
            ime,
            waitcnt,
            halt_req,
            stopped,
            keys,
            keycnt,
            timers,
            dma,
            io_misc,
            unmapped_reads,
            ram_reads: _,
            code_lo: _,
            code_len: _,
            code_dirty,
            watch: _,
            ram_writes: _,
        } = self;
        s.u64(cycles);
        s.u64(until);
        s.u64(hw);
        s.bytes(&mut ewram[..]);
        s.bytes(&mut iwram[..]);
        s.bytes(&mut pal[..]);
        s.bytes(&mut vram[..]);
        s.bytes(&mut oam[..]);
        ppu.state(s);
        apu.state(s);
        s.u8_vec(sram);
        eeprom.state(s);
        s.u32(line);
        s.u32(line_cycle);
        s.u16(dispstat);
        s.bool(frame_done);
        s.u16(ie);
        s.u16(iflags);
        s.u16(ime);
        s.u16(waitcnt);
        s.bool(halt_req);
        s.bool(stopped);
        s.u16(keys);
        s.u16(keycnt);
        timers.iter_mut().for_each(|t| t.state(s));
        dma.iter_mut().for_each(|d| d.state(s));
        s.bytes(io_misc);
        s.u64(unmapped_reads);
        *code_dirty = true; // the lifted-code windows in work RAM are checked again
    }

    pub fn new(rom: Vec<u8>, save: Option<Vec<u8>>) -> Bus {
        let save_type = save::detect(&rom);
        let sram = if save_type == SaveType::Sram {
            let mut s = save.clone().unwrap_or_default();
            s.resize(0x8000, 0xFF);
            s
        } else {
            Vec::new()
        };
        let eeprom = Eeprom::new(if save_type == SaveType::Eeprom {
            save
        } else {
            None
        });
        Bus {
            cycles: 0,
            until: 0,
            hw: 0,
            ewram: Box::new([0; 0x40000]),
            iwram: Box::new([0; 0x8000]),
            pal: Box::new([0; 0x400]),
            vram: Box::new([0; 0x18000]),
            oam: Box::new([0; 0x400]),
            rom: std::sync::Arc::new(rom),
            ppu: Ppu::new(),
            apu: Apu::new(),
            save_type,
            sram,
            eeprom,
            sram_dirty: false,
            line: 0,
            line_cycle: 0,
            dispstat: 0,
            frame_done: false,
            ie: 0,
            iflags: 0,
            ime: 0,
            waitcnt: 0,
            halt_req: false,
            stopped: false,
            keys: 0,
            keycnt: 0,
            timers: [Timer::default(); 4],
            dma: [Dma::default(); 4],
            io_misc: [0; 0x400],
            unmapped_reads: 0,
            ram_reads: None,
            code_lo: 0,
            code_len: 0,
            code_dirty: true,
            watch: Vec::new(),
            ram_writes: Vec::new(),
        }
    }

    /// Debug: log every write into the work-RAM range `lo..hi` (bus addresses, regions 2 and 3); the CPU stores and
    /// DMA both reach it. Ranges add up; `unwatch_ram` clears them all.
    pub fn watch_ram(&mut self, lo: u32, hi: u32) {
        self.watch.push((lo, hi));
    }

    pub fn unwatch_ram(&mut self) {
        self.watch.clear();
        self.ram_writes.clear();
    }

    #[inline]
    pub fn is_watching(&self) -> bool {
        !self.watch.is_empty()
    }

    /// The watched writes since the last call (oldest first), emptying the log. A write that does not change the
    /// byte is logged too.
    pub fn take_ram_writes(&mut self) -> Vec<RamWrite> {
        std::mem::take(&mut self.ram_writes)
    }

    #[cold]
    fn log_watched(&mut self, a: u32, n: u8, new: u16) {
        if !self
            .watch
            .iter()
            .any(|&(lo, hi)| a < hi && a + n as u32 > lo)
        {
            return;
        }
        let o = (a & if a >> 24 == 2 { 0x3FFFF } else { 0x7FFF }) as usize;
        let m: &[u8] = if a >> 24 == 2 {
            &self.ewram[..]
        } else {
            &self.iwram[..]
        };
        let old = if n == 1 {
            m[o] as u16
        } else {
            m[o] as u16 | (m[o + 1] as u16) << 8
        };
        self.ram_writes.push(RamWrite {
            addr: a,
            n,
            old,
            new,
        });
    }

    /// Watch the internal work RAM `lo..hi` (bus addresses) for writes: they set the flag `take_code_dirty` reads.
    pub fn watch_code(&mut self, lo: u32, hi: u32) {
        self.code_lo = lo;
        self.code_len = hi.saturating_sub(lo);
        self.code_dirty = true;
    }

    /// Whether a watched window was written (or the watch was set) since the last call; clears the flag.
    #[inline]
    pub fn take_code_dirty(&mut self) -> bool {
        std::mem::take(&mut self.code_dirty)
    }

    /// FNV-1a 64 of IWRAM bytes `start..start + len` (bus addresses).
    pub fn iwram_hash(&self, start: u32, len: u32) -> u64 {
        let o = (start & 0x7FFF) as usize;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in &self.iwram[o..(o + len as usize).min(0x8000)] {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    #[inline(always)]
    fn note_code_write(&mut self, a: u32) {
        if a.wrapping_sub(self.code_lo) < self.code_len {
            self.code_dirty = true;
        }
    }

    pub fn rom_bytes(&self) -> &[u8] {
        &self.rom
    }

    /// Internal work RAM as it is now.
    pub fn iwram_bytes(&self) -> &[u8] {
        &self.iwram[..]
    }

    pub fn rom_len(&self) -> usize {
        self.rom.len()
    }

    /// FNV-1a 64 of 4 KiB ROM page `page` (zero padded past the end), the key `nds-lift` uses.
    pub fn rom_page_hash(&self, page: usize) -> u64 {
        let mut buf = [0u8; 4096];
        let o = page * 4096;
        if o < self.rom.len() {
            let n = (self.rom.len() - o).min(4096);
            buf[..n].copy_from_slice(&self.rom[o..o + n]);
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in buf {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// Hash of everything a block can change: RAM, video memory, IO-visible device state and the cycle counter.
    pub fn state_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |b: &[u8]| {
            for &x in b {
                h ^= x as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        eat(&self.ewram[..]);
        eat(&self.iwram[..]);
        eat(&self.pal[..]);
        eat(&self.vram[..]);
        eat(&self.oam[..]);
        eat(&self.io_misc);
        eat(&self.cycles.to_le_bytes());
        eat(&self.hw.to_le_bytes());
        eat(&[
            self.ie as u8,
            (self.ie >> 8) as u8,
            self.iflags as u8,
            (self.iflags >> 8) as u8,
            self.ime as u8,
            self.line as u8,
        ]);
        for t in &self.timers {
            eat(&[
                t.counter as u8,
                (t.counter >> 8) as u8,
                t.reload as u8,
                (t.reload >> 8) as u8,
                t.ctrl as u8,
            ]);
        }
        for d in &self.dma {
            eat(&d.isad.to_le_bytes());
            eat(&d.idad.to_le_bytes());
            eat(&[d.ctrl as u8, (d.ctrl >> 8) as u8]);
        }
        h
    }

    pub fn save_data(&self) -> Option<&[u8]> {
        match self.save_type {
            SaveType::None => None,
            SaveType::Sram => Some(&self.sram),
            SaveType::Eeprom => Some(&self.eeprom.data[..self.eeprom.size()]),
        }
    }

    pub fn save_dirty(&mut self) -> bool {
        let d = self.sram_dirty | self.eeprom.dirty;
        self.sram_dirty = false;
        self.eeprom.dirty = false;
        d
    }

    pub fn set_keys(&mut self, pressed: u16) {
        self.keys = pressed & 0x3FF;
        self.check_keypad_irq();
    }

    /// KEYCNT's key selection holds for the keys pressed now (AND: all selected keys; OR: any).
    fn keypad_condition(&self) -> bool {
        let sel = self.keycnt & 0x3FF;
        if self.keycnt & 0x8000 != 0 {
            sel != 0 && self.keys & sel == sel
        } else {
            self.keys & sel != 0
        }
    }

    fn check_keypad_irq(&mut self) {
        if self.keycnt & 0x4000 != 0 && self.keypad_condition() {
            self.iflags |= IRQ_KEYPAD;
        }
    }

    /// See `gba_ppu::Ppu::debug_plane`.
    pub fn debug_plane(&self, bg: usize) -> Option<(usize, usize, Vec<u32>, usize, usize)> {
        self.ppu.debug_plane(bg, &self.vram[..], &self.pal[..])
    }

    pub fn frame(&self) -> &[u32] {
        &self.ppu.frame
    }

    // ---------------- interrupt lines ----------------

    #[inline]
    pub fn irq_line(&self) -> bool {
        self.ime & 1 != 0 && self.ie & self.iflags != 0
    }
    /// Halt wake-up condition: any enabled interrupt pending, whatever IME and CPSR.I say.
    #[inline]
    /// Whether a sleeping CPU wakes now. HALT: any enabled interrupt request. STOP (the BIOS call the game's "Sleep" uses): only the keypad
    /// condition of KEYCNT, whether or not KEYCNT's interrupt-enable bit is set (the game leaves it clear and its on-screen text promises
    /// that SELECT+L+R returns from Sleep); the clocks are off, so timers, video and the other sources cannot wake it.
    pub fn irq_wake(&mut self) -> bool {
        if self.stopped {
            if self.keypad_condition() {
                self.stopped = false;
                return true;
            }
            return false;
        }
        self.ie & self.iflags != 0
    }

    // ---------------- memory ----------------

    fn rom_byte(&self, a: u32) -> u8 {
        let o = (a & 0x01FF_FFFF) as usize;
        match self.rom.get(o) {
            Some(&b) => b,
            None => ((a >> 1) >> (8 * (a & 1))) as u8,
        }
    }

    #[inline]
    fn vram_off(a: u32) -> usize {
        let o = (a & 0x1_FFFF) as usize;
        if o >= 0x18000 {
            o - 0x8000
        } else {
            o
        }
    }

    /// Mark `n` work-RAM bytes at `a` (region 2 or 3) as read in the debug log.
    #[inline]
    fn log_ram_read(&mut self, a: u32, n: usize) {
        if let Some(l) = self.ram_reads.as_deref_mut() {
            let o = if a >> 24 == 2 {
                (a & 0x3FFFF) as usize
            } else {
                0x40000 + (a & 0x7FFF) as usize
            };
            for f in l.iter_mut().skip(o).take(n) {
                *f = true;
            }
        }
    }

    /// Side-effect free byte of EWRAM (`0x02xxxxxx`) or IWRAM (`0x03xxxxxx`); 0 elsewhere.
    pub fn peek_work_ram(&self, a: u32) -> u8 {
        match a >> 24 {
            2 => self.ewram[(a & 0x3FFFF) as usize],
            3 => self.iwram[(a & 0x7FFF) as usize],
            _ => 0,
        }
    }

    pub fn read8(&mut self, a: u32) -> u8 {
        if matches!(a >> 24, 2 | 3) {
            self.log_ram_read(a, 1);
        }
        match a >> 24 {
            2 => self.ewram[(a & 0x3FFFF) as usize],
            3 => self.iwram[(a & 0x7FFF) as usize],
            4 => {
                let h = self.io_read16(a & 0x3FE);
                (h >> (8 * (a & 1))) as u8
            }
            5 => self.pal[(a & 0x3FF) as usize],
            6 => self.vram[Self::vram_off(a)],
            7 => self.oam[(a & 0x3FF) as usize],
            8..=0xC => self.rom_byte(a),
            0xD => self.rom_or_eeprom8(a),
            0xE | 0xF => self.sram_read(a),
            _ => {
                self.unmapped_reads += 1;
                0
            }
        }
    }

    fn rom_or_eeprom8(&mut self, a: u32) -> u8 {
        if self.save_type == SaveType::Eeprom {
            (self.eeprom.read_bit() as u8) & 1
        } else {
            self.rom_byte(a)
        }
    }

    fn sram_read(&self, a: u32) -> u8 {
        if self.save_type == SaveType::Sram {
            self.sram[(a & 0x7FFF) as usize]
        } else {
            0xFF
        }
    }

    pub fn read16(&mut self, a: u32) -> u16 {
        let a = a & !1;
        if matches!(a >> 24, 2 | 3) {
            self.log_ram_read(a, 2);
        }
        match a >> 24 {
            2 => u16::from_le_bytes([
                self.ewram[(a & 0x3FFFF) as usize],
                self.ewram[((a & 0x3FFFF) + 1) as usize],
            ]),
            3 => {
                let o = (a & 0x7FFF) as usize;
                u16::from_le_bytes([self.iwram[o], self.iwram[o + 1]])
            }
            4 => self.io_read16(a & 0x3FE),
            5 => {
                let o = (a & 0x3FF) as usize;
                u16::from_le_bytes([self.pal[o], self.pal[o + 1]])
            }
            6 => {
                let o = Self::vram_off(a);
                u16::from_le_bytes([self.vram[o], self.vram[o + 1]])
            }
            7 => {
                let o = (a & 0x3FF) as usize;
                u16::from_le_bytes([self.oam[o], self.oam[o + 1]])
            }
            8..=0xC => u16::from_le_bytes([self.rom_byte(a), self.rom_byte(a + 1)]),
            0xD => {
                if self.save_type == SaveType::Eeprom {
                    self.eeprom.read_bit() as u16
                } else {
                    u16::from_le_bytes([self.rom_byte(a), self.rom_byte(a + 1)])
                }
            }
            0xE | 0xF => 0x0101 * self.sram_read(a) as u16,
            _ => {
                self.unmapped_reads += 1;
                0
            }
        }
    }

    pub fn read32(&mut self, a: u32) -> u32 {
        let a = a & !3;
        self.read16(a) as u32 | (self.read16(a + 2) as u32) << 16
    }

    pub fn write8(&mut self, a: u32, v: u8) {
        if !self.watch.is_empty() && matches!(a >> 24, 2 | 3) {
            self.log_watched(a, 1, v as u16);
        }
        match a >> 24 {
            2 => self.ewram[(a & 0x3FFFF) as usize] = v,
            3 => {
                self.note_code_write(0x0300_0000 | (a & 0x7FFF));
                self.iwram[(a & 0x7FFF) as usize] = v;
            }
            4 => self.io_write8(a & 0x3FF, v),
            5 => {
                let o = (a & 0x3FE) as usize;
                self.pal[o] = v;
                self.pal[o + 1] = v;
            }
            6 => {
                // Byte writes reach only the BG part of VRAM, duplicated into both bytes.
                let o = Self::vram_off(a);
                let bg_end = if self.ppu.read_reg(0) & 7 >= 3 {
                    0x14000
                } else {
                    0x10000
                };
                if o < bg_end {
                    self.vram[o & !1] = v;
                    self.vram[o | 1] = v;
                }
            }
            7 => {}
            0xE | 0xF => {
                if self.save_type == SaveType::Sram {
                    self.sram[(a & 0x7FFF) as usize] = v;
                    self.sram_dirty = true;
                }
            }
            _ => {}
        }
    }

    pub fn write16(&mut self, a: u32, v: u16) {
        let a = a & !1;
        if !self.watch.is_empty() && matches!(a >> 24, 2 | 3) {
            self.log_watched(a, 2, v);
        }
        let b = v.to_le_bytes();
        match a >> 24 {
            2 => {
                let o = (a & 0x3FFFF) as usize;
                self.ewram[o] = b[0];
                self.ewram[o + 1] = b[1];
            }
            3 => {
                self.note_code_write(0x0300_0000 | (a & 0x7FFF));
                let o = (a & 0x7FFF) as usize;
                self.iwram[o] = b[0];
                self.iwram[o + 1] = b[1];
            }
            4 => self.io_write16(a & 0x3FE, v),
            5 => {
                let o = (a & 0x3FF) as usize;
                self.pal[o] = b[0];
                self.pal[o + 1] = b[1];
            }
            6 => {
                let o = Self::vram_off(a);
                self.vram[o] = b[0];
                self.vram[o + 1] = b[1];
            }
            7 => {
                let o = (a & 0x3FF) as usize;
                self.oam[o] = b[0];
                self.oam[o + 1] = b[1];
            }
            0xD => {
                if self.save_type == SaveType::Eeprom {
                    self.eeprom.write_bit(v as u32);
                }
            }
            0xE | 0xF => {
                if self.save_type == SaveType::Sram {
                    self.sram[(a & 0x7FFF) as usize] = b[(a & 1) as usize];
                    self.sram_dirty = true;
                }
            }
            _ => {}
        }
    }

    pub fn write32(&mut self, a: u32, v: u32) {
        let a = a & !3;
        if a >> 24 == 4 {
            // FIFO ports take the whole word.
            if a & 0x3FF == 0xA0 || a & 0x3FF == 0xA4 {
                self.apu.fifo_push(((a & 0x3FF) - 0xA0) as usize / 4, v);
                return;
            }
        }
        self.write16(a, v as u16);
        self.write16(a + 2, (v >> 16) as u16);
    }

    // ---------------- IO ----------------

    fn io_read16(&mut self, off: u32) -> u16 {
        match off {
            0x00..=0x56 => match off {
                0x04 => self.dispstat_value(),
                0x06 => self.line as u16,
                _ => self.ppu.read_reg(off),
            },
            0x60..=0x9F => {
                u16::from_le_bytes([self.apu.read_reg8(off), self.apu.read_reg8(off + 1)])
            }
            0xB0..=0xDE => {
                let ch = ((off - 0xB0) / 12) as usize;
                match (off - 0xB0) % 12 {
                    10 => self.dma[ch].ctrl,
                    _ => 0,
                }
            }
            0x100..=0x10E => {
                let t = ((off - 0x100) / 4) as usize;
                if off & 2 == 0 {
                    self.timer_counter(t)
                } else {
                    self.timers[t].ctrl
                }
            }
            0x130 => !self.keys & 0x3FF,
            0x132 => self.keycnt,
            0x200 => self.ie,
            0x202 => self.iflags,
            0x204 => self.waitcnt,
            0x208 => self.ime,
            _ => u16::from_le_bytes([self.io_misc[off as usize], self.io_misc[off as usize + 1]]),
        }
    }

    fn dispstat_value(&self) -> u16 {
        let mut v = self.dispstat & 0xFF38 | 0;
        if self.line >= 160 && self.line != 227 {
            v |= 1;
        }
        if self.line_cycle >= HBLANK_START {
            v |= 2;
        }
        if self.line == (self.dispstat >> 8) as u32 {
            v |= 4;
        }
        v
    }

    fn io_write8(&mut self, off: u32, v: u8) {
        match off {
            0x60..=0x9F => self.apu.write_reg8(off, v),
            0xA0..=0xA7 => {
                // Byte writes into a FIFO: assemble through a 32-bit shadow kept in io_misc.
                let base = (off & !3) as usize;
                self.io_misc[off as usize] = v;
                if off & 3 == 3 {
                    let w = u32::from_le_bytes(self.io_misc[base..base + 4].try_into().unwrap());
                    self.apu.fifo_push((base - 0xA0) / 4, w);
                }
            }
            0x301 => {
                self.halt_req = true;
                self.stopped = v & 0x80 != 0;
                self.io_misc[off as usize] = v;
            }
            0x202 => {
                self.iflags &= !(v as u16);
            }
            0x203 => {
                self.iflags &= !((v as u16) << 8);
            }
            _ => {
                let cur = self.io_read_raw16(off & !1);
                let new = if off & 1 == 0 {
                    cur & 0xFF00 | v as u16
                } else {
                    cur & 0x00FF | (v as u16) << 8
                };
                self.io_write16(off & !1, new);
            }
        }
    }

    /// Register value used for read-modify-write of byte accesses (not the read-side side effects).
    fn io_read_raw16(&mut self, off: u32) -> u16 {
        match off {
            0x04 => self.dispstat,
            0x202 => 0,
            0xB0..=0xDE | 0x100..=0x10E => self.io_shadow(off),
            _ => self.io_read16(off),
        }
    }

    fn io_shadow(&self, off: u32) -> u16 {
        match off {
            0xB0..=0xDE => {
                let ch = ((off - 0xB0) / 12) as usize;
                let d = &self.dma[ch];
                match (off - 0xB0) % 12 {
                    0 => d.sad as u16,
                    2 => (d.sad >> 16) as u16,
                    4 => d.dad as u16,
                    6 => (d.dad >> 16) as u16,
                    8 => d.count,
                    _ => d.ctrl,
                }
            }
            _ => {
                let t = ((off - 0x100) / 4) as usize;
                if off & 2 == 0 {
                    self.timers[t].reload
                } else {
                    self.timers[t].ctrl
                }
            }
        }
    }

    fn io_write16(&mut self, off: u32, v: u16) {
        match off {
            0x04 => self.dispstat = v & 0xFFB8,
            0x00..=0x56 => self.ppu.write_reg(off, v),
            0x60..=0x9F => {
                self.apu.write_reg8(off, v as u8);
                self.apu.write_reg8(off + 1, (v >> 8) as u8);
            }
            0xA0..=0xA7 => {
                let b = v.to_le_bytes();
                self.io_write8(off, b[0]);
                self.io_write8(off + 1, b[1]);
            }
            0xB0..=0xDE => {
                let ch = ((off - 0xB0) / 12) as usize;
                let d = &mut self.dma[ch];
                match (off - 0xB0) % 12 {
                    0 => d.sad = d.sad & 0xFFFF_0000 | v as u32,
                    2 => d.sad = d.sad & 0xFFFF | (v as u32) << 16,
                    4 => d.dad = d.dad & 0xFFFF_0000 | v as u32,
                    6 => d.dad = d.dad & 0xFFFF | (v as u32) << 16,
                    8 => d.count = v,
                    _ => self.dma_ctrl_write(ch, v),
                }
            }
            0x100..=0x10E => {
                let t = ((off - 0x100) / 4) as usize;
                if off & 2 == 0 {
                    self.timers[t].reload = v;
                } else {
                    let was_on = self.timers[t].ctrl & 0x80 != 0;
                    self.timers[t].ctrl = v & 0xC7;
                    if !was_on && v & 0x80 != 0 {
                        self.timers[t].counter = self.timers[t].reload;
                        self.timers[t].acc = 0;
                    }
                }
            }
            0x132 => {
                self.keycnt = v & 0xC3FF;
                self.check_keypad_irq();
            }
            0x200 => self.ie = v & 0x3FFF,
            0x202 => self.iflags &= !v,
            0x204 => self.waitcnt = v & 0x7FFF,
            0x208 => self.ime = v & 1,
            0x300 => {
                if v & 0x8000 != 0 {
                    self.halt_req = true;
                    self.stopped = true;
                }
                self.io_misc[0x300] = v as u8;
            }
            _ => {
                let b = v.to_le_bytes();
                self.io_misc[off as usize] = b[0];
                self.io_misc[off as usize + 1] = b[1];
            }
        }
    }

    // ---------------- timers ----------------

    fn timer_counter(&mut self, t: usize) -> u16 {
        self.advance_hw();
        self.timers[t].counter
    }

    /// Advance timers by `n` CPU cycles. Returns nothing; overflows raise IRQs, feed the APU and may trigger FIFO DMA.
    fn step_timers(&mut self, n: u32) {
        let mut fifo_req = [false; 2];
        let mut prev_overflows = 0u32;
        for t in 0..4 {
            let tm = &mut self.timers[t];
            if tm.ctrl & 0x80 == 0 {
                prev_overflows = 0;
                continue;
            }
            let ticks = if t > 0 && tm.ctrl & 4 != 0 {
                prev_overflows
            } else {
                let shift = [0, 6, 8, 10][(tm.ctrl & 3) as usize];
                tm.acc += n;
                let k = tm.acc >> shift;
                tm.acc &= (1 << shift) - 1;
                k
            };
            let mut over = 0u32;
            if ticks > 0 {
                let mut cnt = tm.counter as u32 + ticks;
                if cnt > 0xFFFF {
                    let period = 0x10000 - tm.reload as u32;
                    let past = cnt - 0x10000;
                    over = 1 + past / period;
                    cnt = tm.reload as u32 + past % period;
                }
                tm.counter = cnt as u16;
            }
            prev_overflows = over;
            if over > 0 {
                if tm.ctrl & 0x40 != 0 {
                    self.iflags |= IRQ_TIMER0 << t;
                }
                if t < 2 {
                    for _ in 0..over.min(64) {
                        let r = self.apu.timer_overflow(t);
                        fifo_req[0] |= r[0];
                        fifo_req[1] |= r[1];
                    }
                }
            }
        }
        for (i, req) in fifo_req.iter().enumerate() {
            if *req {
                self.dma_trigger_fifo(i);
            }
        }
    }

    // ---------------- DMA ----------------

    fn dma_when(ctrl: u16) -> Option<DmaWhen> {
        match (ctrl >> 12) & 3 {
            0 => None,
            1 => Some(DmaWhen::VBlank),
            2 => Some(DmaWhen::HBlank),
            _ => Some(DmaWhen::Fifo),
        }
    }

    fn dma_ctrl_write(&mut self, ch: usize, v: u16) {
        let was_on = self.dma[ch].ctrl & 0x8000 != 0;
        self.dma[ch].ctrl = v;
        if v & 0x8000 == 0 {
            return;
        }
        if !was_on {
            let d = &mut self.dma[ch];
            let mask = if ch == 0 { 0x07FF_FFFF } else { 0x0FFF_FFFF };
            d.isad = d.sad & mask & !1;
            d.idad = d.dad & if ch == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF } & !1;
            d.icount = Self::dma_count(ch, d.count);
            if (v >> 12) & 3 == 0 {
                self.run_dma(ch);
            }
        }
    }

    fn dma_count(ch: usize, c: u16) -> u32 {
        if c == 0 {
            if ch == 3 {
                0x10000
            } else {
                0x4000
            }
        } else if ch == 3 {
            c as u32
        } else {
            (c & 0x3FFF) as u32
        }
    }

    fn dma_trigger(&mut self, when: DmaWhen) {
        for ch in 0..4 {
            let c = self.dma[ch].ctrl;
            if c & 0x8000 != 0 && Self::dma_when(c) == Some(when) {
                self.run_dma(ch);
            }
        }
    }

    fn dma_trigger_fifo(&mut self, fifo: usize) {
        let ch = 1 + fifo;
        let c = self.dma[ch].ctrl;
        if c & 0x8000 != 0
            && Self::dma_when(c) == Some(DmaWhen::Fifo)
            && self.dma[ch].idad == 0x0400_00A0 + 4 * fifo as u32
        {
            self.run_dma(ch);
        }
    }

    fn run_dma(&mut self, ch: usize) {
        let ctrl = self.dma[ch].ctrl;
        let fifo = ch != 0 && ch != 3 && Self::dma_when(ctrl) == Some(DmaWhen::Fifo);
        let word = fifo || ctrl & 0x0400 != 0;
        let step = if word { 4i64 } else { 2 };
        let (mut src, mut dst, mut n) = (self.dma[ch].isad, self.dma[ch].idad, self.dma[ch].icount);
        let sctl = (ctrl >> 7) & 3;
        let mut dctl = (ctrl >> 5) & 3;
        if fifo {
            n = 4;
            dctl = 2;
        }
        if ch == 3 && dst >> 24 == 0xD && self.save_type == SaveType::Eeprom {
            self.eeprom.dma_hint(n);
        } else if ch == 3 && src >> 24 == 0xD && self.save_type == SaveType::Eeprom {
            self.eeprom.dma_hint(n + 0); // read of 68 halfwords carries no size information
        }
        let total = n;
        while n > 0 {
            if word {
                let v = self.read32(src);
                self.write32(dst, v);
            } else {
                let v = self.read16(src);
                self.write16(dst, v);
            }
            n -= 1;
            src = match sctl {
                0 => (src as i64 + step) as u32,
                1 => (src as i64 - step) as u32,
                _ => src,
            };
            dst = match dctl {
                0 | 3 => (dst as i64 + step) as u32,
                1 => (dst as i64 - step) as u32,
                _ => dst,
            };
        }
        self.cycles += 2 * (2 + 2 * total as u64);
        let d = &mut self.dma[ch];
        d.isad = src;
        if ctrl & 0x0200 != 0 && Self::dma_when(ctrl).is_some() {
            d.icount = Self::dma_count(ch, d.count);
            if dctl == 3 && !fifo {
                d.idad = d.dad & !1 & if ch == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF };
            } else {
                d.idad = dst;
            }
        } else {
            d.ctrl &= !0x8000;
            d.idad = dst;
        }
        if ctrl & 0x4000 != 0 {
            self.iflags |= IRQ_DMA0 << ch;
        }
    }

    // ---------------- hardware time ----------------

    /// Bring timers, APU and video up to `cycles`.
    pub fn advance_hw(&mut self) {
        let target = self.cycles / 2;
        while self.hw < target {
            let remain_line = if self.line_cycle < HBLANK_START {
                HBLANK_START - self.line_cycle
            } else {
                CYCLES_PER_LINE - self.line_cycle
            };
            let n = ((target - self.hw) as u32).min(remain_line);
            self.hw += n as u64;
            self.step_timers(n);
            self.apu.tick(n);
            self.line_cycle += n;
            if self.line_cycle == HBLANK_START {
                if self.line < 160 {
                    let (vram, pal, oam) = (&self.vram[..], &self.pal[..], &self.oam[..]);
                    self.ppu.render_line(self.line as usize, vram, pal, oam);
                }
                if self.dispstat & 0x10 != 0 {
                    self.iflags |= IRQ_HBLANK;
                }
                if self.line < 160 {
                    self.dma_trigger(DmaWhen::HBlank);
                }
            } else if self.line_cycle >= CYCLES_PER_LINE {
                self.line_cycle = 0;
                self.line += 1;
                if self.line == LINES {
                    self.line = 0;
                }
                if self.line == 0 {
                    self.ppu.start_frame();
                }
                if self.line == 160 {
                    self.frame_done = true;
                    if self.dispstat & 0x08 != 0 {
                        self.iflags |= IRQ_VBLANK;
                    }
                    self.dma_trigger(DmaWhen::VBlank);
                }
                if self.line == (self.dispstat >> 8) as u32 && self.dispstat & 0x20 != 0 {
                    self.iflags |= IRQ_VCOUNT;
                }
            }
        }
    }

    /// GBA cycles until the next video event (used to bound CPU slices).
    pub fn cycles_to_event(&self) -> u32 {
        if self.line_cycle < HBLANK_START {
            HBLANK_START - self.line_cycle
        } else {
            CYCLES_PER_LINE - self.line_cycle
        }
    }

    /// Earliest timer overflow in GBA cycles, `u32::MAX` if none can occur soon.
    pub fn cycles_to_timer(&self) -> u32 {
        let mut best = u32::MAX;
        for (i, tm) in self.timers.iter().enumerate() {
            if tm.ctrl & 0x80 == 0 || (i > 0 && tm.ctrl & 4 != 0) {
                continue;
            }
            let shift = [0, 6, 8, 10][(tm.ctrl & 3) as usize];
            let ticks = 0x10000 - tm.counter as u32;
            let c = (ticks << shift).saturating_sub(tm.acc);
            best = best.min(c.max(1));
        }
        best
    }
}

impl Mem for Bus {
    #[inline]
    fn read8(&mut self, _id: CpuId, a: u32) -> u8 {
        Bus::read8(self, a)
    }
    #[inline]
    fn read16(&mut self, _id: CpuId, a: u32) -> u16 {
        Bus::read16(self, a)
    }
    #[inline]
    fn read32(&mut self, _id: CpuId, a: u32) -> u32 {
        Bus::read32(self, a)
    }
    #[inline]
    fn write8(&mut self, _id: CpuId, a: u32, v: u8) {
        Bus::write8(self, a, v)
    }
    #[inline]
    fn write16(&mut self, _id: CpuId, a: u32, v: u16) {
        Bus::write16(self, a, v)
    }
    #[inline]
    fn write32(&mut self, _id: CpuId, a: u32, v: u32) {
        Bus::write32(self, a, v)
    }
    /// Extra cost in units (2 per GBA cycle) of a non-sequential access, from the waitstate of the region.
    fn cost(&self, _id: CpuId, a: u32, is32: bool) -> u32 {
        let w = match a >> 24 {
            2 => {
                if is32 {
                    5
                } else {
                    2
                }
            }
            5 | 6 | 7 => {
                if is32 {
                    1
                } else {
                    0
                }
            }
            8..=0xD => {
                let n = [4, 3, 2, 8][((self.waitcnt >> 2) & 3) as usize] as u32;
                if is32 {
                    n + 1 + 1
                } else {
                    n
                }
            }
            0xE | 0xF => 4,
            _ => 0,
        };
        w * 2
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    #[inline(always)]
    fn must_yield(&self, cpsr: u32) -> bool {
        self.cycles >= self.until
            || self.halt_req
            || (cpsr & nds::cpu::FLAG_I == 0 && self.irq_line())
    }
    fn set_itcm(&mut self, _enabled: bool, _size: u32) {}
    fn set_dtcm(&mut self, _enabled: bool, _base: u32, _size: u32) {}
}
