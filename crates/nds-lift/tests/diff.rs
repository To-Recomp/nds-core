//! Differential tests: lifted block functions vs the interpreter (`Cpu::step`) on a hashed fake
//! memory, comparing registers, banked registers, CPSR/SPSR, memory traffic and cycle counts.
use nds::cpu::{Cpu, Mem};
use nds::CpuId;
use std::collections::HashMap;

#[derive(Clone, Default)]
pub struct Fake {
    code: HashMap<u32, u16>,
    pub log: Vec<(u8, u32, u32)>,
    pub cycles: u64,
    pub events: Vec<(u8, bool, u32, u32)>,
    salt: u32,
    last_cost: std::cell::Cell<(u32, u32)>,
}

fn mix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

impl Fake {
    fn data8(&self, a: u32) -> u8 {
        (mix(a.wrapping_add(self.salt)) >> 8) as u8
    }
    fn hw(&self, a: u32) -> u16 {
        match self.code.get(&(a & !1)) {
            Some(&v) => v,
            None => self.data8(a & !1) as u16 | (self.data8((a & !1) + 1) as u16) << 8,
        }
    }
}

impl Mem for Fake {
    fn read8(&mut self, _: CpuId, a: u32) -> u8 {
        let h = self.hw(a & !1);
        if a & 1 != 0 {
            (h >> 8) as u8
        } else {
            h as u8
        }
    }
    fn read16(&mut self, _: CpuId, a: u32) -> u16 {
        self.hw(a & !1)
    }
    fn read32(&mut self, _: CpuId, a: u32) -> u32 {
        let a = a & !3;
        self.hw(a) as u32 | (self.hw(a + 2) as u32) << 16
    }
    fn write8(&mut self, _: CpuId, a: u32, v: u8) {
        self.log.push((1, a, v as u32));
    }
    fn write16(&mut self, _: CpuId, a: u32, v: u16) {
        self.log.push((2, a, v as u32));
    }
    fn write32(&mut self, _: CpuId, a: u32, v: u32) {
        self.log.push((4, a, v));
    }
    fn cost(&self, _: CpuId, a: u32, is32: bool) -> u32 {
        // address-dependent non-zero costs so that non-sequential fetch accounting is exercised
        let c = 1 + (mix(a >> 1) % 7) + is32 as u32;
        self.last_cost.set((a, c));
        c
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    fn set_itcm(&mut self, e: bool, s: u32) {
        self.events.push((0, e, s, 0));
    }
    fn set_dtcm(&mut self, e: bool, b: u32, s: u32) {
        self.events.push((1, e, b, s));
    }
}

pub struct Case {
    pub thumb: bool,
    pub v5: bool,
    pub words: &'static [u32],
    pub f: fn(&mut Cpu, &mut Fake) -> u32,
}

include!(concat!(env!("OUT_DIR"), "/diff_cases.rs"));

const ADDR: u32 = 0x0200_0100;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
}

fn setup(case: &Case, rng: &mut Rng) -> (Cpu, Fake) {
    let id = if case.v5 { CpuId::Arm9 } else { CpuId::Arm7 };
    let mut c = Cpu::new(id);
    const MODES: [u32; 7] = [0x10, 0x11, 0x12, 0x13, 0x17, 0x1B, 0x1F];
    for i in 8..15 {
        c.set_user_reg(i, rng.next());
    }
    let mode = MODES[(rng.next() % 7) as usize];
    let flags =
        (rng.next() & 0xF800_0000) | (rng.next() & 0xC0) | if case.thumb { 0x20 } else { 0 };
    c.set_cpsr(flags | mode);
    for i in 0..15 {
        // mix of random values and small/aligned values to exercise address arithmetic
        c.r[i] = match rng.next() % 4 {
            0 => rng.next() & 0xFF,
            1 => 0x0200_0000 + (rng.next() & 0xFFFC),
            _ => rng.next(),
        };
    }
    c.set_spsr(
        (rng.next() & 0xF800_0000)
            | (rng.next() & 0xC0)
            | MODES[(rng.next() % 7) as usize]
            | if rng.next() % 2 == 0 { 0x20 } else { 0 },
    );
    c.r[15] = ADDR;
    let mut f = Fake {
        salt: rng.next(),
        ..Default::default()
    };
    for (i, w) in case.words.iter().enumerate() {
        if case.thumb {
            f.code.insert(ADDR + 2 * i as u32, *w as u16);
        } else {
            f.code.insert(ADDR + 4 * i as u32, *w as u16);
            f.code.insert(ADDR + 4 * i as u32 + 2, (*w >> 16) as u16);
        }
    }
    (c, f)
}

fn state(c: &Cpu) -> Vec<u32> {
    let mut v: Vec<u32> = c.r[..15].to_vec();
    v.push(c.pc_state());
    v.push(c.cpsr);
    v.push(c.spsr());
    for i in 8..15 {
        v.push(c.user_reg(i));
    }
    v.push(c.halted as u32);
    v.push(c.crashed as u32);
    v
}

/// `Ok(true)` = compared, `Ok(false)` = skipped (branch into the middle of the block).
fn run_case(idx: usize, case: &Case, seed: u64) -> Result<bool, String> {
    let mut rng = Rng(seed ^ (idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let (c0, f0) = setup(case, &mut rng);
    let (mut cl, mut fl) = (c0.clone(), f0.clone());
    let next = (case.f)(&mut cl, &mut fl);
    cl.set_pc_state(next);
    let (mut ci, mut fi) = (c0.clone(), f0.clone());
    let mut steps = 0;
    let end = ADDR + case.words.len() as u32 * if case.thumb { 2 } else { 4 };
    if (next & !1) > ADDR && (next & !1) < end {
        // branch into the middle of the block: the interpreter loop could not tell the passes apart
        return Ok(false);
    }
    loop {
        ci.step(&mut fi);
        steps += 1;
        if ci.pc_state() == next || steps >= 40 || ci.crashed || !(ADDR..end).contains(&ci.pc()) {
            break;
        }
    }
    let (sl, si) = (state(&cl), state(&ci));
    let names = [
        "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13",
        "r14", "pc", "cpsr", "spsr", "u8", "u9", "u10", "u11", "u12", "u13", "u14", "halted",
        "crashed",
    ];
    let mut errs = Vec::new();
    for (i, n) in names.iter().enumerate() {
        if sl[i] != si[i] {
            errs.push(format!("{n}: lifted {:#x} interp {:#x}", sl[i], si[i]));
        }
    }
    if fl.log != fi.log {
        errs.push(format!(
            "memory writes: lifted {:x?} interp {:x?}",
            fl.log, fi.log
        ));
    }
    if fl.events != fi.events {
        errs.push("tcm events differ".into());
    }
    // The interpreter pays for fetching a taken branch's target inside the branch; lifted code pays at
    // the start of the next block (the dispatcher resets the sequential-fetch state).
    let (la, lc) = fi.last_cost.get();
    let target_fetched = (la ^ next) & !3 == 0 && (next & !1) != end;
    let icycles = if target_fetched {
        fi.cycles - lc as u64
    } else {
        fi.cycles
    };
    if fl.cycles != icycles {
        errs.push(format!(
            "cycles: lifted {} interp {} (adjusted {})",
            fl.cycles, fi.cycles, icycles
        ));
    }
    if errs.is_empty() {
        Ok(true)
    } else {
        Err(format!(
            "case {idx} ({} v5={}) words {:x?} next {:#x}, {} interp steps:\n  {}\n  initial r: {:x?} cpsr {:#x}",
            if case.thumb { "thumb" } else { "arm" },
            case.v5,
            case.words,
            next,
            steps,
            errs.join("\n  "),
            &c0.r,
            c0.cpsr
        ))
    }
}

#[test]
fn lifted_blocks_match_interpreter() {
    let cases = cases();
    assert!(
        cases.len() > 15000,
        "corpus unexpectedly small: {}",
        cases.len()
    );
    let mut failures = Vec::new();
    let (mut compared, mut skipped) = (0usize, 0usize);
    for round in 0..3u64 {
        for (i, c) in cases.iter().enumerate() {
            match run_case(i, c, 0xC0FFEE + round) {
                Ok(true) => compared += 1,
                Ok(false) => skipped += 1,
                Err(e) => failures.push(e),
            }
        }
    }
    assert!(
        compared > 10 * skipped,
        "too many skipped cases: {compared} compared, {skipped} skipped"
    );
    if !failures.is_empty() {
        let n = failures.len();
        panic!(
            "{n} divergences, first {}:\n{}",
            failures.len().min(8),
            failures
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n\n")
        );
    }
}
