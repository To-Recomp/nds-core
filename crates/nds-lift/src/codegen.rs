//! Rust source generation for one basic block (extended: conditional exits stay inside the block).
//!
//! The emitted code mirrors `nds::cpu::{arm,thumb}` instruction by instruction, with the pc-relative
//! values and instruction fields folded to constants, using only the public `Cpu` helpers.
//! Block functions are generic over `nds::cpu::Mem` so the same code runs on `Bus` (production) and
//! on test fakes. Names used by the generated code: `Cpu` (nds::cpu::Cpu), `Mem`, `rt::mulcyc`.

use crate::decode::*;

/// Hex literal with explicit type, for arguments and assignments.
fn k(v: u32) -> String {
    if v < 10 {
        format!("{v}u32")
    } else {
        format!("{v:#x}u32")
    }
}

/// Source text accumulator with deferred tick merging.
struct Em {
    lines: Vec<String>,
    ticks: i32,
    /// A statement needing exact cycle ordering was emitted while `ticks` was negative.
    bad: bool,
    impure: bool,
    /// Charge the fetch of a taken branch's target like the interpreter (`Cpu::branch_fetch`).
    charge: bool,
    /// Address just after the instruction being emitted (the interpreter's sequential-fetch state at a branch).
    end: u32,
    /// GBA: the interpreter can stop between the two halfwords of a fused Thumb BL (`Mem::must_yield`).
    yields: bool,
}

impl Em {
    fn new(bias: i32) -> Self {
        Em {
            lines: Vec::new(),
            ticks: bias,
            bad: false,
            impure: false,
            charge: false,
            end: 0,
            yields: false,
        }
    }
    fn t(&mut self, n: u32) {
        self.ticks += n as i32;
    }
    fn flush(&mut self) {
        if self.ticks < 0 {
            self.bad = true;
        }
        if self.ticks > 0 {
            self.lines.push(format!("c.tick(m,{});", self.ticks));
        }
        self.ticks = 0;
    }
    /// Statement without bus/timing side effects.
    fn p(&mut self, s: impl Into<String>) {
        self.lines.push(s.into());
    }
    /// Statement that must observe the exact cycle count (memory access, helper calls...).
    fn i(&mut self, s: impl Into<String>) {
        self.flush();
        self.impure = true;
        self.lines.push(s.into());
    }
    /// Return at a taken control transfer (branch, `bx`, load/move to pc).
    fn ret_taken(&mut self, e: impl Into<String>) {
        if self.charge {
            self.flush();
            self.impure = true;
            self.lines.push(format!("let nx = {};", e.into()));
            let end = self.end;
            self.lines
                .push(format!("c.branch_fetch(m,nx,{end:#x}u32);"));
            self.lines.push("return nx;".into());
        } else {
            self.ret(e);
        }
    }
    fn ret(&mut self, e: impl Into<String>) {
        self.flush();
        self.impure = true;
        self.lines.push(format!("return {};", e.into()));
    }
}

/// Register read as an instruction operand (`reg_arm`): r15 reads address + 8.
fn ra(n: u32, a: u32) -> String {
    if n == 15 {
        k(a.wrapping_add(8))
    } else {
        format!("c.r[{n}]")
    }
}
/// Raw `self.r[n]` read inside an ARM instruction (r15 already advanced by 4).
fn rraw(n: u32, a: u32) -> String {
    if n == 15 {
        k(a.wrapping_add(4))
    } else {
        format!("c.r[{n}]")
    }
}

fn cc_expr(cond: u32) -> String {
    format!("c.cond_pass({cond})")
}

/// pc value to return after a write to pc through `write_reg_pc` (load/pop).
fn wpc(v: &str, v5: bool, thumb: bool) -> String {
    if v5 {
        v.to_string()
    } else if thumb {
        format!("(({v}) & !1u32) | 1")
    } else {
        format!("({v}) & !3u32")
    }
}

pub struct Block<'a> {
    pub insns: &'a [Insn],
    /// Next pc (with Thumb bit) if control falls off the end of the block.
    pub next: u32,
}

/// Emit `pub fn <name><M: Mem>(c: &mut Cpu, m: &mut M) -> u32 { ... }`.
pub fn emit_block(
    name: &str,
    b: &Block,
    v5: bool,
    charge_taken: bool,
    yield_checks: bool,
) -> String {
    let mut em = Em::new(0);
    em.charge = charge_taken;
    em.yields = yield_checks;
    let first = &b.insns[0];
    em.i(format!(
        "c.fetch_cost(m,{},{});",
        k(first.addr),
        if first.thumb { 2 } else { 4 }
    ));
    let mut ended = false;
    for (n, ins) in b.insns.iter().enumerate() {
        if ended {
            break;
        }
        if yield_checks && n > 0 {
            // The interpreter re-checks the slice end and interrupts after every instruction.
            em.flush();
            em.impure = true;
            em.lines.push(format!(
                "if m.must_yield(c.cpsr) {{ return {}; }}",
                k(ins.addr | ins.thumb as u32)
            ));
        }
        ended = emit_insn(&mut em, ins, v5);
    }
    if !ended {
        em.ret(k(b.next));
    }
    let mut s = String::with_capacity(64 + em.lines.iter().map(|l| l.len() + 1).sum::<usize>());
    s.push_str(&format!(
        "pub fn {name}<M: Mem>(c: &mut Cpu, m: &mut M) -> u32 {{\n"
    ));
    for l in &em.lines {
        s.push_str(l);
        s.push('\n');
    }
    s.push_str("}\n");
    s
}

/// Returns true when execution can never continue past this instruction (unconditional terminal).
fn emit_insn(em: &mut Em, i: &Insn, v5: bool) -> bool {
    em.end = i.addr.wrapping_add(i.size);
    if i.thumb {
        em.t(1);
        let term = emit_thumb(em, i, v5);
        return term && i.always();
    }
    if i.cond == 0xE {
        return emit_arm_body(em, i, v5);
    }
    // Conditional ARM instruction: cond-fail costs one cycle; the passing path's first tick is shared.
    let mut sub = Em::new(-1);
    sub.charge = em.charge;
    sub.end = em.end;
    let term = emit_arm_body(&mut sub, i, v5);
    sub.flush();
    if sub.bad {
        let mut sub = Em::new(0);
        sub.charge = em.charge;
        sub.end = em.end;
        let _ = emit_arm_body(&mut sub, i, v5);
        sub.flush();
        em.flush();
        em.impure = true;
        em.p(format!("if {} {{", cc_expr(i.cond)));
        em.lines.extend(sub.lines);
        em.p("} else {");
        em.p("c.tick(m,1);");
        em.p("}");
        return false;
    }
    em.t(1);
    if sub.impure {
        em.flush();
        em.impure = true;
    }
    em.p(format!("if {} {{", cc_expr(i.cond)));
    em.lines.extend(sub.lines);
    em.p("}");
    let _ = term;
    false
}

fn undefined(em: &mut Em, a: u32, size: u32, thumb: bool) -> bool {
    em.i(format!("c.r[15]={};", k(a.wrapping_add(size))));
    em.i(format!("c.undefined(m,{});", k(a)));
    em.ret("c.pc_state()");
    let _ = thumb;
    true
}

fn step_fallback(em: &mut Em, i: &Insn) -> bool {
    em.i(format!("c.r[15]={};", k(i.addr)));
    em.i("c.step(m);");
    em.ret("c.pc_state()");
    true
}

// ------------------------------------------------------------------------------------------ ARM

fn emit_arm_body(em: &mut Em, i: &Insn, v5: bool) -> bool {
    let raw = i.raw;
    let a = i.addr;
    let Op::A(op) = i.op else { unreachable!() };
    match op {
        ArmOp::Undef => undefined(em, a, 4, false),
        ArmOp::Nop => {
            em.t(1);
            false
        }
        ArmOp::Pld => {
            em.t(1);
            false
        }
        ArmOp::BlxImm => {
            let Flow::Call(t) = i.flow else {
                unreachable!()
            };
            em.p(format!("c.r[14]={};", k(a.wrapping_add(4))));
            em.t(2);
            em.ret_taken(k(t));
            true
        }
        ArmOp::Branch => {
            let t = match i.flow {
                Flow::Call(t) | Flow::Jump(t) => t,
                _ => unreachable!(),
            };
            if raw & (1 << 24) != 0 {
                em.p(format!("c.r[14]={};", k(a.wrapping_add(4))));
            }
            em.t(2);
            em.ret_taken(k(t));
            true
        }
        ArmOp::Swi => {
            let num = (raw >> 16) & 0xFF;
            em.t(3);
            em.p(format!("c.r[15]={};", k(a.wrapping_add(4))));
            em.i(format!("if !c.swi(m,{num}) {{ c.r[15]={}; }}", k(a)));
            em.ret("c.pc_state()");
            true
        }
        ArmOp::Cp15 => {
            let crn = (raw >> 16) & 0xF;
            let crm = raw & 0xF;
            let op1 = (raw >> 21) & 7;
            let op2 = (raw >> 5) & 7;
            let rd = (raw >> 12) & 0xF;
            em.t(2);
            em.p(format!("c.r[15]={};", k(a.wrapping_add(4))));
            if raw & (1 << 20) != 0 {
                em.i(format!("let v=c.cp15_read(m,{op1},{crn},{crm},{op2});"));
                if rd == 15 {
                    em.p("c.cpsr=(c.cpsr & 0x0FFF_FFFFu32)|(v & 0xF000_0000u32);");
                } else {
                    em.p(format!("c.r[{rd}]=v;"));
                }
            } else {
                let v = if rd == 15 {
                    k(a.wrapping_add(8))
                } else {
                    format!("c.r[{rd}]")
                };
                em.i(format!("c.cp15_write(m,{op1},{crn},{crm},{op2},{v});"));
            }
            if i.barrier {
                em.ret("c.pc_state()");
                return true;
            }
            false
        }
        ArmOp::Data => arm_data(em, i),
        ArmOp::Mul => {
            let s = raw & (1 << 20) != 0;
            let rm = ra(raw & 0xF, a);
            let rs = ra((raw >> 8) & 0xF, a);
            let rn = ra((raw >> 12) & 0xF, a);
            let rdh = (raw >> 16) & 0xF;
            let mut e = format!("{rm}.wrapping_mul({rs})");
            if raw & (1 << 21) != 0 {
                e = format!("{e}.wrapping_add({rn})");
            }
            em.p(format!("let rsv={rs};"));
            let e = e.replace(&rs, "rsv");
            em.p(format!("let res={e};"));
            em.p(format!("c.r[{rdh}]=res;"));
            if s {
                em.p("c.set_flags_nz(res);");
            }
            if v5 {
                em.t(3);
            } else {
                em.t(1);
                em.i("c.tick(m,rt::mulcyc(rsv));");
            }
            false
        }
        ArmOp::MulLong => {
            let s = raw & (1 << 20) != 0;
            let rm = ra(raw & 0xF, a);
            let rs = ra((raw >> 8) & 0xF, a);
            let rdl = (raw >> 12) & 0xF;
            let rdh = (raw >> 16) & 0xF;
            let acc = raw & (1 << 21) != 0;
            let signed = raw & (1 << 22) != 0;
            let mut p = if signed {
                format!("({rm} as i32 as i64).wrapping_mul({rs} as i32 as i64) as u64")
            } else {
                format!("({rm} as u64).wrapping_mul({rs} as u64)")
            };
            if acc {
                p = format!("({p}).wrapping_add(((c.r[{rdh}] as u64)<<32)|c.r[{rdl}] as u64)");
            }
            em.p(format!("let rsv={rs};"));
            let p = p.replace(&format!("{rs} as"), "rsv as");
            em.p(format!("let res:u64={p};"));
            em.p(format!("c.r[{rdl}]=res as u32;"));
            em.p(format!("c.r[{rdh}]=(res>>32) as u32;"));
            if s {
                em.p("c.cpsr=(c.cpsr & !0xC000_0000u32)|(((res>>63) as u32)<<31)|if res==0 {0x4000_0000u32} else {0};");
            }
            if v5 {
                em.t(4);
            } else {
                em.t(2);
                em.i("c.tick(m,rt::mulcyc(rsv));");
            }
            false
        }
        ArmOp::Swp => {
            let rd = (raw >> 12) & 0xF;
            let addr = rraw((raw >> 16) & 0xF, a);
            let src = rraw(raw & 0xF, a);
            em.p(format!("let ad={addr};"));
            em.p(format!("let src={src};"));
            if raw & (1 << 22) != 0 {
                em.i("let v=c.ldr8(m,ad);");
                em.i("c.str8(m,ad,src);");
            } else {
                em.i("let v=c.ldr32_rot(m,ad);");
                em.i("c.str32(m,ad,src);");
            }
            em.p(format!("c.r[{rd}]=v;"));
            em.t(2);
            false
        }
        ArmOp::Half => arm_half(em, i),
        ArmOp::MsrImm => {
            let v = (raw & 0xFF).rotate_right(((raw >> 8) & 0xF) * 2);
            em.i(format!(
                "c.msr({},{},{});",
                (raw >> 16) & 0xF,
                k(v),
                raw & (1 << 22) != 0
            ));
            em.t(1);
            false
        }
        ArmOp::Mrs => {
            let rd = (raw >> 12) & 0xF;
            em.p(format!(
                "c.r[{rd}]={};",
                if raw & (1 << 22) != 0 {
                    "c.spsr()"
                } else {
                    "c.cpsr"
                }
            ));
            em.t(1);
            false
        }
        ArmOp::MsrReg => {
            let v = ra(raw & 0xF, a);
            em.i(format!(
                "c.msr({},{},{});",
                (raw >> 16) & 0xF,
                v,
                raw & (1 << 22) != 0
            ));
            em.t(1);
            false
        }
        ArmOp::Bx => {
            let v = ra(raw & 0xF, a);
            em.t(1);
            em.t(2);
            em.ret_taken(v);
            true
        }
        ArmOp::Blx => {
            let v = ra(raw & 0xF, a);
            em.p(format!("let t={v};"));
            em.p(format!("c.r[14]={};", k(a.wrapping_add(4))));
            em.t(1);
            em.t(2);
            em.ret_taken("t");
            true
        }
        ArmOp::Clz => {
            let rd = (raw >> 12) & 0xF;
            em.p(format!("c.r[{rd}]={}.leading_zeros();", rraw(raw & 0xF, a)));
            em.t(1);
            false
        }
        ArmOp::Qop => {
            let rd = (raw >> 12) & 0xF;
            let vm = ra(raw & 0xF, a);
            let vn = ra((raw >> 16) & 0xF, a);
            em.p(format!("let vm={vm};"));
            em.p(format!("let vn={vn};"));
            let res = match (raw >> 21) & 3 {
                0 => "c.qadd(vm,vn)".to_string(),
                1 => "c.qsub(vm,vn)".to_string(),
                2 => {
                    em.p("let d=c.qadd(vn,vn);");
                    "c.qadd(vm,d)".to_string()
                }
                _ => {
                    em.p("let d=c.qadd(vn,vn);");
                    "c.qsub(vm,d)".to_string()
                }
            };
            em.p(format!("c.r[{rd}]={res};"));
            em.t(2);
            false
        }
        ArmOp::Smul => {
            let x = raw & 0x20 != 0;
            let y = raw & 0x40 != 0;
            let rdh = (raw >> 16) & 0xF;
            let rn = (raw >> 12) & 0xF;
            let rs = ra((raw >> 8) & 0xF, a);
            let vm = ra(raw & 0xF, a);
            em.p(format!("let vm={vm};"));
            em.p(format!("let rs={rs};"));
            match (raw >> 21) & 3 {
                0 => {
                    em.p(format!("let p=Cpu::smul16(vm,{x},rs,{y});"));
                    em.p(format!(
                        "let (r,o)=p.overflowing_add({} as i32);",
                        rraw(rn, a)
                    ));
                    em.p("if o { c.set_flag_q(); }");
                    em.p(format!("c.r[{rdh}]=r as u32;"));
                }
                1 => {
                    let hy = if y { "(rs>>16) as i16" } else { "rs as i16" };
                    em.p(format!("let p=((vm as i32 as i64)*({hy}) as i64)>>16;"));
                    if !x {
                        em.p(format!("let r=p+({} as i32 as i64);", rraw(rn, a)));
                        em.p("if r!=r as i32 as i64 { c.set_flag_q(); }");
                        em.p(format!("c.r[{rdh}]=r as u32;"));
                    } else {
                        em.p(format!("c.r[{rdh}]=p as u32;"));
                    }
                }
                2 => {
                    em.p(format!("let p=Cpu::smul16(vm,{x},rs,{y}) as i64;"));
                    em.p(format!(
                        "let acc=((({} as u64)<<32)|{} as u64) as i64;",
                        rraw(rdh, a),
                        rraw(rn, a)
                    ));
                    em.p("let r=acc.wrapping_add(p) as u64;");
                    em.p(format!("c.r[{rn}]=r as u32;"));
                    em.p(format!("c.r[{rdh}]=(r>>32) as u32;"));
                }
                _ => {
                    em.p(format!("c.r[{rdh}]=Cpu::smul16(vm,{x},rs,{y}) as u32;"));
                }
            }
            em.t(2);
            false
        }
        ArmOp::Single => arm_single(em, i, v5),
        ArmOp::Block => arm_block(em, i, v5),
    }
}

/// op2 expression (and shifter carry-out if it differs from the incoming carry) for data processing.
/// Returns (setup statements are pushed to `em`, op2 expr, carry expr, extra ticks, a_pc_extra).
fn arm_op2(em: &mut Em, i: &Insn, need_carry: bool) -> (String, Option<String>, u32, u32) {
    let raw = i.raw;
    let a = i.addr;
    if raw & (1 << 25) != 0 {
        let rot = ((raw >> 8) & 0xF) * 2;
        let v = (raw & 0xFF).rotate_right(rot);
        let c = if rot == 0 {
            None
        } else {
            Some(if v >> 31 != 0 {
                "true".to_string()
            } else {
                "false".to_string()
            })
        };
        return (k(v), c, 0, 0);
    }
    let rm = raw & 0xF;
    let ty = (raw >> 5) & 3;
    if raw & 0x10 != 0 {
        let rs = ra((raw >> 8) & 0xF, a);
        let v = if rm == 15 {
            k(a.wrapping_add(12))
        } else {
            format!("c.r[{rm}]")
        };
        em.p(format!(
            "let (o2,sc)=Cpu::shift({v},{ty},{rs} & 0xFF,c.flag_c());"
        ));
        return ("o2".into(), Some("sc".into()), 1, 4);
    }
    let v = ra(rm, a);
    let amt = (raw >> 7) & 0x1F;
    if amt == 0 && ty == 0 {
        return (v, None, 0, 0);
    }
    if amt == 0 && ty == 3 {
        em.p(format!("let v={v};"));
        em.p("let o2=(v>>1)|((c.flag_c() as u32)<<31);");
        return ("o2".into(), Some("v & 1 != 0".into()), 0, 0);
    }
    let amt = if amt == 0 { 32 } else { amt };
    if need_carry {
        em.p(format!(
            "let (o2,sc)=Cpu::shift({v},{ty},{amt},c.flag_c());"
        ));
        ("o2".into(), Some("sc".into()), 0, 0)
    } else {
        em.p(format!("let o2=Cpu::shift({v},{ty},{amt},c.flag_c()).0;"));
        ("o2".into(), None, 0, 0)
    }
}

fn arm_data(em: &mut Em, i: &Insn) -> bool {
    let raw = i.raw;
    let a = i.addr;
    let opc = (raw >> 21) & 0xF;
    let s = raw & (1 << 20) != 0;
    let rn = (raw >> 16) & 0xF;
    let rd = (raw >> 12) & 0xF;
    let logical = matches!(opc, 0 | 1 | 8 | 9 | 12 | 13 | 14 | 15);
    let test = (8..=11).contains(&opc);
    let to_pc = rd == 15 && !test;
    let (o2, shc, extra, pcx) = arm_op2(em, i, s && logical && !to_pc);
    let an = if rn == 15 {
        k(a.wrapping_add(8 + pcx))
    } else {
        format!("c.r[{rn}]")
    };
    let cflag = "c.flag_c()";
    // plain (non flag-setting) result expression
    let plain = |opc: u32| -> String {
        match opc {
            0 | 8 => format!("{an} & {o2}"),
            1 | 9 => format!("{an} ^ {o2}"),
            2 | 10 => format!("{an}.wrapping_sub({o2})"),
            3 => format!("{o2}.wrapping_sub({an})"),
            4 | 11 => format!("{an}.wrapping_add({o2})"),
            5 => format!("Cpu::add_with_carry({an},{o2},{cflag}).0"),
            6 => format!("Cpu::add_with_carry({an},!{o2},{cflag}).0"),
            7 => format!("Cpu::add_with_carry({o2},!{an},{cflag}).0"),
            12 => format!("{an} | {o2}"),
            13 => o2.clone(),
            14 => format!("{an} & !{o2}"),
            _ => format!("!{o2}"),
        }
    };
    em.t(1 + extra);
    if to_pc {
        em.p(format!("let res={};", plain(opc)));
        if s {
            em.i("c.restore_spsr();");
            em.p("c.r[15]=res & if c.cpsr & 0x20 != 0 { !1u32 } else { !3u32 };");
            em.t(2);
            em.ret("c.pc_state()");
        } else {
            em.t(2);
            em.ret_taken("res & !3u32");
        }
        return true;
    }
    if !s {
        if !test {
            em.p(format!("c.r[{rd}]={};", plain(opc)));
        }
        return false;
    }
    match opc {
        0 | 1 | 8 | 9 | 12 | 13 | 14 | 15 => {
            em.p(format!("let res={};", plain(opc)));
            em.p("c.set_flags_nz(res);");
            if let Some(sc) = shc {
                em.p(format!("c.set_flag_c({sc});"));
            }
            if !test {
                em.p(format!("c.r[{rd}]=res;"));
            }
        }
        _ => {
            let call = match opc {
                2 | 10 => format!("c.subs({an},{o2})"),
                3 => format!("c.subs({o2},{an})"),
                4 | 11 => format!("c.adds({an},{o2})"),
                5 => format!("c.adcs({an},{o2})"),
                6 => format!("c.sbcs({an},{o2})"),
                _ => format!("c.sbcs({o2},{an})"),
            };
            if test {
                em.p(format!("{call};"));
            } else {
                em.p(format!("c.r[{rd}]={call};"));
            }
        }
    }
    false
}

fn arm_half(em: &mut Em, i: &Insn) -> bool {
    let raw = i.raw;
    let a = i.addr;
    if weird_wb(raw) {
        return step_fallback(em, i);
    }
    let load = raw & (1 << 20) != 0;
    let sh = (raw >> 5) & 3;
    let pre = raw & (1 << 24) != 0;
    let up = raw & (1 << 23) != 0;
    let wb = raw & (1 << 21) != 0;
    let rn = (raw >> 16) & 0xF;
    let rd = (raw >> 12) & 0xF;
    let off = if raw & (1 << 22) != 0 {
        k(((raw >> 4) & 0xF0) | (raw & 0xF))
    } else {
        ra(raw & 0xF, a)
    };
    let base = ra(rn, a);
    let op = if up { "wrapping_add" } else { "wrapping_sub" };
    em.p(format!("let moved={base}.{op}({off});"));
    let addr = if pre {
        "moved".to_string()
    } else {
        base.clone()
    };
    em.p(format!("let ad={addr};"));
    if !load {
        em.p(format!(
            "let sv={};",
            if rd == 15 {
                k(a.wrapping_add(12))
            } else {
                format!("c.r[{rd}]")
            }
        ));
        if sh == 3 {
            em.p(format!(
                "let sv2={};",
                if rd < 15 {
                    format!("c.r[{}]", rd + 1)
                } else {
                    "0u32".into()
                }
            ));
        }
    }
    if !pre || wb {
        em.p(format!("c.r[{rn}]=moved;"));
    }
    em.t(1);
    if !load && sh >= 2 && (rd & 1 != 0 || rd == 14) {
        return undefined(em, a, 4, false);
    }
    if load {
        let f = match sh {
            1 => "ldrh",
            2 => "ldrsb",
            _ => "ldrsh",
        };
        em.i(format!("let v=c.{f}(m,ad);"));
        if rd == 15 {
            em.p("c.set_reg(15,v);");
            em.t(2);
            em.t(1);
            em.ret("c.pc_state()");
            return true;
        }
        em.p(format!("c.r[{rd}]=v;"));
        em.t(1);
    } else {
        match sh {
            1 => em.i("c.str16(m,ad,sv);"),
            2 => {
                em.i("let lo=c.ldr32_rot(m,ad & !3);");
                em.i("let hi=c.ldr32_rot(m,(ad & !3).wrapping_add(4));");
                em.p(format!("c.r[{rd}]=lo;"));
                em.p(format!("c.r[{}]=hi;", rd + 1));
                em.t(1);
            }
            _ => {
                em.i("c.str32(m,ad & !3,sv);");
                em.i("c.str32(m,(ad & !3).wrapping_add(4),sv2);");
            }
        }
    }
    false
}

fn arm_single(em: &mut Em, i: &Insn, v5: bool) -> bool {
    let raw = i.raw;
    let a = i.addr;
    if weird_wb(raw) {
        return step_fallback(em, i);
    }
    let load = raw & (1 << 20) != 0;
    let byte = raw & (1 << 22) != 0;
    let pre = raw & (1 << 24) != 0;
    let up = raw & (1 << 23) != 0;
    let wb = raw & (1 << 21) != 0;
    let rn = (raw >> 16) & 0xF;
    let rd = (raw >> 12) & 0xF;
    let off = if raw & (1 << 25) == 0 {
        k(raw & 0xFFF)
    } else {
        let v = ra(raw & 0xF, a);
        let ty = (raw >> 5) & 3;
        let amt = (raw >> 7) & 0x1F;
        if amt == 0 && ty == 3 {
            em.p(format!("let o=({v}>>1)|((c.flag_c() as u32)<<31);"));
            "o".to_string()
        } else if amt == 0 && ty == 0 {
            v
        } else {
            let amt = if amt == 0 { 32 } else { amt };
            em.p(format!("let o=Cpu::shift({v},{ty},{amt},c.flag_c()).0;"));
            "o".to_string()
        }
    };
    let base = ra(rn, a);
    let op = if up { "wrapping_add" } else { "wrapping_sub" };
    // Fold constant addresses (pc-relative literals).
    if pre && !wb && rn == 15 && raw & (1 << 25) == 0 {
        let o = raw & 0xFFF;
        let b = a.wrapping_add(8);
        let ad = if up {
            b.wrapping_add(o)
        } else {
            b.wrapping_sub(o)
        };
        em.p(format!("let ad={};", k(ad)));
    } else {
        em.p(format!("let moved={base}.{op}({off});"));
        em.p(format!(
            "let ad={};",
            if pre {
                "moved".to_string()
            } else {
                base.clone()
            }
        ));
    }
    if !load {
        em.p(format!(
            "let sv={};",
            if rd == 15 {
                k(a.wrapping_add(12))
            } else {
                format!("c.r[{rd}]")
            }
        ));
    }
    if !pre || wb {
        em.p(format!("c.r[{rn}]=moved;"));
    }
    em.t(1);
    if load {
        em.i(if byte {
            "let v=c.ldr8(m,ad);"
        } else {
            "let v=c.ldr32_rot(m,ad);"
        });
        em.t(1);
        if rd == 15 {
            em.t(2);
            if byte {
                em.p("c.set_reg(15,v);");
                em.ret("c.pc_state()");
            } else {
                em.ret_taken(wpc("v", v5, false));
            }
            return true;
        }
        em.p(format!("c.r[{rd}]=v;"));
    } else if byte {
        em.i("c.str8(m,ad,sv);");
    } else {
        em.i("c.str32(m,ad,sv);");
    }
    false
}

fn arm_block(em: &mut Em, i: &Insn, v5: bool) -> bool {
    let raw = i.raw;
    let a = i.addr;
    if weird_wb(raw) {
        return step_fallback(em, i);
    }
    let load = raw & (1 << 20) != 0;
    let pre = raw & (1 << 24) != 0;
    let up = raw & (1 << 23) != 0;
    let s = raw & (1 << 22) != 0;
    let wb = raw & (1 << 21) != 0;
    let rn = (raw >> 16) & 0xF;
    let list = raw & 0xFFFF;
    let empty = list == 0;
    let (nbytes, list_run) = if empty {
        (0x40u32, if v5 { 0 } else { 0x8000 })
    } else {
        (list.count_ones() * 4, list)
    };
    em.p(format!("let base={};", ra(rn, a)));
    // low = base - nbytes
    let (start, newb): (String, String) = match (up, pre) {
        (true, false) => ("base".into(), format!("base.wrapping_add({nbytes})")),
        (true, true) => (
            "base.wrapping_add(4)".into(),
            format!("base.wrapping_add({nbytes})"),
        ),
        (false, false) => (
            format!("base.wrapping_sub({}) & !3u32", nbytes - 4),
            format!("base.wrapping_sub({nbytes})"),
        ),
        (false, true) => (
            format!("base.wrapping_sub({nbytes})"),
            format!("base.wrapping_sub({nbytes})"),
        ),
    };
    let start = if up {
        format!("({start}) & !3u32")
    } else if start.contains("& !3u32") {
        start
    } else {
        format!("({start}) & !3u32")
    };
    em.p(format!("let ad={start};"));
    em.p(format!("let nb={newb};"));
    let r15_in = list_run & 0x8000 != 0;
    let user_bank = s && !(load && r15_in);
    let first = if list_run != 0 {
        list_run.trailing_zeros()
    } else {
        16
    };
    em.t(1);
    let regs: Vec<u32> = (0..16).filter(|r| list_run & (1 << r) != 0).collect();
    if load {
        if wb {
            em.p(format!("c.r[{rn}]=nb;"));
        }
        let mut cnt = 0u32;
        for &r in &regs {
            let at = if cnt == 0 {
                "ad".to_string()
            } else {
                format!("ad.wrapping_add({})", cnt * 4)
            };
            em.i(format!("let v{r}=c.ldr32_rot(m,{at});"));
            cnt += 1;
            if r == 15 {
                if s {
                    em.i("c.restore_spsr();");
                    em.p(format!(
                        "c.r[15]=v15 & if c.cpsr & 0x20 != 0 {{ !1u32 }} else {{ !3u32 }};"
                    ));
                } else if v5 {
                    em.p("c.set_pc_state(v15);");
                } else {
                    em.p("c.write_reg_pc(v15);");
                }
            } else if user_bank {
                em.p(format!("c.set_user_reg({r},v{r});"));
            } else {
                em.p(format!("c.r[{r}]=v{r};"));
            }
        }
        em.t(cnt + 1);
        if r15_in {
            em.t(2);
            if s || !v5 {
                em.ret("c.pc_state()");
            } else {
                em.ret_taken("v15");
            }
            return true;
        }
    } else {
        let mut cnt = 0u32;
        for &r in &regs {
            let v = if r == 15 {
                k(a.wrapping_add(12))
            } else if r == rn && wb && r != first {
                "nb".to_string()
            } else if user_bank {
                format!("c.user_reg({r})")
            } else {
                format!("c.r[{r}]")
            };
            let at = if cnt == 0 {
                "ad".to_string()
            } else {
                format!("ad.wrapping_add({})", cnt * 4)
            };
            em.i(format!("c.str32(m,{at},{v});"));
            cnt += 1;
            if cnt == 1 && wb {
                em.p(format!("c.r[{rn}]=nb;"));
            }
        }
        if wb && cnt == 0 {
            em.p(format!("c.r[{rn}]=nb;"));
        }
        em.t(cnt);
    }
    false
}

// ---------------------------------------------------------------------------------------- Thumb

fn tr(n: u32) -> String {
    format!("c.r[{n}]")
}

/// `get_reg(n)` in Thumb state: r15 reads address + 4.
fn tget(n: u32, a: u32) -> String {
    if n == 15 {
        k(a.wrapping_add(4))
    } else {
        tr(n)
    }
}

fn nz_assign(em: &mut Em, rd: u32, e: &str) {
    em.p(format!("let r={e};"));
    em.p("c.set_flags_nz(r);");
    em.p(format!("c.r[{rd}]=r;"));
}

/// Returns true when this instruction unconditionally ends control flow (nothing may follow).
fn emit_thumb(em: &mut Em, i: &Insn, v5: bool) -> bool {
    let a = i.addr;
    let w = i.raw;
    let Op::T(op) = i.op else { unreachable!() };
    match op {
        ThumbOp::Undef => undefined(em, a, 2, true),
        ThumbOp::Shift => {
            let rd = w & 7;
            let ty = w >> 11;
            let amt0 = (w >> 6) & 0x1F;
            let amt = if amt0 == 0 && ty != 0 { 32 } else { amt0 };
            let v = tr((w >> 3) & 7);
            if amt == 0 {
                nz_assign(em, rd, &v);
            } else {
                em.p(format!("let (r,cf)=Cpu::shift({v},{ty},{amt},c.flag_c());"));
                em.p("c.set_flag_c(cf);");
                em.p("c.set_flags_nz(r);");
                em.p(format!("c.r[{rd}]=r;"));
            }
            false
        }
        ThumbOp::AddSub => {
            let rd = w & 7;
            let x = tr((w >> 3) & 7);
            let y = if w & 0x400 != 0 {
                k((w >> 6) & 7)
            } else {
                tr((w >> 6) & 7)
            };
            let f = if w & 0x200 != 0 { "subs" } else { "adds" };
            em.p(format!("c.r[{rd}]=c.{f}({x},{y});"));
            false
        }
        ThumbOp::Imm8 => {
            let rd = (w >> 8) & 7;
            let imm = k(w & 0xFF);
            match (w >> 11) & 3 {
                0 => nz_assign(em, rd, &imm),
                1 => em.p(format!("c.subs({},{imm});", tr(rd))),
                2 => em.p(format!("c.r[{rd}]=c.adds({},{imm});", tr(rd))),
                _ => em.p(format!("c.r[{rd}]=c.subs({},{imm});", tr(rd))),
            }
            false
        }
        ThumbOp::Alu => {
            let rd = w & 7;
            let s = tr((w >> 3) & 7);
            let d = tr(rd);
            match (w >> 6) & 0xF {
                0 => nz_assign(em, rd, &format!("{d} & {s}")),
                1 => nz_assign(em, rd, &format!("{d} ^ {s}")),
                n @ (2 | 3 | 4 | 7) => {
                    let ty = match n {
                        2 => 0,
                        3 => 1,
                        4 => 2,
                        _ => 3,
                    };
                    em.p(format!(
                        "let (r,cf)=Cpu::shift({d},{ty},{s} & 0xFF,c.flag_c());"
                    ));
                    em.p("c.set_flag_c(cf);");
                    em.p("c.set_flags_nz(r);");
                    em.p(format!("c.r[{rd}]=r;"));
                    em.t(1);
                }
                5 => em.p(format!("c.r[{rd}]=c.adcs({d},{s});")),
                6 => em.p(format!("c.r[{rd}]=c.sbcs({d},{s});")),
                8 => em.p(format!("c.set_flags_nz({d} & {s});")),
                9 => em.p(format!("c.r[{rd}]=c.subs(0,{s});")),
                10 => em.p(format!("c.subs({d},{s});")),
                11 => em.p(format!("c.adds({d},{s});")),
                12 => nz_assign(em, rd, &format!("{d} | {s}")),
                13 => {
                    nz_assign(em, rd, &format!("{d}.wrapping_mul({s})"));
                    em.t(if v5 { 2 } else { 3 });
                }
                14 => nz_assign(em, rd, &format!("{d} & !{s}")),
                _ => nz_assign(em, rd, &format!("!{s}")),
            }
            false
        }
        ThumbOp::HiReg => {
            let rd = ((w >> 4) & 8) | (w & 7);
            let rs = (w >> 3) & 0xF;
            let sv = tget(rs, a);
            match (w >> 8) & 3 {
                0 => {
                    let v = format!("{}.wrapping_add({sv})", tget(rd, a));
                    if rd == 15 {
                        em.t(2);
                        em.ret_taken(format!("(({v}) & !1u32) | 1"));
                        true
                    } else {
                        em.p(format!("c.r[{rd}]={v};"));
                        false
                    }
                }
                1 => {
                    em.p(format!("c.subs({},{sv});", tget(rd, a)));
                    false
                }
                2 => {
                    if rd == 15 {
                        em.t(2);
                        em.ret_taken(format!("(({sv}) & !1u32) | 1"));
                        true
                    } else {
                        em.p(format!("c.r[{rd}]={sv};"));
                        false
                    }
                }
                _ => {
                    if w & 0x80 != 0 {
                        em.p(format!("let t={sv};"));
                        em.p(format!("c.r[14]={};", k(a.wrapping_add(2) | 1)));
                        em.t(2);
                        em.ret_taken("t");
                    } else {
                        em.t(2);
                        em.ret_taken(sv);
                    }
                    true
                }
            }
        }
        ThumbOp::LdrPc => {
            let rd = (w >> 8) & 7;
            let addr = (a.wrapping_add(4) & !3).wrapping_add((w & 0xFF) << 2);
            em.i(format!("c.r[{rd}]=c.ldr32_rot(m,{});", k(addr)));
            em.t(1);
            false
        }
        ThumbOp::LsReg => {
            let rd = w & 7;
            em.p(format!(
                "let ad={}.wrapping_add({});",
                tr((w >> 3) & 7),
                tr((w >> 6) & 7)
            ));
            let sub = (w >> 9) & 7;
            let st = tr(rd);
            match sub {
                0 => em.i(format!("c.str32(m,ad,{st});")),
                1 => em.i(format!("c.str16(m,ad,{st});")),
                2 => em.i(format!("c.str8(m,ad,{st});")),
                3 => em.i(format!("c.r[{rd}]=c.ldrsb(m,ad);")),
                4 => em.i(format!("c.r[{rd}]=c.ldr32_rot(m,ad);")),
                5 => em.i(format!("c.r[{rd}]=c.ldrh(m,ad);")),
                6 => em.i(format!("c.r[{rd}]=c.ldr8(m,ad);")),
                _ => em.i(format!("c.r[{rd}]=c.ldrsh(m,ad);")),
            }
            if sub >= 3 {
                em.t(1);
            }
            false
        }
        ThumbOp::LsImm => {
            let rd = w & 7;
            let base = tr((w >> 3) & 7);
            let imm = (w >> 6) & 0x1F;
            let ad = |sh: u32| -> String {
                let o = imm << sh;
                if o == 0 {
                    base.clone()
                } else {
                    format!("{base}.wrapping_add({o})")
                }
            };
            match (w >> 11) & 3 {
                0 => em.i(format!("c.str32(m,{},{});", ad(2), tr(rd))),
                1 => {
                    em.i(format!("c.r[{rd}]=c.ldr32_rot(m,{});", ad(2)));
                    em.t(1);
                }
                2 => em.i(format!("c.str8(m,{},{});", ad(0), tr(rd))),
                _ => {
                    em.i(format!("c.r[{rd}]=c.ldr8(m,{});", ad(0)));
                    em.t(1);
                }
            }
            false
        }
        ThumbOp::StrH | ThumbOp::LdrH => {
            let rd = w & 7;
            let o = ((w >> 6) & 0x1F) << 1;
            let b = tr((w >> 3) & 7);
            let ad = if o == 0 {
                b
            } else {
                format!("{b}.wrapping_add({o})")
            };
            if op == ThumbOp::StrH {
                em.i(format!("c.str16(m,{ad},{});", tr(rd)));
            } else {
                em.i(format!("c.r[{rd}]=c.ldrh(m,{ad});"));
                em.t(1);
            }
            false
        }
        ThumbOp::StrSp | ThumbOp::LdrSp => {
            let rd = (w >> 8) & 7;
            let o = (w & 0xFF) << 2;
            let ad = if o == 0 {
                "c.r[13]".to_string()
            } else {
                format!("c.r[13].wrapping_add({o})")
            };
            if op == ThumbOp::StrSp {
                em.i(format!("c.str32(m,{ad},{});", tr(rd)));
            } else {
                em.i(format!("c.r[{rd}]=c.ldr32_rot(m,{ad});"));
                em.t(1);
            }
            false
        }
        ThumbOp::AddPc => {
            let rd = (w >> 8) & 7;
            em.p(format!(
                "c.r[{rd}]={};",
                k((a.wrapping_add(4) & !3).wrapping_add((w & 0xFF) << 2))
            ));
            false
        }
        ThumbOp::AddSp => {
            let rd = (w >> 8) & 7;
            em.p(format!(
                "c.r[{rd}]=c.r[13].wrapping_add({});",
                (w & 0xFF) << 2
            ));
            false
        }
        ThumbOp::SpAdj => {
            let off = (w & 0x7F) << 2;
            let f = if w & 0x80 != 0 {
                "wrapping_sub"
            } else {
                "wrapping_add"
            };
            em.p(format!("c.r[13]=c.r[13].{f}({off});"));
            false
        }
        ThumbOp::PushPop => {
            let list = w & 0xFF;
            let extra = w & 0x100 != 0;
            let n = list.count_ones() + extra as u32;
            let regs: Vec<u32> = (0..8).filter(|r| list & (1 << r) != 0).collect();
            if w & 0x0800 == 0 {
                em.p(format!("let ad=c.r[13].wrapping_sub({});", n * 4));
                em.p("c.r[13]=ad;");
                let mut cnt = 0;
                let at = |cnt: u32| {
                    if cnt == 0 {
                        "ad".to_string()
                    } else {
                        format!("ad.wrapping_add({})", cnt * 4)
                    }
                };
                for r in regs {
                    em.i(format!("c.str32(m,{},c.r[{r}]);", at(cnt)));
                    cnt += 1;
                }
                if extra {
                    em.i(format!("c.str32(m,{},c.r[14]);", at(cnt)));
                }
                em.t(n);
                false
            } else {
                em.p("let ad=c.r[13];");
                em.p(format!("c.r[13]=ad.wrapping_add({});", n * 4));
                let mut cnt = 0;
                let at = |cnt: u32| {
                    if cnt == 0 {
                        "ad".to_string()
                    } else {
                        format!("ad.wrapping_add({})", cnt * 4)
                    }
                };
                for r in regs {
                    em.i(format!("c.r[{r}]=c.ldr32_rot(m,{});", at(cnt)));
                    cnt += 1;
                }
                em.t(n + 1);
                if extra {
                    em.i(format!("let v=c.ldr32_rot(m,{});", at(cnt)));
                    em.t(2);
                    em.ret_taken(wpc("v", v5, true));
                    return true;
                }
                false
            }
        }
        ThumbOp::LdmStm => {
            let rb = (w >> 8) & 7;
            let list = w & 0xFF;
            let load = w & 0x0800 != 0;
            let (run, nbytes) = if list == 0 {
                (if v5 { 0u32 } else { 0x100 }, 0x40u32)
            } else {
                (list, list.count_ones() * 4)
            };
            let first = if list != 0 { list.trailing_zeros() } else { 16 };
            em.p(format!("let base=c.r[{rb}];"));
            em.p(format!("let nb=base.wrapping_add({nbytes});"));
            em.p("let ad=base & !3u32;");
            let regs: Vec<u32> = (0..9).filter(|r| run & (1 << r) != 0).collect();
            let at = |cnt: u32| {
                if cnt == 0 {
                    "ad".to_string()
                } else {
                    format!("ad.wrapping_add({})", cnt * 4)
                }
            };
            let mut cnt = 0u32;
            let mut ends = false;
            if load {
                if list & (1 << rb) == 0 {
                    em.p(format!("c.r[{rb}]=nb;"));
                }
                for r in regs {
                    em.i(format!("let v{r}=c.ldr32_rot(m,{});", at(cnt)));
                    cnt += 1;
                    if r == 8 {
                        em.p(format!("c.write_reg_pc(v8);"));
                        ends = true;
                    } else {
                        em.p(format!("c.r[{r}]=v{r};"));
                    }
                }
                em.t(cnt + 1);
                if ends {
                    em.ret("c.pc_state()");
                    return true;
                }
            } else {
                for r in regs {
                    let v = if r == 8 {
                        k(a.wrapping_add(6))
                    } else if r == rb && r != first {
                        "nb".to_string()
                    } else {
                        tr(r)
                    };
                    em.i(format!("c.str32(m,{},{v});", at(cnt)));
                    cnt += 1;
                    if cnt == 1 {
                        em.p(format!("c.r[{rb}]=nb;"));
                    }
                }
                if cnt == 0 {
                    em.p(format!("c.r[{rb}]=nb;"));
                }
                em.t(cnt);
            }
            false
        }
        ThumbOp::BCond => {
            let Flow::Jump(t) = i.flow else {
                unreachable!()
            };
            em.flush();
            em.impure = true;
            em.p(format!("if {} {{", cc_expr(i.cond)));
            em.t(2);
            em.ret_taken(k(t));
            em.p("}");
            true
        }
        ThumbOp::Swi => {
            em.t(3);
            em.p(format!("c.r[15]={};", k(a.wrapping_add(2))));
            em.i(format!("if !c.swi(m,{}) {{ c.r[15]={}; }}", w & 0xFF, k(a)));
            em.ret("c.pc_state()");
            true
        }
        ThumbOp::B => {
            let Flow::Jump(t) = i.flow else {
                unreachable!()
            };
            em.t(2);
            em.ret_taken(k(t));
            true
        }
        ThumbOp::BlxSuffix => {
            em.p(format!(
                "let t=c.r[14].wrapping_add({}) & !3u32;",
                k((w & 0x7FF) << 1)
            ));
            em.p(format!("c.r[14]={};", k(a.wrapping_add(2) | 1)));
            em.t(2);
            em.ret_taken("t");
            true
        }
        ThumbOp::BlPrefix => {
            let off = (((w << 21) as i32) >> 9) as u32;
            em.p(format!(
                "c.r[14]={};",
                k(a.wrapping_add(4).wrapping_add(off))
            ));
            false
        }
        ThumbOp::BlSuffix => {
            em.p(format!(
                "let t=c.r[14].wrapping_add({});",
                k((w & 0x7FF) << 1)
            ));
            em.p(format!("c.r[14]={};", k(a.wrapping_add(2) | 1)));
            em.t(2);
            em.ret_taken("(t & !1u32) | 1");
            true
        }
        ThumbOp::BlFused => {
            let Flow::Call(t) = i.flow else {
                unreachable!()
            };
            if em.yields {
                // Between the halfwords the interpreter holds the prefix result in lr and sits on the suffix.
                let off = (((w << 21) as i32) >> 9) as u32;
                em.flush();
                em.impure = true;
                em.lines.push(format!(
                    "if m.must_yield(c.cpsr) {{ c.r[14]={}; return {}; }}",
                    k(a.wrapping_add(4).wrapping_add(off)),
                    k(a.wrapping_add(2) | 1)
                ));
            }
            em.p(format!("c.r[14]={};", k(a.wrapping_add(4) | 1)));
            em.t(1); // second halfword's base cycle
            em.t(2);
            em.ret_taken(k(t));
            true
        }
    }
}

/// Runtime helpers the generated code refers to (`rt::mulcyc`). Emitted once per generated set.
pub const RT_SOURCE: &str = "\
#[allow(dead_code)]
pub mod rt {
    /// ARMv4 multiplier early termination cycles.
    #[inline(always)]
    pub fn mulcyc(r: u32) -> u32 {
        if r & 0xFFFF_FF00 == 0 || r & 0xFFFF_FF00 == 0xFFFF_FF00 {
            1
        } else if r & 0xFFFF_0000 == 0 || r & 0xFFFF_0000 == 0xFFFF_0000 {
            2
        } else if r & 0xFF00_0000 == 0 || r & 0xFF00_0000 == 0xFF00_0000 {
            3
        } else {
            4
        }
    }
}
";

#[cfg(test)]
mod tests {
    use super::*;

    /// GBA blocks re-check the slice end and interrupts between instructions (never after the last one); the DS target does not.
    #[test]
    fn yield_checks_sit_between_instructions_only_when_asked() {
        // thumb at 0x08000000: movs r0,#1 ; movs r1,#2 ; movs r2,#3
        let insns: Vec<Insn> = [0x2001u32, 0x2102, 0x2203]
            .iter()
            .enumerate()
            .map(|(i, &raw)| decode_thumb(raw, 0x0800_0000 + 2 * i as u32, false, None))
            .collect();
        let b = Block {
            insns: &insns,
            next: 0x0800_0007,
        };
        let with = emit_block("b", &b, false, true, true);
        assert_eq!(with.matches("m.must_yield(c.cpsr)").count(), 2, "{with}");
        assert!(
            with.contains("if m.must_yield(c.cpsr) { return 0x8000003u32; }"),
            "resumes at the second instruction, Thumb bit set"
        );
        assert!(with.contains("if m.must_yield(c.cpsr) { return 0x8000005u32; }"));
        assert!(!emit_block("b", &b, false, true, false).contains("must_yield"));
    }

    /// A fused Thumb BL can be interrupted between its halfwords: the prefix result is in lr and pc sits on the suffix.
    #[test]
    fn fused_bl_yields_between_its_halfwords() {
        // bl +0x10 at 0x08000100: prefix 0xF000, suffix 0xF808
        let bl = decode_thumb(0xF000, 0x0800_0100, false, Some(0xF808));
        assert_eq!(bl.op, Op::T(ThumbOp::BlFused));
        let b = Block {
            insns: &[bl],
            next: 0x0800_0105,
        };
        let with = emit_block("b", &b, false, true, true);
        assert!(
            with.contains("if m.must_yield(c.cpsr) { c.r[14]=0x8000104u32; return 0x8000103u32; }"),
            "{with}"
        );
        assert!(!emit_block("b", &b, false, true, false).contains("must_yield"));
    }
}
