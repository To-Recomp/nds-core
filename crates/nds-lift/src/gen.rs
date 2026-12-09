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
}

impl Default for Options {
    fn default() -> Self {
        Options { max_blocks: None, heuristics: true, blocks_per_file: 600, overlays: true, arm7: true }
    }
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
}

impl Src {
    fn page_hash(&self, page: u32) -> u64 {
        let mut buf = [0u8; PAGE as usize];
        let off = page.wrapping_sub(self.base) as usize;
        if off < self.code.len() {
            let n = (self.code.len() - off).min(PAGE as usize);
            buf[..n].copy_from_slice(&self.code[off..off + n]);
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
    });
    if opts.arm7 {
        v.push(Src {
            cpu7: true,
            name: "arm7".into(),
            base: rom.arm7.ram_addr,
            code: rom.arm7.data.clone(),
            bss: 0,
            entries: vec![rom.arm7.entry],
            spec_entries: vec![],
            alt_pages: vec![],
        });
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
            if matches!(w >> 24, 2) || (w >> 20) == 0x037 {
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
        let img = Image { name: s.name.clone(), base: s.base, data: s.code.clone(), v5: !s.cpu7 };
        // Only the pointers into this image's range are useful as extra candidates.
        let (lo, hi) = (s.base, s.base.wrapping_add(s.code.len() as u32));
        let extra: Vec<u32> = if opts.heuristics {
            let list = &ptrs[s.cpu7 as usize];
            let a = list.partition_point(|&w| (w & !1) < lo);
            list[a..].iter().copied().take_while(|&w| (w & !1) < hi).collect()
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
            if page < s.base {
                continue;
            }
            let hash = *hashes.entry(page).or_insert_with(|| s.page_hash(page));
            if !seen.insert((s.cpu7, b.pc, hash)) {
                continue;
            }
            let alt_hash = s.alt_pages.iter().find(|(p, _)| *p == page).map(|(_, h)| *h);
            ir.blocks_emitted += 1;
            ir.lifted_bytes += b.bytes() as usize;
            items.push(Item { cpu7: s.cpu7, spec: b, hash, alt_hash });
        }
        ir.discover_ms = t0.elapsed().as_millis();
        report.insns += ir.arm_insns + ir.thumb_insns;
        report.lifted_bytes += ir.lifted_bytes;
        report.image_bytes += ir.size;
        report.images.push(ir);
    }
    items
}

/// Generate all files. Returns the report.
pub fn generate(rom: &Rom, out_dir: &Path, opts: &Options) -> io::Result<Report> {
    std::fs::create_dir_all(out_dir)?;
    let mut report = Report::default();
    let t0 = Instant::now();
    let srcs = sources(rom, opts);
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
        t.push(Entry { pc: it.spec.pc, hash: it.hash, func: fi });
        if let Some(h) = it.alt_hash {
            if h != it.hash {
                t.push(Entry { pc: it.spec.pc, hash: h, func: fi });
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
            let blk = Block { insns: &it.spec.insns, next: it.spec.next };
            s.push_str(&emit_block(&format!("b{fi}"), &blk, !it.cpu7));
        }
        let _ = write!(s, "pub static T: [(u32,u64,LiftFn);{}] = [\n", table.len());
        for en in table {
            let owner = chunk_of_func[en.func];
            if owner == ci {
                let _ = writeln!(s, "({:#x},{:#x},b{}::<LiftBus> as LiftFn),", en.pc, en.hash, en.func);
            } else {
                let _ = writeln!(s, "({:#x},{:#x},super::chunk_{:03}::b{}::<LiftBus> as LiftFn),", en.pc, en.hash, owner, en.func);
            }
        }
        s.push_str("];\n");
        total_src += s.len();
        std::fs::write(out_dir.join(format!("chunk_{ci:03}.rs")), &s)?;
        let first = &table[0];
        firsts[*cpu7 as usize].push(format!("({:#x},{:#x},&chunk_{ci:03}::T)", first.pc, first.hash));
        let _ = writeln!(
            root,
            "#[allow(unused_variables, unused_mut, unused_parens, unused_imports, clippy::all)]\nmod chunk_{ci:03} {{ include!(\"chunk_{ci:03}.rs\"); }}"
        );
    }
    root.push_str("type Chunk = &'static [(u32, u64, LiftFn)];\n");
    for (n, name) in [(0usize, "ARM9"), (1, "ARM7")] {
        let _ = writeln!(root, "static {name}: [(u32, u64, Chunk); {}] = [", firsts[n].len());
        for f in &firsts[n] {
            let _ = writeln!(root, "{f},");
        }
        root.push_str("];\n");
    }
    root.push_str(
        "
/// Block lookup by `(pc, page_hash)`; `pc` has bit0 = Thumb.
pub fn lookup(arm7: bool, pc: u32, page_hash: u64) -> Option<LiftFn> {
    let chunks: &[(u32, u64, Chunk)] = if arm7 { &ARM7 } else { &ARM9 };
    let key = (pc, page_hash);
    let ci = chunks.partition_point(|c| (c.0, c.1) <= key);
    if ci == 0 {
        return None;
    }
    let t = chunks[ci - 1].2;
    match t.binary_search_by(|e| (e.0, e.1).cmp(&key)) {
        Ok(i) => Some(t[i].2),
        Err(_) => None,
    }
}
",
    );
    std::fs::write(out_dir.join("chunks.rs"), &root)?;
    let mut top = String::new();
    top.push_str("// @generated by nds-lift from copyrighted ROM data: never commit.\n");
    top.push_str("#[allow(unused_imports)]\nuse nds::cpu::{Cpu, Mem};\n");
    top.push_str("type LiftBus = nds::bus::Bus;\ntype LiftFn = nds::BlockFn;\n");
    top.push_str(RT_SOURCE);
    top.push_str("include!(\"chunks.rs\");\n");
    top.push_str(
        "
/// Statically recompiled code. Lookup key is `(pc, page_hash)`; `pc` has bit0 = Thumb.
#[derive(Default, Clone, Copy)]
pub struct Lifted;

impl nds::CodeProvider for Lifted {
    fn find(&self, cpu: nds::CpuId, pc: u32, page_hash: u64) -> Option<nds::BlockFn> {
        lookup(cpu == nds::CpuId::Arm7, pc, page_hash)
    }
}
",
    );
    std::fs::write(out_dir.join("lifted.rs"), &top)?;
    report.files = chunks.len() + 2;
    report.source_bytes = total_src + root.len() + top.len();
    report.emit_secs = t1.elapsed().as_secs_f64();
    Ok(report)
}
