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
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
}

const ADDR: u32 = 0x0200_0100;

/// Hand-assembled sequences (ARM words / Thumb halfwords) with known-meaningful semantics.
const HAND_ARM: &[&[u32]] = &[
    &[0xE0910002, 0xE0A43005, 0x13A06001, 0xE2577001, 0x1AFFFFFD], // ADDS/ADC/MOVNE/SUBS/BNE
    &[0xE0A10392, 0xE0C54796, 0xE0000291, 0xE0203291],             // UMLAL SMULL MUL MLA
    &[0xE16F0F11, 0xE1042053, 0xE1003281, 0xE12FFF13],             // CLZ QADD SMLABB BX
    &[0xE92D4FF0, 0xE24DD010, 0xE28DD010, 0xE8BD8FF0], // STMDB sp! / SUB sp / ADD sp / LDMIA sp!,{pc}
    &[
        0xE5B10004, 0xE4C32001, 0xE1D540B2, 0xE19760D8, 0xE1C420D0, 0xE1C420F0,
    ], // LDR! STRB post LDRH LDRSB LDRD STRD
    &[0xE1020091, 0xE10F0000, 0xE128F001, 0xE12FFF33], // SWP MRS MSR BLX reg
    &[
        0xE1A00211, 0xE1B001E1, 0xE1B00061, 0xE3500005, 0xE1310002, 0xE3F030FF, 0xEB000010,
    ], // shifts RRX CMP TEQ MVNS BL
    &[0xE3A00000, 0xE2800001, 0xE3500010, 0x1AFFFFFC, 0xEA000001], // counted loop with taken/untaken branch
    &[0xFA000010],                                                 // BLX imm
];
const HAND_THUMB: &[&[u32]] = &[
    &[
        0x2005, 0x1CC1, 0x008A, 0x1053, 0x1840, 0x1A40, 0x280A, 0xD002,
    ], // MOVS ADDS LSLS ASRS ADD SUB CMP BEQ
    &[
        0x4802, 0x6051, 0x7863, 0x8875, 0x9801, 0x9002, 0xB510, 0xB082, 0xB004, 0xBD10,
    ], // LDR pc STR LDRB LDRH sp PUSH SUB/ADD sp POP{pc}
    &[
        0xC806, 0xC303, 0x4348, 0x4248, 0x4148, 0x4188, 0x43C8, 0x4308, 0x4008, 0x4048,
    ], // LDMIA STMIA MUL NEG ADC SBC MVN ORR AND EOR
    &[
        0x4088, 0x40C8, 0x4108, 0x41C8, 0x4208, 0x42C8, 0x4680, 0x4440, 0xA001, 0xA802, 0x4708,
    ], // reg shifts TST CMN hi-reg ADR BX
    &[0x2000, 0x3001, 0x2810, 0xD1FC, 0xE002], // counted loop
    &[0xF000, 0xF802],                         // BL
    &[0xF000, 0xE802],                         // BLX imm
    &[0x4788],                                 // BLX reg
];

fn arm_word(r: &mut Rng) -> u32 {
    let mut w = r.next();
    match r.next() % 8 {
        0 => w = (w & 0x0FFF_FFFF) | 0xE000_0000,
        1 | 2 | 3 => {
            w = (w & 0x0FFF_FFFF)
                | 0xE000_0000
                | if r.next() % 4 == 0 {
                    r.next() & 0xF000_0000
                } else {
                    0
                }
        }
        4 => w = (w & 0xF1FF_FF6F) | 0x0000_0090 | (r.next() & 0x20), // multiplies / halfword / swp space
        5 => w = (w & 0xF1FF_FFFF) | 0x0100_0000 | 0xE000_0000,       // misc space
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
    for &(thumb, v5, singles, seqs) in &[
        (false, true, 5000usize, 1500usize),
        (false, false, 3000, 800),
        (true, true, 4000, 1200),
        (true, false, 2500, 600),
    ] {
        for k in 0..singles + seqs {
            let len = if k < singles {
                1
            } else {
                2 + (rng.next() % 6) as usize
            };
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
                        let suf = if v5 && rng.next() % 3 == 0 {
                            0xE800
                        } else {
                            0xF800
                        } | (rng.next() & 0x7FF) & !(if v5 { 0 } else { 0 });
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
            let blk = codegen::Block {
                insns: &insns,
                next,
            };
            src.push_str(&codegen::emit_block(
                &format!("c{n}"),
                &blk,
                v5,
                false,
                false,
            ));
            let ws: Vec<String> = words.iter().map(|w| format!("{w:#x}")).collect();
            let _ = writeln!(
                table,
                "Case {{ thumb: {thumb}, v5: {v5}, words: &[{}], f: c{n}::<Fake> }},",
                ws.join(",")
            );
            n += 1;
        }
    }
    for &(thumb, v5) in &[(false, true), (false, false), (true, true), (true, false)] {
        let list = if thumb { HAND_THUMB } else { HAND_ARM };
        for words in list {
            let mut insns = Vec::new();
            let mut a = ADDR;
            let mut i = 0;
            let mut ended = false;
            while i < words.len() && !ended {
                let ins = if thumb {
                    let w = words[i] as u16 as u32;
                    if w >> 11 == 0x1E && i + 1 < words.len() {
                        i += 2;
                        decode_thumb(w, a, v5, Some(words[i - 1]))
                    } else {
                        i += 1;
                        decode_thumb(w, a, v5, None)
                    }
                } else {
                    i += 1;
                    decode_arm(words[i - 1], a, v5)
                };
                a += ins.size;
                ended = ins.is_term() && ins.always();
                insns.push(ins);
            }
            let next = a | thumb as u32;
            let blk = codegen::Block {
                insns: &insns,
                next,
            };
            src.push_str(&codegen::emit_block(
                &format!("c{n}"),
                &blk,
                v5,
                false,
                false,
            ));
            let ws: Vec<String> = words.iter().map(|w| format!("{w:#x}")).collect();
            let _ = writeln!(
                table,
                "Case {{ thumb: {thumb}, v5: {v5}, words: &[{}], f: c{n}::<Fake> }},",
                ws.join(",")
            );
            n += 1;
        }
    }
    let _ = writeln!(src, "pub fn cases() -> Vec<Case> {{ vec![\n{table}] }}");
    std::fs::write(std::path::Path::new(&out).join("diff_cases.rs"), src).unwrap();
}
