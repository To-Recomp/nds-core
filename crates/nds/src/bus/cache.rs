//! ARM946E-S instruction/data cache *timing* model (no data is cached; only tags are tracked so
//! hits are charged like the real core instead of every main-RAM access paying the bus penalty).
//!
//! I-cache 8 KiB / D-cache 4 KiB, 4-way, 32-byte lines, round-robin replacement. Cacheability comes
//! from the CP15 protection-unit regions (`cp15.rs` pushes a per-4KiB-page table covering the 16 MiB
//! main-RAM window through [`ArmCache::configure`]). Cache invalidate ops clear the tags.
use std::cell::Cell;

const VALID: u32 = 0x8000_0000;
const PAGES: usize = 4096; // 0x0200_0000..0x0300_0000

pub const CACHE_D: u8 = 1;
pub const CACHE_I: u8 = 2;
pub const BUFFERABLE: u8 = 4;

/// Extra ARM9 cycles for a 32-byte line fill from main RAM (first word non-sequential, rest burst).
const LINE_FILL: u32 = 36;
/// Extra cycles for a hit (same convention as TCM accesses).
const HIT: u32 = 1;
/// Extra cycles for a store absorbed by the write buffer.
const BUFFERED_STORE: u32 = 3;

pub struct ArmCache {
    i_on: Cell<bool>,
    d_on: Cell<bool>,
    pages: Box<[Cell<u8>]>,
    itag: Box<[Cell<u32>]>, // 64 sets x 4 ways
    dtag: Box<[Cell<u32>]>, // 32 sets x 4 ways
    inext: Box<[Cell<u8>]>,
    dnext: Box<[Cell<u8>]>,
}

impl ArmCache {
    pub fn new() -> Self {
        let cells = |n: usize| {
            (0..n)
                .map(|_| Cell::new(0u32))
                .collect::<Vec<_>>()
                .into_boxed_slice()
        };
        let bytes = |n: usize| {
            (0..n)
                .map(|_| Cell::new(0u8))
                .collect::<Vec<_>>()
                .into_boxed_slice()
        };
        ArmCache {
            i_on: Cell::new(false),
            d_on: Cell::new(false),
            pages: bytes(PAGES),
            itag: cells(256),
            dtag: cells(128),
            inext: bytes(64),
            dnext: bytes(32),
        }
    }

    /// Replace the enable bits and the main-RAM page attribute table (`CACHE_*`/`BUFFERABLE` bits per page).
    pub fn configure(&self, i_on: bool, d_on: bool, pages: &[u8]) {
        // NDS_NOCACHE=1 disables the model (flat main-RAM costs) for timing comparisons.
        let off = std::env::var_os("NDS_NOCACHE").is_some();
        self.i_on.set(i_on && !off);
        self.d_on.set(d_on && !off);
        for (c, &p) in self.pages.iter().zip(pages) {
            c.set(p);
        }
    }

    pub fn invalidate(&self, instr: bool, data: bool) {
        if instr {
            self.itag.iter().for_each(|t| t.set(0));
        }
        if data {
            self.dtag.iter().for_each(|t| t.set(0));
        }
    }

    #[inline]
    fn page(&self, addr: u32) -> u8 {
        self.pages[((addr >> 12) & 0xFFF) as usize].get()
    }

    #[inline]
    fn lookup(tags: &[Cell<u32>], next: &[Cell<u8>], sets: u32, addr: u32, fill: bool) -> bool {
        let line = addr >> 5;
        let set = (line & (sets - 1)) as usize;
        let tag = (line >> sets.trailing_zeros()) | VALID;
        let ways = &tags[set * 4..set * 4 + 4];
        if ways.iter().any(|w| w.get() == tag) {
            return true;
        }
        if fill {
            let n = next[set].get();
            ways[n as usize & 3].set(tag);
            next[set].set(n.wrapping_add(1));
        }
        false
    }

    /// Instruction fetch cost for a main-RAM address, or None when not cached (caller uses the flat cost).
    #[inline]
    pub fn fetch(&self, addr: u32) -> Option<u32> {
        if !self.i_on.get() || addr >> 24 != 2 || self.page(addr) & CACHE_I == 0 {
            return None;
        }
        Some(if Self::lookup(&self.itag, &self.inext, 64, addr, true) {
            HIT
        } else {
            LINE_FILL
        })
    }

    /// True when sequential instruction fetches are tracked by the I-cache (line crossings are charged).
    #[inline]
    pub fn icache_active(&self, addr: u32) -> bool {
        self.i_on.get() && addr >> 24 == 2 && self.page(addr) & CACHE_I != 0
    }

    #[inline]
    pub fn load(&self, addr: u32) -> Option<u32> {
        if !self.d_on.get() || addr >> 24 != 2 || self.page(addr) & CACHE_D == 0 {
            return None;
        }
        Some(if Self::lookup(&self.dtag, &self.dnext, 32, addr, true) {
            HIT
        } else {
            LINE_FILL
        })
    }

    #[inline]
    pub fn store(&self, addr: u32) -> Option<u32> {
        if addr >> 24 != 2 {
            return None;
        }
        let p = self.page(addr);
        if self.d_on.get() && p & CACHE_D != 0 && p & BUFFERABLE != 0 {
            Some(BUFFERED_STORE)
        } else {
            None
        }
    }
}

impl Default for ArmCache {
    fn default() -> Self {
        Self::new()
    }
}
