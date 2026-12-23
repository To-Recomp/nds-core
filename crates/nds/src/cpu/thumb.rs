//! Thumb (16-bit) instruction interpreter.
use super::*;

impl Cpu {
    #[inline]
    fn thumb_branch_charge<M: Mem>(&mut self, m: &mut M, size: u32) {
        self.tick(m, 2);
        let a = self.r[15];
        self.fetch_cost(m, a, size);
    }

    /// Thumb ALU result with N/Z flags only.
    #[inline]
    fn t_nz(&mut self, v: u32) -> u32 {
        self.set_flags_nz(v);
        v
    }

    pub(super) fn exec_thumb<M: Mem>(&mut self, m: &mut M) {
        let a = self.r[15];
        let i = m.read16(self.id, a) as u32;
        self.fetch_cost(m, a, 2);
        self.r[15] = a.wrapping_add(2);
        self.tick(m, 1);
        match i >> 11 {
            0..=2 => {
                // shift by immediate
                let rd = (i & 7) as usize;
                let v = self.r[((i >> 3) & 7) as usize];
                let ty = i >> 11;
                let mut amt = (i >> 6) & 0x1F;
                if amt == 0 && ty != 0 {
                    amt = 32;
                }
                let (r, c) = Cpu::shift(v, ty, amt, self.flag_c());
                self.set_flag_c(c);
                self.r[rd] = self.t_nz(r);
            }
            3 => {
                // add/sub
                let rd = (i & 7) as usize;
                let a = self.r[((i >> 3) & 7) as usize];
                let b = if i & 0x400 != 0 {
                    (i >> 6) & 7
                } else {
                    self.r[((i >> 6) & 7) as usize]
                };
                self.r[rd] = if i & 0x200 != 0 {
                    self.subs(a, b)
                } else {
                    self.adds(a, b)
                };
            }
            4..=7 => {
                let rd = ((i >> 8) & 7) as usize;
                let imm = i & 0xFF;
                let v = self.r[rd];
                match (i >> 11) & 3 {
                    0 => {
                        self.r[rd] = self.t_nz(imm);
                    }
                    1 => {
                        self.subs(v, imm);
                    }
                    2 => self.r[rd] = self.adds(v, imm),
                    _ => self.r[rd] = self.subs(v, imm),
                }
            }
            8 => {
                if i & 0x400 == 0 {
                    self.thumb_alu(m, i);
                } else {
                    self.thumb_hireg(m, i, a);
                }
            }
            9 => {
                // LDR pc-relative
                let rd = ((i >> 8) & 7) as usize;
                let addr = (self.r[15].wrapping_add(2) & !3).wrapping_add((i & 0xFF) << 2);
                self.r[rd] = self.ldr32_rot(m, addr);
                self.tick(m, 1);
            }
            10 | 11 => {
                // load/store register offset
                let rd = (i & 7) as usize;
                let addr =
                    self.r[((i >> 3) & 7) as usize].wrapping_add(self.r[((i >> 6) & 7) as usize]);
                match (i >> 9) & 7 {
                    0 => self.str32(m, addr, self.r[rd]),
                    1 => self.str16(m, addr, self.r[rd]),
                    2 => self.str8(m, addr, self.r[rd]),
                    3 => self.r[rd] = self.ldrsb(m, addr),
                    4 => self.r[rd] = self.ldr32_rot(m, addr),
                    5 => self.r[rd] = self.ldrh(m, addr),
                    6 => self.r[rd] = self.ldr8(m, addr),
                    _ => self.r[rd] = self.ldrsh(m, addr),
                }
                if (i >> 9) & 7 >= 3 {
                    self.tick(m, 1);
                }
            }
            12..=15 => {
                // load/store word/byte immediate
                let rd = (i & 7) as usize;
                let base = self.r[((i >> 3) & 7) as usize];
                let imm = (i >> 6) & 0x1F;
                match (i >> 11) & 3 {
                    0 => self.str32(m, base.wrapping_add(imm << 2), self.r[rd]),
                    1 => {
                        self.r[rd] = self.ldr32_rot(m, base.wrapping_add(imm << 2));
                        self.tick(m, 1);
                    }
                    2 => self.str8(m, base.wrapping_add(imm), self.r[rd]),
                    _ => {
                        self.r[rd] = self.ldr8(m, base.wrapping_add(imm));
                        self.tick(m, 1);
                    }
                }
            }
            16 => {
                let rd = (i & 7) as usize;
                let addr = self.r[((i >> 3) & 7) as usize].wrapping_add(((i >> 6) & 0x1F) << 1);
                self.str16(m, addr, self.r[rd]);
            }
            17 => {
                let rd = (i & 7) as usize;
                let addr = self.r[((i >> 3) & 7) as usize].wrapping_add(((i >> 6) & 0x1F) << 1);
                self.r[rd] = self.ldrh(m, addr);
                self.tick(m, 1);
            }
            18 => {
                let rd = ((i >> 8) & 7) as usize;
                let addr = self.r[13].wrapping_add((i & 0xFF) << 2);
                self.str32(m, addr, self.r[rd]);
            }
            19 => {
                let rd = ((i >> 8) & 7) as usize;
                let addr = self.r[13].wrapping_add((i & 0xFF) << 2);
                self.r[rd] = self.ldr32_rot(m, addr);
                self.tick(m, 1);
            }
            20 => {
                let rd = ((i >> 8) & 7) as usize;
                self.r[rd] = (self.r[15].wrapping_add(2) & !3).wrapping_add((i & 0xFF) << 2);
            }
            21 => {
                let rd = ((i >> 8) & 7) as usize;
                self.r[rd] = self.r[13].wrapping_add((i & 0xFF) << 2);
            }
            22 => {
                if i & 0x0F00 == 0 {
                    let off = (i & 0x7F) << 2;
                    self.r[13] = if i & 0x80 != 0 {
                        self.r[13].wrapping_sub(off)
                    } else {
                        self.r[13].wrapping_add(off)
                    };
                } else if i & 0x0600 == 0x0400 {
                    self.thumb_pushpop(m, i);
                } else if self.v5 && i & 0xFF00 == 0xBE00 {
                    self.undefined(m, a); // BKPT
                } else {
                    self.undefined(m, a);
                }
            }
            23 => {
                if i & 0x0600 == 0x0400 {
                    self.thumb_pushpop(m, i);
                } else if self.v5 && i & 0xFF00 == 0xBE00 {
                    self.undefined(m, a);
                } else {
                    self.undefined(m, a);
                }
            }
            24 | 25 => self.thumb_ldmstm(m, i),
            26 | 27 => {
                let cond = (i >> 8) & 0xF;
                if cond == 0xF {
                    let num = i & 0xFF;
                    self.tick(m, 3);
                    if !self.swi(m, num) {
                        self.r[15] = a;
                    }
                } else if cond == 0xE {
                    self.undefined(m, a);
                } else if self.cond_pass(cond) {
                    let off = (((i << 24) as i32) >> 23) as u32;
                    self.r[15] = self.r[15].wrapping_add(2).wrapping_add(off);
                    self.thumb_branch_charge(m, 2);
                }
            }
            28 => {
                let off = (((i << 21) as i32) >> 20) as u32;
                self.r[15] = self.r[15].wrapping_add(2).wrapping_add(off);
                self.thumb_branch_charge(m, 2);
            }
            29 => {
                // BLX suffix (v5): switch to ARM
                if !self.v5 || i & 1 != 0 {
                    return self.undefined(m, a);
                }
                let target = self.r[14].wrapping_add((i & 0x7FF) << 1) & !3;
                self.r[14] = self.r[15] | 1;
                self.cpsr &= !FLAG_T;
                self.r[15] = target;
                self.thumb_branch_charge(m, 4);
            }
            30 => {
                let off = (((i << 21) as i32) >> 9) as u32;
                self.r[14] = self.r[15].wrapping_add(2).wrapping_add(off);
            }
            _ => {
                // 31: BL suffix
                let target = self.r[14].wrapping_add((i & 0x7FF) << 1);
                self.r[14] = self.r[15] | 1;
                self.r[15] = target & !1;
                self.thumb_branch_charge(m, 2);
            }
        }
    }

    fn thumb_alu<M: Mem>(&mut self, m: &mut M, i: u32) {
        let rd = (i & 7) as usize;
        let s = self.r[((i >> 3) & 7) as usize];
        let d = self.r[rd];
        let cin = self.flag_c();
        match (i >> 6) & 0xF {
            0 => self.r[rd] = self.t_nz(d & s),
            1 => self.r[rd] = self.t_nz(d ^ s),
            2 | 3 | 4 | 7 => {
                let ty = match (i >> 6) & 0xF {
                    2 => 0,
                    3 => 1,
                    4 => 2,
                    _ => 3,
                };
                let (r, c) = Cpu::shift(d, ty, s & 0xFF, cin);
                self.set_flag_c(c);
                self.r[rd] = self.t_nz(r);
                self.tick(m, 1);
            }
            5 => self.r[rd] = self.adcs(d, s),
            6 => self.r[rd] = self.sbcs(d, s),
            8 => {
                self.t_nz(d & s);
            }
            9 => self.r[rd] = self.subs(0, s),
            10 => {
                self.subs(d, s);
            }
            11 => {
                self.adds(d, s);
            }
            12 => self.r[rd] = self.t_nz(d | s),
            13 => {
                let r = d.wrapping_mul(s);
                self.r[rd] = self.t_nz(r);
                self.tick(m, if self.v5 { 2 } else { 3 });
            }
            14 => self.r[rd] = self.t_nz(d & !s),
            _ => self.r[rd] = self.t_nz(!s),
        }
    }

    fn thumb_hireg<M: Mem>(&mut self, m: &mut M, i: u32, a: u32) {
        let rd = (((i >> 4) & 8) | (i & 7)) as usize;
        let rs = ((i >> 3) & 0xF) as usize;
        let sv = self.get_reg(rs);
        match (i >> 8) & 3 {
            0 => {
                let v = self.get_reg(rd).wrapping_add(sv);
                if rd == 15 {
                    self.r[15] = v & !1;
                    self.thumb_branch_charge(m, 2);
                } else {
                    self.r[rd] = v;
                }
            }
            1 => {
                let d = self.get_reg(rd);
                self.subs(d, sv);
            }
            2 => {
                if rd == 15 {
                    self.r[15] = sv & !1;
                    self.thumb_branch_charge(m, 2);
                } else {
                    self.r[rd] = sv;
                }
            }
            _ => {
                if i & 0x80 != 0 {
                    // BLX register (v5)
                    if !self.v5 {
                        return self.undefined(m, a);
                    }
                    self.r[14] = self.r[15] | 1;
                }
                self.set_pc_state(sv);
                let sz = if sv & 1 != 0 { 2 } else { 4 };
                self.thumb_branch_charge(m, sz);
            }
        }
    }

    fn thumb_pushpop<M: Mem>(&mut self, m: &mut M, i: u32) {
        let list = i & 0xFF;
        let extra = i & 0x100 != 0;
        let n = list.count_ones() + extra as u32;
        if i & 0x0800 == 0 {
            // PUSH
            let mut addr = self.r[13].wrapping_sub(n * 4);
            self.r[13] = addr;
            for r in 0..8 {
                if list & (1 << r) != 0 {
                    self.str32(m, addr, self.r[r]);
                    addr = addr.wrapping_add(4);
                }
            }
            if extra {
                self.str32(m, addr, self.r[14]);
            }
            self.tick(m, n);
        } else {
            let mut addr = self.r[13];
            self.r[13] = addr.wrapping_add(n * 4);
            for r in 0..8 {
                if list & (1 << r) != 0 {
                    self.r[r] = self.ldr32_rot(m, addr);
                    addr = addr.wrapping_add(4);
                }
            }
            self.tick(m, n + 1);
            if extra {
                let v = self.ldr32_rot(m, addr);
                self.write_reg_pc(v);
                let sz = if self.cpsr & FLAG_T != 0 { 2 } else { 4 };
                self.thumb_branch_charge(m, sz);
            }
        }
    }

    fn thumb_ldmstm<M: Mem>(&mut self, m: &mut M, i: u32) {
        let rb = ((i >> 8) & 7) as usize;
        let list = i & 0xFF;
        let base = self.r[rb];
        let load = i & 0x0800 != 0;
        let (mut run, nbytes) = if list == 0 {
            (if self.v5 { 0 } else { 0x100 }, 0x40)
        } else {
            (list, list.count_ones() * 4)
        };
        let new_base = base.wrapping_add(nbytes);
        let mut addr = base & !3;
        let first = if list != 0 {
            list.trailing_zeros() as usize
        } else {
            16
        };
        let mut cnt = 0;
        if load {
            if list & (1 << rb) == 0 {
                self.r[rb] = new_base;
            }
            while run != 0 {
                let r = run.trailing_zeros() as usize;
                run &= run - 1;
                let v = self.ldr32_rot(m, addr);
                addr = addr.wrapping_add(4);
                cnt += 1;
                if r == 8 {
                    self.write_reg_pc(v);
                } else {
                    self.r[r] = v;
                }
            }
            self.tick(m, cnt + 1);
        } else {
            while run != 0 {
                let r = run.trailing_zeros() as usize;
                run &= run - 1;
                let v = if r == 8 {
                    self.r[15].wrapping_add(4)
                } else if r == rb && r != first {
                    new_base
                } else {
                    self.r[r]
                };
                self.str32(m, addr, v);
                addr = addr.wrapping_add(4);
                cnt += 1;
                if cnt == 1 {
                    self.r[rb] = new_base;
                }
            }
            if cnt == 0 {
                self.r[rb] = new_base;
            }
            self.tick(m, cnt);
        }
    }
}
