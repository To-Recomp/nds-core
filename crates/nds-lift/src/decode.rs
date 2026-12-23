//! Instruction classification shared by discovery and code generation.
//!
//! The dispatch mirrors the interpreter (`nds::cpu::{arm,thumb}`) exactly; operand fields are
//! re-extracted from the raw word by whoever needs them.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmOp {
    Undef,
    /// Unconditional-space encoding on ARMv4: only costs a cycle.
    Nop,
    Pld,
    BlxImm,
    Branch,
    Swi,
    Cp15,
    Data,
    Mul,
    MulLong,
    Swp,
    Half,
    MsrImm,
    Mrs,
    MsrReg,
    Bx,
    Blx,
    Clz,
    Qop,
    Smul,
    Single,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbOp {
    Undef,
    Shift,
    AddSub,
    Imm8,
    Alu,
    HiReg,
    LdrPc,
    LsReg,
    LsImm,
    StrH,
    LdrH,
    StrSp,
    LdrSp,
    AddPc,
    AddSp,
    SpAdj,
    PushPop,
    LdmStm,
    BCond,
    Swi,
    B,
    BlxSuffix,
    BlPrefix,
    BlSuffix,
    /// BL prefix immediately followed by a BL/BLX suffix in the same page (4 bytes).
    BlFused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    A(ArmOp),
    T(ThumbOp),
}

/// Control-flow behaviour of one instruction (ignoring its condition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Continues with the next instruction.
    Seq,
    /// Direct jump; target carries the Thumb bit in bit 0.
    Jump(u32),
    /// Direct call (BL/BLX imm); returns to the next instruction.
    Call(u32),
    /// pc written from data (BX, LDR pc, MOV pc, POP pc...). No known successor.
    Indirect,
    /// BLX register / Thumb BL suffix without prefix: calls an unknown target, returns to next.
    IndirectCall,
    /// SWI: ends the block, continues at next.
    Swi,
    /// Undefined / faulting encoding: ends the block, no successors.
    Stop,
    /// `ADD pc, pc, Rm, LSL #n` or `LDR pc, [pc, Rm, LSL #2]`: jump table directly behind the insn.
    Table,
}

#[derive(Clone, Copy, Debug)]
pub struct Insn {
    pub addr: u32,
    pub raw: u32,
    /// For `BlFused`: the BL/BLX suffix halfword.
    pub raw2: u32,
    pub size: u32,
    pub thumb: bool,
    /// ARM condition (0xE = always). Thumb conditional branches carry their condition too.
    pub cond: u32,
    pub op: Op,
    pub flow: Flow,
    /// Word address of a PC-relative literal read by this instruction (pool word).
    pub lit: Option<u32>,
    /// Block must end after this instruction even though flow is `Seq` (CP15 writes).
    pub barrier: bool,
}

impl Insn {
    /// Ends straight-line execution (possibly only on one path when conditional).
    pub fn is_term(&self) -> bool {
        self.flow != Flow::Seq || self.barrier
    }
    pub fn always(&self) -> bool {
        self.cond == 0xE
    }
}

pub fn arm_op(raw: u32, v5: bool) -> ArmOp {
    let c = raw >> 28;
    if c == 0xF {
        return if !v5 {
            ArmOp::Nop
        } else if (raw >> 25) & 7 == 5 {
            ArmOp::BlxImm
        } else if raw & 0x0D70_F000 == 0x0550_F000 {
            ArmOp::Pld
        } else {
            ArmOp::Undef
        };
    }
    match (raw >> 25) & 7 {
        0 | 1 => {
            if raw & 0x0E00_0090 == 0x90 {
                if raw & 0x60 == 0 {
                    match (raw >> 21) & 0xF {
                        0 | 1 => ArmOp::Mul,
                        4..=7 => ArmOp::MulLong,
                        8 | 10 if raw & 0x0F00 == 0 => ArmOp::Swp,
                        _ => ArmOp::Undef,
                    }
                } else {
                    let load = raw & (1 << 20) != 0;
                    let sh = (raw >> 5) & 3;
                    if !load && sh >= 2 && !v5 {
                        ArmOp::Undef
                    } else {
                        ArmOp::Half
                    }
                }
            } else if raw & 0x0190_0000 == 0x0100_0000 {
                if raw & (1 << 25) != 0 {
                    if raw & 0x0FB0_0000 == 0x0320_0000 {
                        ArmOp::MsrImm
                    } else {
                        ArmOp::Undef
                    }
                } else {
                    match (raw >> 4) & 0xF {
                        0 => {
                            if raw & (1 << 21) == 0 {
                                ArmOp::Mrs
                            } else {
                                ArmOp::MsrReg
                            }
                        }
                        1 => match (raw >> 21) & 3 {
                            1 => ArmOp::Bx,
                            3 if v5 => ArmOp::Clz,
                            _ => ArmOp::Undef,
                        },
                        3 if v5 && (raw >> 21) & 3 == 1 => ArmOp::Blx,
                        5 if v5 => ArmOp::Qop,
                        8 | 10 | 12 | 14 if v5 => ArmOp::Smul,
                        _ => ArmOp::Undef,
                    }
                }
            } else {
                ArmOp::Data
            }
        }
        2 => ArmOp::Single,
        3 => {
            if raw & 0x10 != 0 {
                ArmOp::Undef
            } else {
                ArmOp::Single
            }
        }
        4 => ArmOp::Block,
        5 => ArmOp::Branch,
        6 => ArmOp::Undef,
        _ => {
            if raw & (1 << 24) != 0 {
                ArmOp::Swi
            } else if v5 && raw & 0x0F00 == 0x0F00 && raw & 0x10 != 0 {
                ArmOp::Cp15
            } else {
                ArmOp::Undef
            }
        }
    }
}

pub fn thumb_op(i: u32, v5: bool) -> ThumbOp {
    match i >> 11 {
        0..=2 => ThumbOp::Shift,
        3 => ThumbOp::AddSub,
        4..=7 => ThumbOp::Imm8,
        8 => {
            if i & 0x400 == 0 {
                ThumbOp::Alu
            } else if (i >> 8) & 3 == 3 && i & 0x80 != 0 && !v5 {
                ThumbOp::Undef
            } else {
                ThumbOp::HiReg
            }
        }
        9 => ThumbOp::LdrPc,
        10 | 11 => ThumbOp::LsReg,
        12..=15 => ThumbOp::LsImm,
        16 => ThumbOp::StrH,
        17 => ThumbOp::LdrH,
        18 => ThumbOp::StrSp,
        19 => ThumbOp::LdrSp,
        20 => ThumbOp::AddPc,
        21 => ThumbOp::AddSp,
        22 => {
            if i & 0x0F00 == 0 {
                ThumbOp::SpAdj
            } else if i & 0x0600 == 0x0400 {
                ThumbOp::PushPop
            } else {
                ThumbOp::Undef
            }
        }
        23 => {
            if i & 0x0600 == 0x0400 {
                ThumbOp::PushPop
            } else {
                ThumbOp::Undef
            }
        }
        24 | 25 => ThumbOp::LdmStm,
        26 | 27 => match (i >> 8) & 0xF {
            0xF => ThumbOp::Swi,
            0xE => ThumbOp::Undef,
            _ => ThumbOp::BCond,
        },
        28 => ThumbOp::B,
        29 => {
            if !v5 || i & 1 != 0 {
                ThumbOp::Undef
            } else {
                ThumbOp::BlxSuffix
            }
        }
        30 => ThumbOp::BlPrefix,
        _ => ThumbOp::BlSuffix,
    }
}

/// Single/halfword/block transfers whose base register is r15 and that write back: unpredictable on
/// hardware, and the generated code defers them to the interpreter (`Cpu::step`).
pub fn weird_wb(raw: u32) -> bool {
    let rn = (raw >> 16) & 0xF;
    if rn != 15 {
        return false;
    }
    match (raw >> 25) & 7 {
        4 => raw & (1 << 21) != 0,
        _ => raw & (1 << 24) == 0 || raw & (1 << 21) != 0,
    }
}

/// Decode the ARM word at `addr`.
pub fn decode_arm(raw: u32, addr: u32, v5: bool) -> Insn {
    let op = arm_op(raw, v5);
    let mut cond = raw >> 28;
    let mut flow = Flow::Seq;
    let mut lit = None;
    let mut barrier = false;
    let rd = (raw >> 12) & 0xF;
    let rn = (raw >> 16) & 0xF;
    match op {
        ArmOp::Undef => {
            flow = Flow::Stop;
            if cond == 0xF {
                cond = 0xE;
            }
        }
        ArmOp::Nop => cond = 0xE,
        ArmOp::Pld => cond = 0xE,
        ArmOp::BlxImm => {
            cond = 0xE;
            let off = (((raw << 8) as i32) >> 6) as u32;
            let h = (raw >> 23) & 2;
            flow = Flow::Call(addr.wrapping_add(8).wrapping_add(off).wrapping_add(h) | 1);
        }
        ArmOp::Branch => {
            let off = (((raw << 8) as i32) >> 6) as u32;
            let t = addr.wrapping_add(8).wrapping_add(off);
            flow = if raw & (1 << 24) != 0 {
                Flow::Call(t)
            } else {
                Flow::Jump(t)
            };
        }
        ArmOp::Swi => flow = Flow::Swi,
        ArmOp::Cp15 => barrier = raw & (1 << 20) == 0,
        ArmOp::Data => {
            let opc = (raw >> 21) & 0xF;
            if rd == 15 && !(8..=11).contains(&opc) {
                let imm = raw & (1 << 25) != 0;
                let regshift = !imm && raw & 0x10 != 0;
                flow = if opc == 4 && rn == 15 && !imm && !regshift && raw & 0xFF0 == 0x100 {
                    Flow::Table
                } else {
                    Flow::Indirect
                };
            }
        }
        ArmOp::Half => {
            let load = raw & (1 << 20) != 0;
            let sh = (raw >> 5) & 3;
            if (load && rd == 15) || weird_wb(raw) {
                flow = Flow::Indirect;
            } else if !load && sh >= 2 && (rd & 1 != 0 || rd == 14) {
                // LDRD/STRD with an invalid register pair: undefined after the base writeback
                flow = Flow::Stop;
            }
        }
        ArmOp::Single => {
            let load = raw & (1 << 20) != 0;
            let pre = raw & (1 << 24) != 0;
            let up = raw & (1 << 23) != 0;
            let wb = raw & (1 << 21) != 0;
            if load && rn == 15 && raw & (1 << 25) == 0 && pre && !wb {
                let off = raw & 0xFFF;
                let a = addr.wrapping_add(8);
                lit = Some(
                    if up {
                        a.wrapping_add(off)
                    } else {
                        a.wrapping_sub(off)
                    } & !3,
                );
            }
            if load && rd == 15 {
                flow = if rn == 15 && raw & (1 << 25) != 0 && pre && up && raw & 0xFF0 == 0x100 {
                    Flow::Table
                } else {
                    Flow::Indirect
                };
            }
            if weird_wb(raw) {
                flow = Flow::Indirect;
            }
        }
        ArmOp::Block => {
            let load = raw & (1 << 20) != 0;
            let list = raw & 0xFFFF;
            if (load && (list & 0x8000 != 0 || (list == 0 && !v5))) || weird_wb(raw) {
                flow = Flow::Indirect;
            }
        }
        ArmOp::Bx => flow = Flow::Indirect,
        ArmOp::Blx => flow = Flow::IndirectCall,
        _ => {}
    }
    Insn {
        addr,
        raw,
        raw2: 0,
        size: 4,
        thumb: false,
        cond,
        op: Op::A(op),
        flow,
        lit,
        barrier,
    }
}

/// Decode the Thumb halfword at `addr`; `next` is the following halfword if it is in the same page.
pub fn decode_thumb(i: u32, addr: u32, v5: bool, next: Option<u32>) -> Insn {
    let mut op = thumb_op(i, v5);
    let mut cond = 0xE;
    let mut flow = Flow::Seq;
    let mut lit = None;
    let mut size = 2;
    let mut raw2 = 0;
    match op {
        ThumbOp::Undef => flow = Flow::Stop,
        ThumbOp::HiReg => {
            let rd = ((i >> 4) & 8) | (i & 7);
            match (i >> 8) & 3 {
                0 | 2 => {
                    if rd == 15 {
                        flow = Flow::Indirect;
                    }
                }
                3 => {
                    flow = if i & 0x80 != 0 {
                        Flow::IndirectCall
                    } else {
                        Flow::Indirect
                    }
                }
                _ => {}
            }
        }
        ThumbOp::LdrPc => lit = Some((addr.wrapping_add(4) & !3).wrapping_add((i & 0xFF) << 2)),
        ThumbOp::PushPop => {
            if i & 0x0800 != 0 && i & 0x100 != 0 {
                flow = Flow::Indirect;
            }
        }
        ThumbOp::LdmStm => {
            if i & 0x0800 != 0 && i & 0xFF == 0 && !v5 {
                flow = Flow::Indirect;
            }
        }
        ThumbOp::BCond => {
            cond = (i >> 8) & 0xF;
            let off = (((i << 24) as i32) >> 23) as u32;
            flow = Flow::Jump(addr.wrapping_add(4).wrapping_add(off) | 1);
        }
        ThumbOp::B => {
            let off = (((i << 21) as i32) >> 20) as u32;
            flow = Flow::Jump(addr.wrapping_add(4).wrapping_add(off) | 1);
        }
        ThumbOp::Swi => flow = Flow::Swi,
        ThumbOp::BlxSuffix => flow = Flow::IndirectCall,
        ThumbOp::BlSuffix => flow = Flow::IndirectCall,
        ThumbOp::BlPrefix => {
            if let Some(s) = next {
                let st = thumb_op(s, v5);
                if st == ThumbOp::BlSuffix || (st == ThumbOp::BlxSuffix) {
                    let off = (((i << 21) as i32) >> 9) as u32;
                    let base = addr.wrapping_add(4).wrapping_add(off);
                    let t = base.wrapping_add((s & 0x7FF) << 1);
                    op = ThumbOp::BlFused;
                    size = 4;
                    raw2 = s;
                    flow = Flow::Call(if st == ThumbOp::BlSuffix {
                        t | 1
                    } else {
                        t & !3
                    });
                }
            }
        }
        _ => {}
    }
    Insn {
        addr,
        raw: i,
        raw2,
        size,
        thumb: true,
        cond,
        op: Op::T(op),
        flow,
        lit,
        barrier: false,
    }
}

/// Convenience for tests and tools: decode from a byte slice view.
pub fn decode_at(
    read16: impl Fn(u32) -> Option<u16>,
    addr: u32,
    thumb: bool,
    v5: bool,
) -> Option<Insn> {
    if thumb {
        let i = read16(addr)? as u32;
        let next = if (addr & 0xFFF) < 0xFFE {
            read16(addr + 2).map(|x| x as u32)
        } else {
            None
        };
        Some(decode_thumb(i, addr, v5, next))
    } else {
        let lo = read16(addr)? as u32;
        let hi = read16(addr + 2)? as u32;
        Some(decode_arm(lo | hi << 16, addr, v5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_branch_targets() {
        // b . (0xEAFFFFFE) at 0x1000 -> 0x1000
        let i = decode_arm(0xEAFF_FFFE, 0x1000, true);
        assert_eq!(i.flow, Flow::Jump(0x1000));
        // bl +0 at 0x2000 -> 0x2008
        let i = decode_arm(0xEB00_0000, 0x2000, false);
        assert_eq!(i.flow, Flow::Call(0x2008));
        // blx imm with H bit: +2
        let i = decode_arm(0xFB00_0000, 0x2000, true);
        assert_eq!(i.flow, Flow::Call(0x200A | 1));
        assert_eq!(decode_arm(0xFB00_0000, 0x2000, false).op, Op::A(ArmOp::Nop));
    }

    #[test]
    fn arm_returns_and_loads() {
        assert_eq!(decode_arm(0xE12F_FF1E, 0, true).flow, Flow::Indirect); // bx lr
        assert_eq!(decode_arm(0xE1A0_F00E, 0, true).flow, Flow::Indirect); // mov pc, lr
        assert_eq!(decode_arm(0xE8BD_8010, 0, true).flow, Flow::Indirect); // ldmfd sp!, {r4, pc}
        assert_eq!(decode_arm(0xE8BD_4010, 0, true).flow, Flow::Seq); // ldmfd sp!, {r4, lr}
        let i = decode_arm(0xE59F_0010, 0x100, true); // ldr r0, [pc, #0x10]
        assert_eq!(i.lit, Some(0x100 + 8 + 0x10));
        assert_eq!(decode_arm(0xE79F_F100, 0x100, true).flow, Flow::Table); // ldr pc, [pc, r0, lsl #2]
        assert_eq!(decode_arm(0xE08F_F100, 0x100, true).flow, Flow::Table); // add pc, pc, r0, lsl #2
        assert_eq!(
            decode_arm(0xE12F_FF30, 0x100, true).flow,
            Flow::IndirectCall
        ); // blx r0
        assert_eq!(decode_arm(0xE12F_FF30, 0x100, false).flow, Flow::Stop);
    }

    #[test]
    fn arm_cond_is_kept() {
        let i = decode_arm(0x1A00_0001, 0x1000, true);
        assert_eq!(i.cond, 1);
        assert_eq!(i.flow, Flow::Jump(0x100C));
    }

    #[test]
    fn thumb_decode() {
        assert_eq!(decode_thumb(0xBD10, 0, true, None).flow, Flow::Indirect); // pop {r4, pc}
        assert_eq!(decode_thumb(0xB510, 0, true, None).flow, Flow::Seq); // push {r4, lr}
        assert_eq!(decode_thumb(0x4770, 0, true, None).flow, Flow::Indirect); // bx lr
        assert_eq!(decode_thumb(0x4780, 0, true, None).flow, Flow::IndirectCall); // blx r0
        assert_eq!(decode_thumb(0x4780, 0, false, None).flow, Flow::Stop);
        let i = decode_thumb(0xD0FE, 0x2000, true, None); // beq .
        assert_eq!((i.cond, i.flow), (0, Flow::Jump(0x2001)));
        let i = decode_thumb(0xE7FE, 0x2000, true, None); // b .
        assert_eq!(i.flow, Flow::Jump(0x2001));
        let i = decode_thumb(0x4801, 0x2002, true, None); // ldr r0, [pc, #4]
        assert_eq!(i.lit, Some(0x2008));
        // bl +0 : F000 F800 at 0x2000 -> 0x2004
        let i = decode_thumb(0xF000, 0x2000, true, Some(0xF800));
        assert_eq!((i.size, i.flow), (4, Flow::Call(0x2005)));
        // blx +0 on v5: F000 E800 -> (0x2004) & !3
        let i = decode_thumb(0xF000, 0x2000, true, Some(0xE800));
        assert_eq!(i.flow, Flow::Call(0x2004));
        // prefix alone
        assert_eq!(decode_thumb(0xF000, 0x2000, true, Some(0x4770)).size, 2);
    }
}
