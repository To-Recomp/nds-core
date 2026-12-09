//! Generates the differential test corpus (hand-free: pseudo-random ARM/Thumb instruction words and
//! short sequences) as lifted block functions, included by `tests/diff.rs`.
//! The generated file contains no ROM-derived data.
#![allow(dead_code)]
#[path = "src/codegen.rs"]
mod codegen;
#[path = "src/decode.rs"]
mod decode;

use decode::*;
use std::fmt::Write;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
}

const ADDR: u32 = 0x0200_0100;

fn arm_word(r: &mut Rng) -> u32 {
    let mut w = r.next();
    match r.next() % 8 {
        0 => w = (w & 0x0FFF_FFFF) | 0xE000_0000,
        1 | 2 | 3 => w = (w & 0x0FFF_FFFF) | 0xE000_0000 | if r.next() % 4 == 0 { r.next() & 0xF000_0000 } else { 0 },
        4 => w = (w & 0xF1FF_FF6F) | 0x0000_0090 | (r.next() & 0x20), // multiplies / halfword / swp space
        5 => w = (w & 0xF1FF_FFFF) | 0x0100_0000 | 0xE000_0000, // misc space
        _ => {}
    }
    // keep SWI out of the random corpus (HLE BIOS routines touch memory in bulk)
    if (w >> 24) & 0xF == 0xF && w >> 28 != 0xF {
        w &= !0x0100_0000;
    }
    w
}

/// Encodings whose destination register is r15 outside the branch-style instruction classes
/// (unpredictable on hardware; the interpreter turns them into jumps the block ABI cannot express).
fn writes_pc_oddly(w: u32, v5: bool) -> bool {
    let op = arm_op(w, v5);
    let (rd, rdh, rn) = ((w >> 12) & 0xF, (w >> 16) & 0xF, (w >> 16) & 0xF);
    match op {
        ArmOp::Mul => rdh == 15,
        ArmOp::MulLong => rd == 15 || rdh == 15,
        ArmOp::Swp | ArmOp::Clz | ArmOp::Qop | ArmOp::Mrs => rd == 15,
        ArmOp::Smul => rdh == 15 || (rn == 15 && (w >> 21) & 3 == 2),
        _ => false,
    }
}

fn thumb_word(r: &mut Rng) -> u32 {
    let w = r.next() & 0xFFFF;
    if w >> 8 == 0xDF {
        return w & !0x0100;
    }
    w
}

fn main() {
    println!("cargo:rerun-if-changed=src/codegen.rs");
    println!("cargo:rerun-if-changed=src/decode.rs");
    let out = std::env::var("OUT_DIR").unwrap();
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut src = String::new();
    src.push_str(codegen::RT_SOURCE);
    let mut table = String::new();
    let mut n = 0usize;
    // (thumb, v5, count, seq_count)
    for &(thumb, v5, singles, seqs) in &[(false, true, 5000usize, 1500usize), (false, false, 3000, 800), (true, true, 4000, 1200), (true, false, 2500, 600)] {
        for k in 0..singles + seqs {
            let len = if k < singles { 1 } else { 2 + (rng.next() % 6) as usize };
            let mut insns: Vec<Insn> = Vec::new();
            let mut words: Vec<u32> = Vec::new(); // halfwords for Thumb, words for ARM
            let mut a = ADDR;
            let mut ended = false;
            while insns.len() < len && !ended {
                if thumb {
                    let mut w = thumb_word(&mut rng);
                    if k >= singles && rng.next() % 10 == 0 {
                        // BL pair
                        let pre = 0xF000 | (rng.next() & 0x7FF);
                        let suf = if v5 && rng.next() % 3 == 0 { 0xE800 } else { 0xF800 } | (rng.next() & 0x7FF) & !(if v5 { 0 } else { 0 });
                        words.push(pre);
                        words.push(suf & !if suf >> 11 == 0x1D { 1 } else { 0 });
                        let i = decode_thumb(pre, a, v5, Some(*words.last().unwrap()));
                        a += i.size;
                        ended = i.is_term() && i.always();
                        insns.push(i);
                        continue;
                    }
                    if w >> 11 == 0x1E && k < singles {
                        w = 0xF000 | (w & 0x7FF);
                    }
                    words.push(w);
                    let i = decode_thumb(w, a, v5, None);
                    a += i.size;
                    ended = i.is_term() && i.always();
                    insns.push(i);
                } else {
                    let mut w = arm_word(&mut rng);
                    while weird_wb(w) || writes_pc_oddly(w, v5) {
                        w = arm_word(&mut rng);
                    }
                    words.push(w);
                    let i = decode_arm(w, a, v5);
                    a += 4;
                    ended = i.is_term() && i.always();
                    insns.push(i);
                }
            }
            let next = a | thumb as u32;
            let blk = codegen::Block { insns: &insns, next };
            src.push_str(&codegen::emit_block(&format!("c{n}"), &blk, v5));
            let ws: Vec<String> = words.iter().map(|w| format!("{w:#x}")).collect();
            let _ = writeln!(table, "Case {{ thumb: {thumb}, v5: {v5}, words: &[{}], f: c{n}::<Fake> }},", ws.join(","));
            n += 1;
        }
    }
    let _ = writeln!(src, "pub fn cases() -> Vec<Case> {{ vec![\n{table}] }}");
    std::fs::write(std::path::Path::new(&out).join("diff_cases.rs"), src).unwrap();
}
