//! Orchestration: ROM -> images -> discovery -> blocks -> generated Rust files.
//!
//! Output layout (all under `out_dir`):
//! - `lifted.rs`: `include!`-able root: `LiftBus`/`LiftFn` aliases, `rt` helpers, `chunks.rs`, and the
//!   `Lifted` type implementing `nds::CodeProvider`.
//! - `chunks.rs`: one `mod chunk_NNN` per file plus `lookup(arm7, pc, hash)`; independent of the
//!   concrete bus type (`LiftBus`), which lets verification harnesses substitute their own `Mem`.
//! - `chunk_NNN.rs`: the block functions of a key range plus their sorted lookup table.
//!
//! Lookup key: `(pc, page_hash)` where `pc` has bit0 = Thumb (the value the dispatcher passes to
//! `CodeProvider::find`) and `page_hash` = FNV-1a 64 of the 4KB-aligned page containing `pc`.

use crate::codegen::{emit_block, Block, RT_SOURCE};
use crate::discover::*;
use crate::fnv1a64;
use crate::rom::*;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io;
use std::path::Path;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Options {
    pub max_blocks: Option<usize>,
    /// Pointer-table and prologue heuristics in addition to pure recursive descent.
    pub heuristics: bool,
    pub blocks_per_file: usize,
    pub overlays: bool,
    pub arm7: bool,
    /// Keep only blocks whose entry (`pc`, bit 0 = Thumb) is in this set (coverage-driven lifting, see
    /// [`parse_coverage`]); `None` keeps every discovered block.
    pub only: Option<HashSet<u32>>,
    /// GBA: routines the game copies from the ROM to internal RAM (see [`parse_ram_windows`]); lifted with the window hash as key.
    pub ram_windows: Vec<RamWindowSpec>,
}

/// A routine the GBA game copies from `rom_addr` (cartridge space) to `addr` (internal work RAM), `len` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamWindowSpec {
    pub addr: u32,
    pub len: u32,
    pub rom_addr: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            max_blocks: None,
            heuristics: true,
            blocks_per_file: 600,
            overlays: true,
            arm7: true,
            only: None,
            ram_windows: Vec::new(),
        }
    }
}

/// What the generated code is instantiated for: the concrete bus, the block function type and the provider trait.
pub struct Target {
    pub bus: &'static str,
    pub block_fn: &'static str,
    /// Source of `impl <Provider> for Lifted`, using `lookup(arm7, pc, hash)` and `mix_key`.
    pub provider_impl: &'static str,
    /// Emit the fetch charge of taken branches so cycle counts equal the interpreter's (the DS keeps its older timing).
    pub charge_taken: bool,
    /// Between two instructions of a block, return when the machine would leave its interpreter loop or take an interrupt
    /// (`Mem::must_yield`), so lifted and interpreted runs are exact to the instruction (GBA).
    pub yield_checks: bool,
    /// Extra items of `impl Provider for Lifted` and of the root file (GBA: the RAM windows).
    pub gba_windows: bool,
}

impl Target {
    pub const NDS: Target = Target {
        charge_taken: false,
        yield_checks: false,
        gba_windows: false,
        bus: "nds::bus::Bus",
        block_fn: "nds::BlockFn",
        provider_impl: "
impl nds::CodeProvider for Lifted {
    #[inline]
    fn find(&self, cpu: nds::CpuId, pc: u32, page_hash: u64) -> Option<nds::BlockFn> {
        let arm7 = cpu == nds::CpuId::Arm7;
        let key = mix_key(pc, page_hash) ^ ((arm7 as u64) << 1);
        let slot = &self.cache[(key.wrapping_mul(0xD6E8_FEB8_6659_FD93) >> (64 - CACHE_BITS)) as usize];
        let (k, f) = slot.get();
        if k == key {
            return f;
        }
        let f = lookup(arm7, pc, page_hash);
        slot.set((key, f));
        f
    }
}
",
    };
    /// Game Boy Advance: one CPU (table 1, ARMv4T); ROM code only.
    pub const GBA: Target = Target {
        charge_taken: true,
        yield_checks: true,
        gba_windows: true,
        bus: "gba::Bus",
        block_fn: "gba::BlockFn",
        provider_impl: "
impl gba::CodeProvider for Lifted {
    #[inline]
    fn find(&self, pc: u32, page_hash: u64) -> Option<gba::BlockFn> {
        let key = mix_key(pc, page_hash);
        let slot = &self.cache[(key.wrapping_mul(0xD6E8_FEB8_6659_FD93) >> (64 - CACHE_BITS)) as usize];
        let (k, f) = slot.get();
        if k == key {
            return f;
        }
        let f = lookup(true, pc, page_hash);
        slot.set((key, f));
        f
    }
    fn ram_windows(&self) -> &[gba::RamWindow] {
        RAM_WINDOWS
    }
}
",
    };
}

/// One memory image to lift.
pub struct Src {
    pub cpu7: bool,
    pub name: String,
    pub base: u32,
    /// Loaded contents (without bss).
    pub code: Vec<u8>,
    /// Zero-filled bytes that follow `code` at runtime (overlay bss).
    pub bss: u32,
    pub entries: Vec<u32>,
    pub spec_entries: Vec<u32>,
    /// Extra `(page_addr, hash)` aliases for pages whose content differs at another boot stage.
    pub alt_pages: Vec<(u32, u64)>,
    /// Bytes memory holds at `base` at run time when they extend beyond `code` (page-hash context:
    /// e.g. the autoload data that follows the static part); empty = `code`.
    pub ctx: Vec<u8>,
    /// A routine copied to RAM at run time: its blocks are keyed by the hash of all of `code` (the window the machine hashes).
    pub ram_window: bool,
}

impl Src {
    fn page_hash(&self, page: u32) -> u64 {
        let mut buf = [0u8; PAGE as usize];
        let off = page.wrapping_sub(self.base) as usize;
        let mem = if self.ctx.is_empty() {
            &self.code
        } else {
            &self.ctx
        };
        if off < mem.len() {
            let n = (mem.len() - off).min(PAGE as usize);
            buf[..n].copy_from_slice(&mem[off..off + n]);
        }
        fnv1a64(&buf)
    }
}

fn word_at(code: &[u8], base: u32, a: u32) -> Option<u32> {
    let o = a.checked_sub(base)? as usize;
    (o + 4 <= code.len()).then(|| rd32(code, o))
}

/// All images of the ROM as lift sources.
pub fn sources(rom: &Rom, opts: &Options) -> Vec<Src> {
    let mut v = Vec::new();
    let mut alt = Vec::new();
    if let Some(p) = &rom.params9 {
        if p.compressed_static_end != 0 {
            // The start-up code zeroes `compressed_static_end` after decompressing; before that the
            // page holding the field has its original value.
            let mut d = rom.arm9.data.clone();
            wr32(&mut d, p.offset + 20, p.compressed_static_end);
            let page = (rom.arm9.ram_addr + (p.offset as u32 + 20)) & !(PAGE - 1);
            let off = (page - rom.arm9.ram_addr) as usize;
            let mut buf = [0u8; PAGE as usize];
            let n = (d.len() - off).min(PAGE as usize);
            buf[..n].copy_from_slice(&d[off..off + n]);
            alt.push((page, fnv1a64(&buf)));
        }
    }
    // Everything from `autoload_start` on is data copied to ITCM/DTCM by the start-up code.
    let mut code9 = rom.arm9.data.clone();
    if let Some(p) = &rom.params9 {
        let end = p.autoload_start.wrapping_sub(rom.arm9.ram_addr) as usize;
        if p.autoload_start > rom.arm9.ram_addr && end < code9.len() {
            code9.truncate(end);
        }
    }
    v.push(Src {
        cpu7: false,
        name: "arm9".into(),
        base: rom.arm9.ram_addr,
        code: code9,
        bss: 0,
        entries: vec![rom.arm9.entry],
        spec_entries: vec![],
        alt_pages: alt,
        ctx: rom.arm9.data.clone(),
        ram_window: false,
    });
    if opts.arm7 {
        // The static part is whatever precedes the autoload data (copied to WRAM / top of main RAM).
        let (mut code7, mut autos) = (rom.arm7.data.clone(), Vec::new());
        if let Some(p) = &rom.params7 {
            let end = p.autoload_start.wrapping_sub(rom.arm7.ram_addr) as usize;
            if end < code7.len() {
                code7.truncate(end);
            }
            autos = rom.autoloads(true);
        } else if let Some((n, a)) = find_legacy_autoload(&rom.arm7.data, rom.arm7.ram_addr) {
            code7.truncate(n);
            autos = a;
        }
        v.push(Src {
            cpu7: true,
            name: "arm7".into(),
            base: rom.arm7.ram_addr,
            code: code7,
            bss: 0,
            entries: vec![rom.arm7.entry],
            spec_entries: vec![],
            alt_pages: vec![],
            ctx: rom.arm7.data.clone(),
            ram_window: false,
        });
        for al in autos {
            v.push(Src {
                cpu7: true,
                name: format!("arm7al{:08x}", al.addr),
                base: al.addr,
                code: al.data,
                bss: al.bss,
                entries: vec![],
                spec_entries: vec![al.addr],
                alt_pages: vec![],
                ctx: Vec::new(),
                ram_window: false,
            });
        }
    }
    if opts.overlays {
        for (cpu7, ovs) in [(false, &rom.ov9), (true, &rom.ov7)] {
            if cpu7 && !opts.arm7 {
                continue;
            }
            for o in ovs {
                let mut entries = Vec::new();
                if o.static_init_end > o.static_init_start {
                    let mut a = o.static_init_start;
                    while a < o.static_init_end {
                        if let Some(w) = word_at(&o.data, o.ram_addr, a) {
                            entries.push(w);
                        }
                        a += 4;
                    }
                }
                v.push(Src {
                    cpu7,
                    name: format!("{}ov{}", if cpu7 { "arm7" } else { "arm9" }, o.id),
                    base: o.ram_addr,
                    code: o.data.clone(),
                    bss: o.bss_size,
                    entries,
                    spec_entries: vec![o.ram_addr],
                    alt_pages: vec![],
                    ctx: Vec::new(),
                    ram_window: false,
                });
            }
        }
    }
    v
}

#[derive(Clone, Debug, Default)]
pub struct ImageReport {
    pub name: String,
    pub cpu7: bool,
    pub base: u32,
    pub size: usize,
    pub arm_insns: usize,
    pub thumb_insns: usize,
    pub data_words: usize,
    pub blocks_found: usize,
    pub blocks_emitted: usize,
    pub lifted_bytes: usize,
    pub spec_accepted: usize,
    pub spec_rejected: usize,
    pub discover_ms: u128,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub images: Vec<ImageReport>,
    pub blocks: usize,
    pub table_entries: usize,
    pub insns: usize,
    pub lifted_bytes: usize,
    pub image_bytes: usize,
    pub source_bytes: usize,
    pub files: usize,
    pub discover_secs: f64,
    pub emit_secs: f64,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for i in &self.images {
            writeln!(
                f,
                "{:12} base {:#010x} size {:#8x}: arm {:6} thumb {:6} insns, pool words {:5}, blocks {:6}/{:6}, lifted {:7} B ({:4.1}%) spec {}/{} [{} ms]",
                i.name,
                i.base,
                i.size,
                i.arm_insns,
                i.thumb_insns,
                i.data_words,
                i.blocks_emitted,
                i.blocks_found,
                i.lifted_bytes,
                100.0 * i.lifted_bytes as f64 / i.size.max(1) as f64,
                i.spec_accepted,
                i.spec_accepted + i.spec_rejected,
                i.discover_ms
            )?;
        }
        writeln!(
            f,
            "total: {} unique blocks ({} table entries), {} insns, {} B lifted of {} B image ({:.1}%), {} B of Rust in {} files; discovery {:.1}s, emission {:.1}s",
            self.blocks,
            self.table_entries,
            self.insns,
            self.lifted_bytes,
            self.image_bytes,
            100.0 * self.lifted_bytes as f64 / self.image_bytes.max(1) as f64,
            self.source_bytes,
            self.files,
            self.discover_secs,
            self.emit_secs
        )
    }
}

/// A block ready for emission.
struct Item {
    cpu7: bool,
    spec: BlockSpec,
    hash: u64,
    alt_hash: Option<u64>,
}

/// Discover and partition all sources; returns unique blocks per `(cpu, pc, hash)`.
fn lift_all(srcs: &[Src], opts: &Options, report: &mut Report) -> Vec<Item> {
    // pointer words per CPU for cross-image function pointer discovery
    let mut ptrs: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
    for s in srcs {
        let list = &mut ptrs[s.cpu7 as usize];
        for c in s.code.chunks_exact(4) {
            let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            if matches!(w >> 24, 2 | 3 | 8) {
                list.push(w);
            }
        }
    }
    for p in ptrs.iter_mut() {
        p.sort_unstable();
        p.dedup();
    }
    let mut seen: HashSet<(bool, u32, u64)> = HashSet::new();
    let mut items = Vec::new();
    for s in srcs {
        let t0 = Instant::now();
        let img = Image {
            name: s.name.clone(),
            base: s.base,
            data: s.code.clone(),
            v5: !s.cpu7,
        };
        // Only the pointers into this image's range are useful as extra candidates.
        let (lo, hi) = (s.base, s.base.wrapping_add(s.code.len() as u32));
        let extra: Vec<u32> = if opts.heuristics {
            let list = &ptrs[s.cpu7 as usize];
            let a = list.partition_point(|&w| (w & !1) < lo);
            list[a..]
                .iter()
                .copied()
                .take_while(|&w| (w & !1) < hi)
                .collect()
        } else {
            Vec::new()
        };
        let mut d = Discovery::new(img);
        for &e in &s.entries {
            if d.contains(e & !1) {
                d.explore(e, false);
            }
        }
        for &e in &s.spec_entries {
            if d.contains(e & !1) {
                d.explore(e, true);
            }
        }
        if opts.heuristics {
            for _ in 0..4 {
                let a = d.scan_pointers(&extra);
                let b = d.scan_prologues();
                if a + b == 0 {
                    break;
                }
            }
        }
        let blocks = d.blocks(MAX_BLOCK_INSNS);
        let mut ir = ImageReport {
            name: s.name.clone(),
            cpu7: s.cpu7,
            base: s.base,
            size: s.code.len(),
            arm_insns: d.stats.arm_insns,
            thumb_insns: d.stats.thumb_insns,
            data_words: d.stats.data_words,
            blocks_found: blocks.len(),
            spec_accepted: d.stats.spec_accepted,
            spec_rejected: d.stats.spec_rejected,
            ..Default::default()
        };
        let mut hashes: BTreeMap<u32, u64> = BTreeMap::new();
        for b in blocks {
            let page = b.insns[0].addr & !(PAGE - 1);
            // Pages that begin before the image hold bytes of unknown neighbours at runtime.
            if page < s.base && !s.ram_window {
                continue;
            }
            let hash = if s.ram_window {
                fnv1a64(&s.code)
            } else {
                *hashes.entry(page).or_insert_with(|| s.page_hash(page))
            };
            if !seen.insert((s.cpu7, b.pc, hash)) {
                continue;
            }
            let alt_hash = s
                .alt_pages
                .iter()
                .find(|(p, _)| *p == page)
                .map(|(_, h)| *h);
            ir.blocks_emitted += 1;
            ir.lifted_bytes += b.bytes() as usize;
            items.push(Item {
                cpu7: s.cpu7,
                spec: b,
                hash,
                alt_hash,
            });
        }
        ir.discover_ms = t0.elapsed().as_millis();
        report.insns += ir.arm_insns + ir.thumb_insns;
        report.lifted_bytes += ir.lifted_bytes;
        report.image_bytes += ir.size;
        report.images.push(ir);
    }
    if let Some(only) = &opts.only {
        items.retain(|it| only.contains(&it.spec.pc));
    }
    items
}

/// Generate all files. Returns the report.
pub fn generate(rom: &Rom, out_dir: &Path, opts: &Options) -> io::Result<Report> {
    generate_srcs(sources(rom, opts), out_dir, opts, &Target::NDS)
}

/// Parse a GBA coverage file (`gba::Gba::coverage_text`: lines `start end a|t`, hex addresses of the first and last
/// executed instruction of a run, ARM or Thumb) into the set of instruction addresses (bit 0 = Thumb) for
/// [`Options::only`]. `#` starts a comment.
pub fn parse_coverage(text: &str) -> Result<HashSet<u32>, String> {
    let mut set = HashSet::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() || line.starts_with("ram ") {
            continue;
        }
        let bad = || format!("coverage line {}: want `start end a|t`", n + 1);
        let mut it = line.split_whitespace();
        let hex = |t: Option<&str>| {
            t.and_then(|t| u32::from_str_radix(t.trim_start_matches("0x"), 16).ok())
                .ok_or_else(bad)
        };
        let (a, b) = (hex(it.next())?, hex(it.next())?);
        let thumb = match it.next() {
            Some("a") => false,
            Some("t") => true,
            _ => return Err(bad()),
        };
        let (step, mut pc) = (if thumb { 2 } else { 4 }, a & !1);
        while pc <= b & !1 && b - pc < 0x0200_0000 {
            set.insert(pc | thumb as u32);
            pc += step;
        }
    }
    Ok(set)
}

/// Lift a Game Boy Advance cartridge image (ROM code at 0x08000000, entry point 0x08000000).
pub fn generate_gba(rom: &[u8], out_dir: &Path, opts: &Options) -> io::Result<Report> {
    generate_srcs(gba_sources(rom, opts), out_dir, opts, &Target::GBA)
}

/// The cartridge as one ARMv4T image, plus one image per RAM window of `opts` (the routine as it sits in the ROM, at its
/// RAM address; the covered instruction addresses inside it are its entry points).
pub fn gba_sources(rom: &[u8], opts: &Options) -> Vec<Src> {
    let mut v = vec![Src {
        cpu7: true,
        name: "gba".into(),
        base: 0x0800_0000,
        code: rom.to_vec(),
        bss: 0,
        entries: vec![0x0800_0000],
        spec_entries: vec![],
        alt_pages: vec![],
        ctx: Vec::new(),
        ram_window: false,
    }];
    for w in &opts.ram_windows {
        let o = (w.rom_addr & 0x01FF_FFFF) as usize;
        let Some(code) = rom.get(o..o + w.len as usize) else {
            continue;
        };
        let entries = opts
            .only
            .iter()
            .flatten()
            .copied()
            .filter(|e| (e & !1).wrapping_sub(w.addr) < w.len)
            .collect();
        v.push(Src {
            cpu7: true,
            name: format!("ram{:08x}", w.addr),
            base: w.addr,
            code: code.to_vec(),
            bss: 0,
            entries,
            spec_entries: vec![],
            alt_pages: vec![],
            ctx: Vec::new(),
            ram_window: true,
        });
    }
    v
}

/// The `ram ADDR LEN ROMADDR` lines of a GBA coverage file (`gba::Gba::coverage_text`; hex): routines copied from the ROM
/// into internal work RAM. [`parse_coverage`] ignores them.
pub fn parse_ram_windows(text: &str) -> Result<Vec<RamWindowSpec>, String> {
    let mut v = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap().trim();
        let Some(rest) = line.strip_prefix("ram ") else {
            continue;
        };
        let bad = || format!("coverage line {}: want `ram ADDR LEN ROMADDR`", n + 1);
        let nums: Vec<u32> = rest
            .split_whitespace()
            .map(|t| u32::from_str_radix(t.trim_start_matches("0x"), 16).map_err(|_| bad()))
            .collect::<Result<_, _>>()?;
        match nums[..] {
            [addr, len, rom_addr] if addr >> 24 == 3 && rom_addr >> 24 == 8 && len > 0 => {
                v.push(RamWindowSpec {
                    addr,
                    len,
                    rom_addr,
                })
            }
            _ => return Err(bad()),
        }
    }
    Ok(v)
}

fn generate_srcs(
    srcs: Vec<Src>,
    out_dir: &Path,
    opts: &Options,
    target: &Target,
) -> io::Result<Report> {
    std::fs::create_dir_all(out_dir)?;
    let mut report = Report::default();
    let t0 = Instant::now();
    let mut items = lift_all(&srcs, opts, &mut report);
    report.discover_secs = t0.elapsed().as_secs_f64();
    items.sort_by_key(|it| (it.cpu7, it.spec.pc, it.hash));
    if let Some(m) = opts.max_blocks {
        items.truncate(m);
    }
    report.blocks = items.len();
    let t1 = Instant::now();

    // Remove stale chunk files from earlier runs.
    if let Ok(rd) = std::fs::read_dir(out_dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("chunk_") && n.ends_with(".rs") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    // Entries (key -> function) per cpu, functions assigned to chunks in key order.
    struct Entry {
        pc: u32,
        hash: u64,
        func: usize,
    }
    let mut tables: [Vec<Entry>; 2] = [Vec::new(), Vec::new()];
    for (fi, it) in items.iter().enumerate() {
        let t = &mut tables[it.cpu7 as usize];
        t.push(Entry {
            pc: it.spec.pc,
            hash: it.hash,
            func: fi,
        });
        if let Some(h) = it.alt_hash {
            if h != it.hash {
                t.push(Entry {
                    pc: it.spec.pc,
                    hash: h,
                    func: fi,
                });
            }
        }
    }
    for t in tables.iter_mut() {
        t.sort_by_key(|e| (e.pc, e.hash));
    }
    report.table_entries = tables[0].len() + tables[1].len();

    // chunk boundaries: functions are emitted in the chunk of their first (sorted) entry
    let per = opts.blocks_per_file.max(1);
    let mut chunk_of_func = vec![usize::MAX; items.len()];
    let mut chunks: Vec<(bool, std::ops::Range<usize>)> = Vec::new(); // (cpu7, range into tables[cpu])
    for (cpu7, t) in tables.iter().enumerate() {
        let mut s = 0;
        while s < t.len() {
            let e = (s + per).min(t.len());
            let ci = chunks.len();
            for en in &t[s..e] {
                if chunk_of_func[en.func] == usize::MAX {
                    chunk_of_func[en.func] = ci;
                }
            }
            chunks.push((cpu7 == 1, s..e));
            s = e;
        }
    }
    let mut funcs_in_chunk: Vec<Vec<usize>> = vec![Vec::new(); chunks.len()];
    for (fi, &c) in chunk_of_func.iter().enumerate() {
        if c != usize::MAX {
            funcs_in_chunk[c].push(fi);
        }
    }

    let mut root = String::new();
    root.push_str("// @generated by nds-lift from copyrighted ROM data: never commit.\n");
    let mut firsts: [Vec<String>; 2] = [Vec::new(), Vec::new()];
    let mut total_src = 0usize;
    for (ci, (cpu7, range)) in chunks.iter().enumerate() {
        let table = &tables[*cpu7 as usize][range.clone()];
        let mut s = String::new();
        s.push_str("use nds::cpu::{Cpu, Mem};\nuse super::{rt, LiftBus, LiftFn};\n");
        for &fi in &funcs_in_chunk[ci] {
            let it = &items[fi];
            let blk = Block {
                insns: &it.spec.insns,
                next: it.spec.next,
            };
            s.push_str(&emit_block(
                &format!("b{fi}"),
                &blk,
                !it.cpu7,
                target.charge_taken,
                target.yield_checks,
            ));
        }
        let _ = write!(s, "pub static T: [(u32,u64,LiftFn);{}] = [\n", table.len());
        for en in table {
            let owner = chunk_of_func[en.func];
            if owner == ci {
                let _ = writeln!(
                    s,
                    "({:#x},{:#x},b{}::<LiftBus> as LiftFn),",
                    en.pc, en.hash, en.func
                );
            } else {
                let _ = writeln!(
                    s,
                    "({:#x},{:#x},super::chunk_{:03}::b{}::<LiftBus> as LiftFn),",
                    en.pc, en.hash, owner, en.func
                );
            }
        }
        s.push_str("];\n");
        total_src += s.len();
        std::fs::write(out_dir.join(format!("chunk_{ci:03}.rs")), &s)?;
        let first = &table[0];
        firsts[*cpu7 as usize].push(format!(
            "({:#x},{:#x},&chunk_{ci:03}::T)",
            first.pc, first.hash
        ));
        let _ = writeln!(
            root,
            "#[allow(unused_variables, unused_mut, unused_parens, unused_imports, clippy::all)]\nmod chunk_{ci:03} {{ include!(\"chunk_{ci:03}.rs\"); }}"
        );
    }
    root.push_str("type Chunk = &'static [(u32, u64, LiftFn)];\n");
    for (n, name) in [(0usize, "ARM9"), (1, "ARM7")] {
        let _ = writeln!(
            root,
            "static {name}: [(u32, u64, Chunk); {}] = [",
            firsts[n].len()
        );
        for f in &firsts[n] {
            let _ = writeln!(root, "{f},");
        }
        root.push_str("];\n");
    }
    root.push_str(
        "
/// Open-addressing index over all chunk tables, built on first use (one per CPU).
struct Index {
    shift: u32,
    slots: Vec<(u64, Option<LiftFn>)>,
}

#[inline(always)]
fn mix_key(pc: u32, hash: u64) -> u64 {
    // non-zero for every real key in practice; 0 marks an empty slot
    (hash.rotate_left(23) ^ (pc as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1
}

impl Index {
    fn build(chunks: &[(u32, u64, Chunk)]) -> Index {
        let n: usize = chunks.iter().map(|c| c.2.len()).sum();
        let cap = (n * 2).next_power_of_two().max(16);
        let shift = 64 - cap.trailing_zeros();
        let mut slots = vec![(0u64, None); cap];
        for c in chunks {
            for &(pc, h, f) in c.2.iter() {
                let key = mix_key(pc, h);
                let mut i = (key.wrapping_mul(0xD6E8_FEB8_6659_FD93) >> shift) as usize;
                while slots[i].0 != 0 && slots[i].0 != key {
                    i = (i + 1) & (cap - 1);
                }
                slots[i] = (key, Some(f));
            }
        }
        Index { shift, slots }
    }
    #[inline(always)]
    fn get(&self, pc: u32, hash: u64) -> Option<LiftFn> {
        let key = mix_key(pc, hash);
        let mask = self.slots.len() - 1;
        let mut i = (key.wrapping_mul(0xD6E8_FEB8_6659_FD93) >> self.shift) as usize;
        loop {
            let s = &self.slots[i];
            if s.0 == key {
                return s.1;
            }
            if s.0 == 0 {
                return None;
            }
            i = (i + 1) & mask;
        }
    }
}

static INDEX: [std::sync::OnceLock<Index>; 2] = [std::sync::OnceLock::new(), std::sync::OnceLock::new()];

/// Block lookup by `(pc, page_hash)`; `pc` has bit0 = Thumb.
#[inline]
pub fn lookup(arm7: bool, pc: u32, page_hash: u64) -> Option<LiftFn> {
    INDEX[arm7 as usize].get_or_init(|| Index::build(if arm7 { &ARM7 } else { &ARM9 })).get(pc, page_hash)
}
",
    );
    std::fs::write(out_dir.join("chunks.rs"), &root)?;
    let mut top = String::new();
    top.push_str("// @generated by nds-lift from copyrighted ROM data: never commit.\n");
    top.push_str("#[allow(unused_imports)]\nuse nds::cpu::{Cpu, Mem};\n");
    let _ = writeln!(
        top,
        "type LiftBus = {};\ntype LiftFn = {};",
        target.bus, target.block_fn
    );
    top.push_str(RT_SOURCE);
    top.push_str("include!(\"chunks.rs\");\n");
    top.push_str(
        "
/// Statically recompiled code. Lookup key is `(pc, page_hash)`; `pc` has bit0 = Thumb.
/// A small direct-mapped cache (also caching misses) sits in front of the full index.
pub struct Lifted {
    cache: Box<[std::cell::Cell<(u64, Option<LiftFn>)>]>,
}

const CACHE_BITS: u32 = 14;

impl Default for Lifted {
    fn default() -> Self {
        Lifted { cache: (0..1usize << CACHE_BITS).map(|_| std::cell::Cell::new((0, None))).collect() }
    }
}
",
    );
    if target.gba_windows {
        let ws: Vec<&Src> = srcs.iter().filter(|s| s.ram_window).collect();
        let _ = writeln!(top, "static RAM_WINDOWS: &[gba::RamWindow] = &[");
        for w in ws {
            let _ = writeln!(
                top,
                "gba::RamWindow {{ start: {:#x}, len: {:#x}, hash: {:#x} }},",
                w.base,
                w.code.len(),
                fnv1a64(&w.code)
            );
        }
        top.push_str("];\n");
    }
    top.push_str(target.provider_impl);
    std::fs::write(out_dir.join("lifted.rs"), &top)?;
    report.files = chunks.len() + 2;
    report.source_bytes = total_src + root.len() + top.len();
    report.emit_secs = t1.elapsed().as_secs_f64();
    Ok(report)
}

/// Every `(is_arm7, pc, page_hash)` key the generator would emit (without writing anything).
pub fn lifted_keys(rom: &Rom, opts: &Options) -> Vec<(bool, u32, u64)> {
    let srcs = sources(rom, opts);
    let mut report = Report::default();
    let items = lift_all(&srcs, opts, &mut report);
    let mut keys = Vec::new();
    for it in items.iter().take(opts.max_blocks.unwrap_or(usize::MAX)) {
        keys.push((it.cpu7, it.spec.pc, it.hash));
        if let Some(h) = it.alt_hash {
            keys.push((it.cpu7, it.spec.pc, h));
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_runs_expand_to_instruction_addresses_with_the_thumb_bit() {
        let set = parse_coverage(
            "08000000 0800000c a # three ARM insns... four\n08000100 08000104 t\n\n",
        )
        .unwrap();
        assert_eq!(set.len(), 4 + 3);
        assert!(
            set.contains(&0x0800_0000) && set.contains(&0x0800_000C) && !set.contains(&0x0800_0010)
        );
        assert!(
            set.contains(&0x0800_0101) && set.contains(&0x0800_0105) && !set.contains(&0x0800_0100)
        );
        assert!(parse_coverage("08000000 08000004").is_err());
        assert!(parse_coverage("zz 08000004 a").is_err());
    }

    /// `only` keeps exactly the blocks whose entry is listed.
    #[test]
    fn gba_generation_is_restricted_to_covered_entries() {
        let mut rom = Vec::new();
        for w in [0xE3A0_0001u32, 0xEAFF_FFFE] {
            rom.extend_from_slice(&w.to_le_bytes()); // mov r0,#1 ; b .
        }
        rom.resize(0x2000, 0);
        let dir = std::env::temp_dir().join(format!("nds-lift-only-{}", std::process::id()));
        let all = generate_gba(&rom, &dir, &Options::default())
            .unwrap()
            .blocks;
        assert!(all >= 1);
        let mut o = Options::default();
        o.only = Some(HashSet::new());
        assert_eq!(generate_gba(&rom, &dir, &o).unwrap().blocks, 0);
        o.only = Some(parse_coverage("08000000 08000004 a").unwrap());
        assert_eq!(generate_gba(&rom, &dir, &o).unwrap().blocks, all);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ram_windows_parse_and_lift_the_rom_copy_under_the_window_hash() {
        let text = "08000000 08000004 a\n03000000 03000004 a\nram 03000000 8 08000100 # copied by the game\n";
        assert_eq!(
            parse_ram_windows(text).unwrap(),
            vec![RamWindowSpec {
                addr: 0x0300_0000,
                len: 8,
                rom_addr: 0x0800_0100
            }]
        );
        assert!(
            parse_coverage(text).unwrap().contains(&0x0300_0000),
            "RAM runs are covered addresses, the ram line is not an error"
        );
        assert!(
            parse_ram_windows("ram 08000000 8 08000100").is_err()
                && parse_ram_windows("ram 03000000 8").is_err()
        );
        // ROM at 0x100 holds the routine `mov r0,#1 ; b .`; the game copies it to 0x03000000
        let mut rom = vec![0u8; 0x2000];
        for (i, w) in [0xE3A0_0001u32, 0xEAFF_FFFE].iter().enumerate() {
            rom[0x100 + 4 * i..0x104 + 4 * i].copy_from_slice(&w.to_le_bytes());
        }
        let dir = std::env::temp_dir().join(format!("nds-lift-ram-{}", std::process::id()));
        let mut o = Options::default();
        o.only = Some(parse_coverage(text).unwrap());
        o.ram_windows = parse_ram_windows(text).unwrap();
        let blocks = generate_gba(&rom, &dir, &o).unwrap().blocks;
        let lifted = std::fs::read_to_string(dir.join("lifted.rs")).unwrap();
        let hash = fnv1a64(&rom[0x100..0x108]);
        assert!(blocks >= 1, "the RAM block is lifted");
        assert!(
            lifted.contains(&format!(
                "gba::RamWindow {{ start: 0x3000000, len: 0x8, hash: {hash:#x} }}"
            )),
            "{lifted}"
        );
        let chunk = std::fs::read_to_string(dir.join("chunk_000.rs")).unwrap();
        assert!(
            chunk.contains(&format!("(0x3000000,{hash:#x},")),
            "block keyed by the window hash: {chunk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
