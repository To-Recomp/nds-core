//! `nds-lift verify`: end-to-end check of generated code against the interpreter.
//!
//! The ROM is lifted into a scratch cargo project (outside git) together with a harness `main`
//! that boots the machine through `nds::Nds` with the generated provider installed. Every time the
//! core dispatches into a lifted block, the harness
//! 1. snapshots the CPU (`Cpu: Clone`),
//! 2. runs the block on a recording `Mem` wrapper around the real `Bus` (so the game really runs
//!    lifted code), logging every bus access in order,
//! 3. replays the same instructions through the interpreter (`Cpu::step`) on the snapshot, feeding
//!    the recorded read values back and checking that every access (address, size, written value)
//!    matches, and
//! 4. compares all architectural state (r0-r14, pc, CPSR, SPSR, banked registers, halted/crashed).
//! The first divergence is printed with the block's pc, register files and the differing items.
//! Scheduling differences between interpreter and lifted runs cannot cause false positives because
//! each block is checked against the interpreter on identical inputs.

use crate::codegen::RT_SOURCE;
use crate::{gen, rom};
use std::path::PathBuf;
use std::process::Command;

const HARNESS: &str = r#"
use nds::bus::Bus;
use nds::cpu::{Cpu, Mem};
use nds::{BlockFn, CodeProvider, CpuId, Nds};
use std::cell::{Cell, RefCell};

#[derive(Clone, Debug, PartialEq)]
enum Ev {
    R(u8, u32, u32),
    W(u8, u32, u32),
    Itcm(bool, u32),
    Dtcm(bool, u32, u32),
}

/// Recording memory: forwards to the real bus and logs all traffic.
pub struct Shadow {
    bus: *mut Bus,
    log: Vec<Ev>,
    /// Cycles charged by the CPU side only (the bus adds its own, e.g. DMA/cart stalls).
    cycles: u64,
}

macro_rules! bus {
    ($s:expr) => {
        unsafe { &mut *$s.bus }
    };
}

impl Mem for Shadow {
    fn read8(&mut self, id: CpuId, a: u32) -> u8 {
        let v = bus!(self).read8(id, a);
        self.log.push(Ev::R(1, a, v as u32));
        v
    }
    fn read16(&mut self, id: CpuId, a: u32) -> u16 {
        let v = bus!(self).read16(id, a);
        self.log.push(Ev::R(2, a, v as u32));
        v
    }
    fn read32(&mut self, id: CpuId, a: u32) -> u32 {
        let v = bus!(self).read32(id, a);
        self.log.push(Ev::R(4, a, v));
        v
    }
    fn write8(&mut self, id: CpuId, a: u32, v: u8) {
        self.log.push(Ev::W(1, a, v as u32));
        bus!(self).write8(id, a, v)
    }
    fn write16(&mut self, id: CpuId, a: u32, v: u16) {
        self.log.push(Ev::W(2, a, v as u32));
        bus!(self).write16(id, a, v)
    }
    fn write32(&mut self, id: CpuId, a: u32, v: u32) {
        self.log.push(Ev::W(4, a, v));
        bus!(self).write32(id, a, v)
    }
    fn cost(&self, id: CpuId, a: u32, is32: bool) -> u32 {
        unsafe { (*self.bus).access_cost(id, a, is32) }
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
        bus!(self).cycles += n as u64;
    }
    fn set_itcm(&mut self, e: bool, s: u32) {
        self.log.push(Ev::Itcm(e, s));
        bus!(self).set_itcm(e, s)
    }
    fn set_dtcm(&mut self, e: bool, b: u32, s: u32) {
        self.log.push(Ev::Dtcm(e, b, s));
        bus!(self).set_dtcm(e, b, s)
    }
}

/// Interpreter side: replays recorded read values, checks writes.
struct Replay<'a> {
    bus: &'a Bus,
    log: &'a [Ev],
    pos: usize,
    fetch: u32,
    fetch_left: u8,
    err: Option<String>,
    cycles: u64,
    /// `(addr, cost)` of the latest `Mem::cost` query (the interpreter charges a taken branch's target
    /// fetch inside the branch; lifted code charges it at the start of the next block).
    last_cost: std::cell::Cell<(u32, u32)>,
}

impl<'a> Replay<'a> {
    fn rd(&mut self, id: CpuId, a: u32, sz: u8) -> u32 {
        if let Some(Ev::R(s, ea, v)) = self.log.get(self.pos) {
            if *s == sz && *ea == a {
                self.pos += 1;
                return *v;
            }
        }
        // Instruction fetches are not recorded by the lifted code: serve them from memory
        // (at most one word/halfword for ARM, up to two halfwords for a Thumb BL/BLX pair).
        if self.fetch_left > 0 && (sz == 2 || sz == 4) && (a == self.fetch || (sz == 2 && a == self.fetch.wrapping_add(2))) {
            self.fetch_left -= 1;
            let w = self.bus.debug_peek32(id, a & !3);
            return if sz == 2 { (w >> ((a & 2) * 8)) & 0xFFFF } else { w };
        }
        self.err.get_or_insert_with(|| format!("interpreter read{} {:#x}, lifted code did {:?}", sz * 8, a, self.log.get(self.pos)));
        0
    }
    fn wr(&mut self, sz: u8, a: u32, v: u32) {
        match self.log.get(self.pos) {
            Some(Ev::W(s, ea, ev)) if *s == sz && *ea == a && *ev == v => self.pos += 1,
            other => {
                self.err.get_or_insert_with(|| format!("interpreter write{} {:#x} <- {:#x}, lifted code did {:?}", sz * 8, a, v, other));
            }
        }
    }
}

impl<'a> Mem for Replay<'a> {
    fn read8(&mut self, id: CpuId, a: u32) -> u8 {
        self.rd(id, a, 1) as u8
    }
    fn read16(&mut self, id: CpuId, a: u32) -> u16 {
        self.rd(id, a, 2) as u16
    }
    fn read32(&mut self, id: CpuId, a: u32) -> u32 {
        self.rd(id, a, 4)
    }
    fn write8(&mut self, _: CpuId, a: u32, v: u8) {
        self.wr(1, a, v as u32)
    }
    fn write16(&mut self, _: CpuId, a: u32, v: u16) {
        self.wr(2, a, v as u32)
    }
    fn write32(&mut self, _: CpuId, a: u32, v: u32) {
        self.wr(4, a, v)
    }
    fn cost(&self, id: CpuId, a: u32, is32: bool) -> u32 {
        let c = self.bus.access_cost(id, a, is32);
        self.last_cost.set((a, c));
        c
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    fn set_itcm(&mut self, e: bool, s: u32) {
        match self.log.get(self.pos) {
            Some(Ev::Itcm(ee, ss)) if *ee == e && *ss == s => self.pos += 1,
            _ => {
                self.err.get_or_insert_with(|| "unexpected set_itcm".to_string());
            }
        }
    }
    fn set_dtcm(&mut self, e: bool, b: u32, s: u32) {
        match self.log.get(self.pos) {
            Some(Ev::Dtcm(ee, bb, ss)) if *ee == e && *bb == b && *ss == s => self.pos += 1,
            _ => {
                self.err.get_or_insert_with(|| "unexpected set_dtcm".to_string());
            }
        }
    }
}

mod gen {
    #![allow(unused_variables, unused_mut, unused_parens, unused_imports)]
    use nds::cpu::{Cpu, Mem};
    pub type LiftBus = super::Shadow;
    pub type LiftFn = fn(&mut Cpu, &mut LiftBus) -> u32;
    RT_SOURCE_HERE
    include!("gen/chunks.rs");
}

thread_local! {
    static FRAME: Cell<usize> = const { Cell::new(0) };
    static FIRST_BAD: Cell<Option<usize>> = const { Cell::new(None) };
    static CUR: Cell<Option<gen::LiftFn>> = const { Cell::new(None) };
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

#[derive(Default, Debug)]
struct Stats {
    blocks: [u64; 2],
    insns: [u64; 2],
    mismatches: u64,
    dispatches: [u64; 2],
}

fn state(c: &Cpu) -> Vec<(String, u32)> {
    let mut v: Vec<(String, u32)> = (0..15).map(|i| (format!("r{i}"), c.r[i])).collect();
    v.push(("pc".into(), c.pc_state()));
    v.push(("cpsr".into(), c.cpsr));
    v.push(("spsr".into(), c.spsr()));
    for i in 8..15 {
        v.push((format!("usr{i}"), c.user_reg(i)));
    }
    v.push(("halted".into(), c.halted as u32));
    v.push(("crashed".into(), c.crashed as u32));
    v
}

fn trampoline(c: &mut Cpu, bus: &mut Bus) -> u32 {
    let f = CUR.with(|x| x.take()).expect("block function");
    let id = c.id;
    let pre = c.clone();
    let start = c.pc_state();
    let mut sh = Shadow { bus: bus as *mut Bus, log: Vec::new(), cycles: 0 };
    let next = f(c, &mut sh);
    let lifted_cycles = sh.cycles;
    c.set_pc_state(next);
    let log = std::mem::take(&mut sh.log);
    let after_l = state(c);
    // replay through the interpreter
    let mut c2 = pre.clone();
    let mut rp = Replay { bus, log: &log, pos: 0, fetch: 0, fetch_left: 0, err: None, cycles: 0, last_cost: Default::default() };
    let mut steps = 0u32;
    let mut best: Option<Vec<(String, u32)>> = None;
    let mut ok = false;
    let mut last_end = 0u32;
    while steps < 400 {
        rp.fetch = c2.pc();
        last_end = c2.pc() + if c2.cpsr & 0x20 != 0 { 2 } else { 4 };
        rp.fetch_left = if c2.cpsr & 0x20 != 0 { 2 } else { 1 };
        c2.step(&mut rp);
        steps += 1;
        if rp.err.is_some() || c2.crashed {
            break;
        }
        if rp.pos == log.len() && c2.pc_state() == next {
            let s = state(&c2);
            // the interpreter already paid for fetching the branch target; lifted code pays at the next block
            let (la, lc) = rp.last_cost.get();
            let target_fetched = (la ^ next) & !3 == 0 && (next & !1) != last_end;
            let interp_cycles = if target_fetched { rp.cycles - lc as u64 } else { rp.cycles };
            rp.cycles = interp_cycles;
            ok = s == after_l && rp.cycles == lifted_cycles;
            best = Some(s);
            break;
        }
    }
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        s.blocks[id as usize] += 1;
        s.insns[id as usize] += steps as u64;
    });
    if !ok {
        let after_i = best.unwrap_or_else(|| state(&c2));
        let mut m = String::new();
        if let Some(e) = &rp.err {
            m += &format!("  access mismatch: {e}\n");
        }
        if rp.cycles != lifted_cycles {
            m += &format!("  cycles: lifted {} interpreter {}\n", lifted_cycles, rp.cycles);
        }
        if rp.pos != log.len() {
            m += &format!("  replay consumed {} of {} bus events\n", rp.pos, log.len());
        }
        for (a, b) in after_l.iter().zip(after_i.iter()) {
            if a != b {
                m += &format!("  {}: lifted {:#010x} interpreter {:#010x}\n", a.0, a.1, b.1);
            }
        }
        let pre_s = state(&pre);
        let regs: Vec<String> = pre_s.iter().map(|(n, v)| format!("{n}={v:08x}")).collect();
        eprintln!(
            "DIVERGENCE on {:?} block at pc {:#010x} ({} interpreter steps, next {:#x}):\n{}  state before: {}",
            id,
            start,
            steps,
            next,
            m,
            regs.join(" ")
        );
        eprintln!("  bus log: {:x?}", &log[..log.len().min(24)]);
        STATS.with(|s| s.borrow_mut().mismatches += 1);
        if FIRST_BAD.with(|f| f.get()).is_none() {
            FIRST_BAD.with(|f| f.set(Some(FRAME.with(|x| x.get()))));
        }
        eprintln!("  (during frame {})", FRAME.with(|x| x.get()));
        if STATS.with(|s| s.borrow().mismatches) >= 3 {
            eprintln!("verify: FAILED, divergence-free frames before the first divergence: {}", FIRST_BAD.with(|f| f.get()).unwrap());
            std::process::exit(1);
        }
    }
    next
}

struct Prov;
impl CodeProvider for Prov {
    fn find(&self, cpu: CpuId, pc: u32, page_hash: u64) -> Option<BlockFn> {
        let f = gen::lookup(cpu == CpuId::Arm7, pc, page_hash)?;
        CUR.with(|c| c.set(Some(f)));
        Some(trampoline)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rom = std::fs::read(&args[1]).expect("rom");
    let frames: usize = args[2].parse().unwrap();
    let mut nds = Nds::new(rom, None);
    nds.set_code_provider(Box::new(Prov));
    nds.bus.trace = Some(Box::new(|id, _pc, _r, _cpsr| {
        STATS.with(|s| s.borrow_mut().dispatches[id as usize] += 1);
    }));
    let t0 = std::time::Instant::now();
    for f in 0..frames {
        FRAME.with(|x| x.set(f));
        nds.run_frame();
        if f % 30 == 29 {
            let s = STATS.with(|s| format!("{:?}", s.borrow()));
            eprintln!("frame {} ({:.1}s) {}", f + 1, t0.elapsed().as_secs_f64(), s);
        }
    }
    let s = STATS.with(|s| s.borrow().mismatches);
    let st = STATS.with(|s| format!("{:?}", s.borrow()));
    eprintln!("done: {frames} frames, {st}");
    if s != 0 {
        eprintln!("verify: FAILED, divergence-free frames before the first divergence: {}", FIRST_BAD.with(|f| f.get()).unwrap_or(0));
        std::process::exit(1);
    }
    eprintln!("verify: OK, {frames} divergence-free frames; every lifted block execution matched the interpreter (state, bus traffic, cycles)");
}
"#;

pub fn run(
    rom: &rom::Rom,
    rom_path: &str,
    frames: usize,
    opts: &gen::Options,
    work: Option<PathBuf>,
) -> Result<bool, String> {
    let work = work.unwrap_or_else(|| std::env::temp_dir().join("nds-lift-verify"));
    let src = work.join("src");
    std::fs::create_dir_all(src.join("gen")).map_err(|e| e.to_string())?;
    let report = gen::generate(rom, &src.join("gen"), opts).map_err(|e| e.to_string())?;
    print!("{report}");
    let nds_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../nds");
    let nds_path = nds_path.canonicalize().map_err(|e| e.to_string())?;
    std::fs::write(
        work.join("Cargo.toml"),
        format!(
            "[package]\nname = \"nds-lift-verify\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[dependencies]\nnds = {{ path = \"{}\" }}\n\n[profile.release]\nopt-level = 1\ncodegen-units = 16\ndebug = false\n\n[workspace]\n",
            nds_path.display()
        ),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        src.join("main.rs"),
        HARNESS.replace("RT_SOURCE_HERE", RT_SOURCE),
    )
    .map_err(|e| e.to_string())?;
    let status = Command::new("cargo")
        .args(["run", "--release", "--manifest-path"])
        .arg(work.join("Cargo.toml"))
        .arg("--")
        .arg(rom_path)
        .arg(frames.to_string())
        .status()
        .map_err(|e| e.to_string())?;
    Ok(status.success())
}
