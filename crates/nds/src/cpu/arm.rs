//! ARM (32-bit) instruction interpreter.
use super::*;

impl Cpu {
    /// Branch helper: pipeline refill cost + non-sequential fetch.
    #[inline]
    fn branch_charge<M: Mem>(&mut self, m: &mut M, size: u32) {
        self.tick(m, 2);
        let a = self.r[15];
        self.fetch_cost(m, a, size);
    }

    pub(super) fn exec_arm<M: Mem>(&mut self, m: &mut M) {
        let a = self.r[15];
        let instr = m.read32(self.id, a);
        self.fetch_cost(m, a, 4);
        self.r[15] = a.wrapping_add(4);
        let cond = instr >> 28;
        if cond != 0xE {
            if cond == 0xF {
                if self.v5 {
                    self.arm_uncond(m, instr, a);
                } else {
                    self.tick(m, 1);
                }
                return;
            }
            if !self.cond_pass(cond) {
                self.tick(m, 1);
                return;
            }
        }
        match (instr >> 25) & 7 {
            0 | 1 => {
                if instr & 0x0E00_0090 == 0x90 {
                    // bit25=0, bit7 & bit4 set: multiplies, swap, halfword transfers
                    if instr & 0x60 == 0 {
                        self.arm_mul_swp(m, instr, a);
                    } else {
                        self.arm_halfword(m, instr, a);
                    }
                } else if instr & 0x0190_0000 == 0x0100_0000 {
                    self.arm_misc(m, instr, a);
                } else {
                    self.arm_dataproc(m, instr);
                }
            }
            2 => self.arm_single(m, instr, a),
            3 => {
                if instr & 0x10 != 0 {
                    self.undefined(m, a);
                } else {
                    self.arm_single(m, instr, a);
                }
            }
            4 => self.arm_block(m, instr),
            5 => {
                let off = (((instr << 8) as i32) >> 6) as u32;
                let target = self.r[15].wrapping_add(4).wrapping_add(off);
                if instr & (1 << 24) != 0 {
                    self.r[14] = self.r[15];
                }
                self.r[15] = target;
                self.branch_charge(m, 4);
            }
            6 => self.undefined(m, a),
            _ => {
                if instr & (1 << 24) != 0 {
                    let num = (instr >> 16) & 0xFF;
                    self.tick(m, 3);
                    if !self.swi(m, num) {
                        self.r[15] = a;
                    }
                } else if self.v5 && instr & 0x0F00 == 0x0F00 && instr & 0x10 != 0 {
                    // MRC / MCR p15
                    let crn = (instr >> 16) & 0xF;
                    let crm = instr & 0xF;
                    let op1 = (instr >> 21) & 7;
                    let op2 = (instr >> 5) & 7;
                    let rd = ((instr >> 12) & 0xF) as usize;
                    self.tick(m, 2);
                    if instr & (1 << 20) != 0 {
                        let v = self.cp15_read(m, op1, crn, crm, op2);
                        if rd == 15 {
                            self.cpsr = (self.cpsr & 0x0FFF_FFFF) | (v & 0xF000_0000);
                        } else {
                            self.r[rd] = v;
                        }
                    } else {
                        let v = self.get_reg(rd);
                        self.cp15_write(m, op1, crn, crm, op2, v);
                    }
                } else {
                    self.undefined(m, a);
                }
            }
        }
    }

    fn arm_uncond<M: Mem>(&mut self, m: &mut M, instr: u32, a: u32) {
        if (instr >> 25) & 7 == 5 {
            // BLX immediate
            let off = (((instr << 8) as i32) >> 6) as u32;
            let h = (instr >> 23) & 2;
            self.r[14] = self.r[15];
            self.r[15] = self.r[15].wrapping_add(4).wrapping_add(off).wrapping_add(h);
            self.cpsr |= FLAG_T;
            self.r[15] &= !1;
            self.branch_charge(m, 2);
        } else if instr & 0x0D70_F000 == 0x0550_F000 {
            // PLD
            self.tick(m, 1);
        } else {
            self.undefined(m, a);
        }
    }

    #[inline]
    fn reg_arm(&self, n: usize) -> u32 {
        if n == 15 {
            self.r[15].wrapping_add(4)
        } else {
            self.r[n]
        }
    }

    fn arm_dataproc<M: Mem>(&mut self, m: &mut M, instr: u32) {
        let opcode = (instr >> 21) & 0xF;
        let s = instr & (1 << 20) != 0;
        let rn = ((instr >> 16) & 0xF) as usize;
        let rd = ((instr >> 12) & 0xF) as usize;
        let cin = self.flag_c();
        let mut extra = 0;
        let (op2, shc);
        let mut a_pc_extra = 0u32;
        if instr & (1 << 25) != 0 {
            let rot = ((instr >> 8) & 0xF) * 2;
            op2 = (instr & 0xFF).rotate_right(rot);
            shc = if rot == 0 { cin } else { op2 >> 31 != 0 };
        } else {
            let rm = (instr & 0xF) as usize;
            let ty = (instr >> 5) & 3;
            if instr & 0x10 != 0 {
                let rs = ((instr >> 8) & 0xF) as usize;
                let amt = self.reg_arm(rs) & 0xFF;
                let mut v = self.r[rm];
                if rm == 15 {
                    v = self.r[15].wrapping_add(8);
                }
                a_pc_extra = 4;
                let (r, c) = Cpu::shift(v, ty, amt, cin);
                op2 = r;
                shc = c;
                extra = 1;
            } else {
                let v = self.reg_arm(rm);
                let amt = (instr >> 7) & 0x1F;
                if amt == 0 && ty == 3 {
                    op2 = (v >> 1) | ((cin as u32) << 31);
                    shc = v & 1 != 0;
                } else {
                    let amt = if amt == 0 && ty != 0 { 32 } else { amt };
                    let (r, c) = Cpu::shift(v, ty, amt, cin);
                    op2 = r;
                    shc = c;
                }
            }
        }
        let a = if rn == 15 {
            self.r[15].wrapping_add(4 + a_pc_extra)
        } else {
            self.r[rn]
        };
        let (res, c, v, logical): (u32, bool, bool, bool) = match opcode {
            0 | 8 => (a & op2, shc, false, true),
            1 | 9 => (a ^ op2, shc, false, true),
            2 | 10 => {
                let (r, c, v) = Cpu::add_with_carry(a, !op2, true);
                (r, c, v, false)
            }
            3 => {
                let (r, c, v) = Cpu::add_with_carry(op2, !a, true);
                (r, c, v, false)
            }
            4 | 11 => {
                let (r, c, v) = Cpu::add_with_carry(a, op2, false);
                (r, c, v, false)
            }
            5 => {
                let (r, c, v) = Cpu::add_with_carry(a, op2, cin);
                (r, c, v, false)
            }
            6 => {
                let (r, c, v) = Cpu::add_with_carry(a, !op2, cin);
                (r, c, v, false)
            }
            7 => {
                let (r, c, v) = Cpu::add_with_carry(op2, !a, cin);
                (r, c, v, false)
            }
            12 => (a | op2, shc, false, true),
            13 => (op2, shc, false, true),
            14 => (a & !op2, shc, false, true),
            _ => (!op2, shc, false, true),
        };
        let test = (8..=11).contains(&opcode);
        self.tick(m, 1 + extra);
        if rd == 15 && !test {
            if s {
                self.restore_spsr();
            }
            self.r[15] = res & if self.cpsr & FLAG_T != 0 { !1 } else { !3 };
            let sz = if self.cpsr & FLAG_T != 0 { 2 } else { 4 };
            self.branch_charge(m, sz);
            return;
        }
        if s {
            if logical {
                self.set_flags_nz(res);
                self.set_flag_c(c);
            } else {
                self.set_flags_nzcv(res, c, v);
            }
        }
        if !test {
            self.r[rd] = res;
        }
    }

    fn arm_mul_swp<M: Mem>(&mut self, m: &mut M, instr: u32, a: u32) {
        let s = instr & (1 << 20) != 0;
        let rm = self.reg_arm((instr & 0xF) as usize);
        let rs = self.reg_arm(((instr >> 8) & 0xF) as usize);
        let rn = self.reg_arm(((instr >> 12) & 0xF) as usize);
        let rdh = ((instr >> 16) & 0xF) as usize;
        let mcyc = if self.v5 {
            2
        } else {
            let r = rs;
            if r & 0xFFFF_FF00 == 0 || r & 0xFFFF_FF00 == 0xFFFF_FF00 {
                1
            } else if r & 0xFFFF_0000 == 0 || r & 0xFFFF_0000 == 0xFFFF_0000 {
                2
            } else if r & 0xFF00_0000 == 0 || r & 0xFF00_0000 == 0xFF00_0000 {
                3
            } else {
                4
            }
        };
        match (instr >> 21) & 0xF {
            0 | 1 => {
                let mut res = rm.wrapping_mul(rs);
                if instr & (1 << 21) != 0 {
                    res = res.wrapping_add(rn);
                }
                self.r[rdh] = res;
                if s {
                    self.set_flags_nz(res);
                }
                self.tick(m, 1 + mcyc);
            }
            4..=7 => {
                let rdl = ((instr >> 12) & 0xF) as usize;
                let acc = instr & (1 << 21) != 0;
                let res: u64 = if instr & (1 << 22) != 0 {
                    let p = (rm as i32 as i64).wrapping_mul(rs as i32 as i64) as u64;
                    if acc {
                        p.wrapping_add(((self.r[rdh] as u64) << 32) | self.r[rdl] as u64)
                    } else {
                        p
                    }
                } else {
                    let p = (rm as u64).wrapping_mul(rs as u64);
                    if acc {
                        p.wrapping_add(((self.r[rdh] as u64) << 32) | self.r[rdl] as u64)
                    } else {
                        p
                    }
                };
                self.r[rdl] = res as u32;
                self.r[rdh] = (res >> 32) as u32;
                if s {
                    self.cpsr = (self.cpsr & !(FLAG_N | FLAG_Z))
                        | ((res >> 63) as u32) << 31
                        | if res == 0 { FLAG_Z } else { 0 };
                }
                self.tick(m, 2 + mcyc);
            }
            8 | 10 if instr & 0x0F00 == 0 => {
                // SWP / SWPB (bits 11..8 are zero)
                let rd = ((instr >> 12) & 0xF) as usize;
                let addr = self.r[((instr >> 16) & 0xF) as usize];
                let src = self.r[(instr & 0xF) as usize];
                if instr & (1 << 22) != 0 {
                    let v = self.ldr8(m, addr);
                    self.str8(m, addr, src);
                    self.r[rd] = v;
                } else {
                    let v = self.ldr32_rot(m, addr);
                    self.str32(m, addr, src);
                    self.r[rd] = v;
                }
                self.tick(m, 2);
            }
            _ => self.undefined(m, a),
        }
    }

    fn arm_halfword<M: Mem>(&mut self, m: &mut M, instr: u32, a: u32) {
        let load = instr & (1 << 20) != 0;
        let sh = (instr >> 5) & 3;
        let pre = instr & (1 << 24) != 0;
        let up = instr & (1 << 23) != 0;
        let wb = instr & (1 << 21) != 0;
        let rn = ((instr >> 16) & 0xF) as usize;
        let rd = ((instr >> 12) & 0xF) as usize;
        if !load && sh >= 2 && !self.v5 {
            return self.undefined(m, a);
        }
        let off = if instr & (1 << 22) != 0 {
            ((instr >> 4) & 0xF0) | (instr & 0xF)
        } else {
            self.reg_arm((instr & 0xF) as usize)
        };
        let base = self.reg_arm(rn);
        let moved = if up {
            base.wrapping_add(off)
        } else {
            base.wrapping_sub(off)
        };
        let addr = if pre { moved } else { base };
        // Store source values read before writeback.
        let st_val = if rd == 15 {
            self.r[15].wrapping_add(8)
        } else {
            self.r[rd]
        };
        let st_val2 = if rd < 15 { self.r[rd + 1] } else { 0 };
        if !pre || wb {
            self.r[rn] = moved;
        }
        self.tick(m, 1);
        if load {
            let v = match sh {
                1 => self.ldrh(m, addr),
                2 => self.ldrsb(m, addr),
                _ => self.ldrsh(m, addr),
            };
            if rd == 15 {
                self.set_reg(15, v);
                self.branch_charge(m, 4);
            } else {
                self.r[rd] = v;
            }
            self.tick(m, 1);
        } else {
            match sh {
                1 => self.str16(m, addr, st_val),
                2 => {
                    // LDRD
                    if rd & 1 != 0 || rd == 14 {
                        return self.undefined(m, a);
                    }
                    let lo = self.ldr32_rot(m, addr & !3);
                    let hi = self.ldr32_rot(m, (addr & !3).wrapping_add(4));
                    self.r[rd] = lo;
                    self.r[rd + 1] = hi;
                    self.tick(m, 1);
                }
                _ => {
                    // STRD
                    if rd & 1 != 0 || rd == 14 {
                        return self.undefined(m, a);
                    }
                    self.str32(m, addr & !3, st_val);
                    self.str32(m, (addr & !3).wrapping_add(4), st_val2);
                }
            }
        }
    }

    fn arm_misc<M: Mem>(&mut self, m: &mut M, instr: u32, a: u32) {
        if instr & (1 << 25) != 0 {
            // MSR immediate
            if instr & 0x0FB0_0000 == 0x0320_0000 {
                let v = (instr & 0xFF).rotate_right(((instr >> 8) & 0xF) * 2);
                self.msr((instr >> 16) & 0xF, v, instr & (1 << 22) != 0);
                self.tick(m, 1);
            } else {
                self.undefined(m, a);
            }
            return;
        }
        let rm = (instr & 0xF) as usize;
        let rd = ((instr >> 12) & 0xF) as usize;
        match (instr >> 4) & 0xF {
            0 => {
                if instr & (1 << 21) == 0 {
                    // MRS
                    self.r[rd] = if instr & (1 << 22) != 0 {
                        self.spsr()
                    } else {
                        self.cpsr
                    };
                } else {
                    let v = self.reg_arm(rm);
                    self.msr((instr >> 16) & 0xF, v, instr & (1 << 22) != 0);
                }
                self.tick(m, 1);
            }
            1 => match (instr >> 21) & 3 {
                1 => {
                    let v = self.reg_arm(rm);
                    self.tick(m, 1);
                    self.set_pc_state(v);
                    let sz = if v & 1 != 0 { 2 } else { 4 };
                    self.branch_charge(m, sz);
                }
                3 if self.v5 => {
                    self.r[rd] = self.r[rm].leading_zeros();
                    self.tick(m, 1);
                }
                _ => self.undefined(m, a),
            },
            3 if self.v5 && (instr >> 21) & 3 == 1 => {
                let v = self.reg_arm(rm);
                self.r[14] = self.r[15];
                self.tick(m, 1);
                self.set_pc_state(v);
                let sz = if v & 1 != 0 { 2 } else { 4 };
                self.branch_charge(m, sz);
            }
            5 if self.v5 => {
                let vm = self.reg_arm(rm);
                let vn = self.reg_arm(((instr >> 16) & 0xF) as usize);
                let res = match (instr >> 21) & 3 {
                    0 => self.qadd(vm, vn),
                    1 => self.qsub(vm, vn),
                    2 => {
                        let d = self.qadd(vn, vn);
                        self.qadd(vm, d)
                    }
                    _ => {
                        let d = self.qadd(vn, vn);
                        self.qsub(vm, d)
                    }
                };
                self.r[rd] = res;
                self.tick(m, 2);
            }
            7 if self.v5 => {
                // BKPT: prefetch abort; no debugger -> treat as fault
                self.undefined(m, a);
            }
            8 | 10 | 12 | 14 if self.v5 => {
                let x = instr & 0x20 != 0;
                let y = instr & 0x40 != 0;
                let rdh = ((instr >> 16) & 0xF) as usize;
                let rn = ((instr >> 12) & 0xF) as usize;
                let rs = self.reg_arm(((instr >> 8) & 0xF) as usize);
                let vm = self.reg_arm(rm);
                match (instr >> 21) & 3 {
                    0 => {
                        let p = Cpu::smul16(vm, x, rs, y);
                        let acc = self.r[rn] as i32;
                        let (r, o) = p.overflowing_add(acc);
                        if o {
                            self.set_flag_q();
                        }
                        self.r[rdh] = r as u32;
                    }
                    1 => {
                        let p = ((vm as i32 as i64)
                            * (if y { (rs >> 16) as i16 } else { rs as i16 }) as i64)
                            >> 16;
                        if !x {
                            let acc = self.r[rn] as i32 as i64;
                            let r = p + acc;
                            if r != r as i32 as i64 {
                                self.set_flag_q();
                            }
                            self.r[rdh] = r as u32;
                        } else {
                            self.r[rdh] = p as u32;
                        }
                    }
                    2 => {
                        let p = Cpu::smul16(vm, x, rs, y) as i64;
                        let acc = (((self.r[rdh] as u64) << 32) | self.r[rn] as u64) as i64;
                        let r = acc.wrapping_add(p) as u64;
                        self.r[rn] = r as u32;
                        self.r[rdh] = (r >> 32) as u32;
                    }
                    _ => {
                        self.r[rdh] = Cpu::smul16(vm, x, rs, y) as u32;
                    }
                }
                self.tick(m, 2);
            }
            _ => self.undefined(m, a),
        }
    }

    fn arm_single<M: Mem>(&mut self, m: &mut M, instr: u32, _a: u32) {
        let load = instr & (1 << 20) != 0;
        let byte = instr & (1 << 22) != 0;
        let pre = instr & (1 << 24) != 0;
        let up = instr & (1 << 23) != 0;
        let wb = instr & (1 << 21) != 0;
        let rn = ((instr >> 16) & 0xF) as usize;
        let rd = ((instr >> 12) & 0xF) as usize;
        let off = if instr & (1 << 25) == 0 {
            instr & 0xFFF
        } else {
            let v = self.reg_arm((instr & 0xF) as usize);
            let ty = (instr >> 5) & 3;
            let amt = (instr >> 7) & 0x1F;
            if amt == 0 && ty == 3 {
                (v >> 1) | ((self.flag_c() as u32) << 31)
            } else {
                let amt = if amt == 0 && ty != 0 { 32 } else { amt };
                Cpu::shift(v, ty, amt, self.flag_c()).0
            }
        };
        let base = self.reg_arm(rn);
        let moved = if up {
            base.wrapping_add(off)
        } else {
            base.wrapping_sub(off)
        };
        let addr = if pre { moved } else { base };
        let st_val = if rd == 15 {
            self.r[15].wrapping_add(8)
        } else {
            self.r[rd]
        };
        if !pre || wb {
            self.r[rn] = moved;
        }
        self.tick(m, 1);
        if load {
            let v = if byte {
                self.ldr8(m, addr)
            } else {
                self.ldr32_rot(m, addr)
            };
            self.tick(m, 1);
            if rd == 15 {
                if byte {
                    self.set_reg(15, v);
                } else {
                    self.write_reg_pc(v);
                }
                let sz = if self.cpsr & FLAG_T != 0 { 2 } else { 4 };
                self.branch_charge(m, sz);
            } else {
                self.r[rd] = v;
            }
        } else if byte {
            self.str8(m, addr, st_val);
        } else {
            self.str32(m, addr, st_val);
        }
    }

    fn arm_block<M: Mem>(&mut self, m: &mut M, instr: u32) {
        let load = instr & (1 << 20) != 0;
        let pre = instr & (1 << 24) != 0;
        let up = instr & (1 << 23) != 0;
        let s = instr & (1 << 22) != 0;
        let wb = instr & (1 << 21) != 0;
        let rn = ((instr >> 16) & 0xF) as usize;
        let list = instr & 0xFFFF;
        let base = self.reg_arm(rn);
        let n = list.count_ones();
        let empty = list == 0;
        let (nbytes, mut list_run) = if empty {
            if self.v5 {
                (0x40, 0)
            } else {
                (0x40, 0x8000)
            }
        } else {
            (n * 4, list)
        };
        let _ = list;
        let low = base.wrapping_sub(nbytes);
        let (mut addr, new_base) = match (up, pre) {
            (true, false) => (base, base.wrapping_add(nbytes)),
            (true, true) => (base.wrapping_add(4), base.wrapping_add(nbytes)),
            (false, false) => (low.wrapping_add(4), low),
            (false, true) => (low, low),
        };
        addr &= !3;
        let r15_in = list_run & 0x8000 != 0;
        let user_bank = s && !(load && r15_in);
        let first = if list_run != 0 {
            list_run.trailing_zeros() as usize
        } else {
            16
        };
        self.tick(m, 1);
        let mut cnt = 0u32;
        if load {
            if wb {
                self.r[rn] = new_base;
            }
            while list_run != 0 {
                let i = list_run.trailing_zeros() as usize;
                list_run &= list_run - 1;
                let v = self.ldr32_rot(m, addr);
                addr = addr.wrapping_add(4);
                cnt += 1;
                if i == 15 {
                    if s {
                        self.restore_spsr();
                        self.r[15] = v & if self.cpsr & FLAG_T != 0 { !1 } else { !3 };
                    } else {
                        self.write_reg_pc(v);
                    }
                } else if user_bank {
                    self.set_user_reg(i, v);
                } else {
                    self.r[i] = v;
                }
            }
            self.tick(m, cnt + 1);
            if r15_in {
                let sz = if self.cpsr & FLAG_T != 0 { 2 } else { 4 };
                self.branch_charge(m, sz);
            }
        } else {
            while list_run != 0 {
                let i = list_run.trailing_zeros() as usize;
                list_run &= list_run - 1;
                let v = if i == 15 {
                    self.r[15].wrapping_add(8)
                } else if i == rn && wb && i != first {
                    new_base
                } else if user_bank {
                    self.user_reg(i)
                } else {
                    self.r[i]
                };
                self.str32(m, addr, v);
                addr = addr.wrapping_add(4);
                cnt += 1;
                if cnt == 1 && wb {
                    self.r[rn] = new_base;
                }
            }
            if wb && cnt == 0 {
                self.r[rn] = new_base;
            }
            self.tick(m, cnt);
        }
    }
}
