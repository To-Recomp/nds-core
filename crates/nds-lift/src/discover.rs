//! Recursive-descent code discovery over one memory image (ARM9 binary, an overlay or the ARM7
//! binary), plus the partitioning of the discovered code into basic blocks.
//!
//! Over-discovery is harmless for correctness: a block is always a faithful translation of the bytes
//! it was lifted from, and it is only used when the 4KB page it came from matches (page hash).

use crate::decode::*;

const F_ARM: u8 = 1;
const F_THUMB: u8 = 2;
const F_DATA: u8 = 4;
const F_LEAD_ARM: u8 = 8;
const F_LEAD_THUMB: u8 = 16;
/// Second halfword of a 4-byte instruction.
const F_COVER: u8 = 32;

pub const PAGE: u32 = 0x1000;
pub const MAX_BLOCK_INSNS: usize = 64;

#[derive(Clone)]
pub struct Image {
    pub name: String,
    pub base: u32,
    pub data: Vec<u8>,
    pub v5: bool,
}

#[derive(Clone, Debug)]
pub struct BlockSpec {
    /// Start pc with Thumb bit.
    pub pc: u32,
    pub insns: Vec<Insn>,
    /// Fall-through pc (with Thumb bit).
    pub next: u32,
}

impl BlockSpec {
    pub fn bytes(&self) -> u32 {
        self.insns.iter().map(|i| i.size).sum()
    }
}

#[derive(Default, Clone, Debug)]
pub struct Stats {
    pub arm_insns: usize,
    pub thumb_insns: usize,
    pub data_words: usize,
    pub spec_accepted: usize,
    pub spec_rejected: usize,
}

pub struct Discovery {
    pub img: Image,
    flags: Vec<u8>,
    log: Vec<(usize, u8)>,
    pub stats: Stats,
    /// Why the last speculative exploration was rejected: `(address, reason)`.
    pub last_reject: Option<(u32, &'static str)>,
}

fn valid_external(a: u32) -> bool {
    matches!(a >> 24, 1 | 2 | 3) || (a >> 20) == 0x037 || a >= 0xFFFF_0000
}

impl Discovery {
    pub fn new(img: Image) -> Self {
        let n = img.data.len() / 2 + 2;
        Discovery {
            img,
            flags: vec![0; n],
            log: Vec::new(),
            stats: Stats::default(),
            last_reject: None,
        }
    }

    #[inline]
    fn idx(&self, a: u32) -> Option<usize> {
        let o = a.checked_sub(self.img.base)? as usize;
        if o + 2 <= self.img.data.len() {
            Some(o / 2)
        } else {
            None
        }
    }
    pub fn contains(&self, a: u32) -> bool {
        self.idx(a).is_some()
    }
    pub fn rd16(&self, a: u32) -> Option<u16> {
        let o = a.checked_sub(self.img.base)? as usize;
        if o + 2 > self.img.data.len() {
            return None;
        }
        Some(u16::from_le_bytes([self.img.data[o], self.img.data[o + 1]]))
    }
    pub fn rd32(&self, a: u32) -> Option<u32> {
        let o = a.checked_sub(self.img.base)? as usize;
        if o + 4 > self.img.data.len() {
            return None;
        }
        Some(u32::from_le_bytes([
            self.img.data[o],
            self.img.data[o + 1],
            self.img.data[o + 2],
            self.img.data[o + 3],
        ]))
    }

    fn or_flag(&mut self, i: usize, f: u8) {
        if self.flags[i] & f != f {
            self.log.push((i, self.flags[i]));
            self.flags[i] |= f;
        }
    }

    pub fn decode_at(&self, a: u32, thumb: bool) -> Option<Insn> {
        if thumb {
            let w = self.rd16(a)? as u32;
            let next = if (a & (PAGE - 1)) <= PAGE - 4 {
                self.rd16(a + 2).map(|x| x as u32)
            } else {
                None
            };
            Some(decode_thumb(w, a, self.img.v5, next))
        } else {
            Some(decode_arm(self.rd32(a)?, a, self.img.v5))
        }
    }

    fn set_leader(&mut self, pc: u32) {
        if let Some(i) = self.idx(pc & !1) {
            self.or_flag(
                i,
                if pc & 1 != 0 {
                    F_LEAD_THUMB
                } else {
                    F_LEAD_ARM
                },
            );
        }
    }

    fn mark_data(&mut self, a: u32) {
        let a = a & !3;
        if let Some(i) = self.idx(a) {
            if self.flags[i] & (F_ARM | F_THUMB | F_COVER) == 0 && self.flags[i] & F_DATA == 0 {
                self.stats.data_words += 1;
            }
            self.or_flag(i, F_DATA);
            if i + 1 < self.flags.len() {
                self.or_flag(i + 1, F_DATA);
            }
        }
    }

    fn is_visited(&self, a: u32, thumb: bool) -> bool {
        self.idx(a).map_or(false, |i| {
            self.flags[i] & if thumb { F_THUMB } else { F_ARM } != 0
        })
    }

    /// Previous ARM word is `mov lr, pc` (call idiom before an indirect jump).
    fn prev_is_mov_lr_pc(&self, a: u32) -> bool {
        // `mov lr, pc` / `add lr, pc, #imm` right before the branch (return address = after the branch)
        let sets_lr = |w: u32| w & 0x0FFF_FFFF == 0x01A0_E00F || w & 0x0FFF_F000 == 0x028F_E000;
        a >= 4 && self.rd32(a - 4).map_or(false, sets_lr)
    }

    fn plausible_target(&self, w: u32) -> bool {
        let ok_align = w & 1 != 0 || w & 3 == 0;
        ok_align && self.contains(w & !1)
    }

    /// Number of table entries from a preceding `cmp rM, #N`, if present.
    fn table_len(&self, a: u32, rm: u32) -> Option<u32> {
        for k in 1..=3u32 {
            let w = self.rd32(a.wrapping_sub(4 * k))?;
            if w & 0x0FF0_0000 == 0x0350_0000 && (w >> 16) & 0xF == rm && w & 0xF00 == 0 {
                return Some((w & 0xFF) + 1);
            }
        }
        None
    }

    fn handle_table(&mut self, ins: &Insn, stack: &mut Vec<u32>) {
        let a = ins.addr;
        let rm = ins.raw & 0xF;
        let base = a.wrapping_add(8);
        let is_ldr = matches!(ins.op, Op::A(ArmOp::Single));
        let n = self.table_len(a, rm);
        if is_ldr {
            let mut k = 0u32;
            loop {
                if k >= n.unwrap_or(1024) {
                    break;
                }
                let ea = base.wrapping_add(4 * k);
                let Some(v) = self.rd32(ea) else { break };
                if !self.plausible_target(v) {
                    break;
                }
                if let Some(i) = self.idx(ea) {
                    if self.flags[i] & (F_ARM | F_THUMB | F_COVER) != 0 {
                        break;
                    }
                }
                self.mark_data(ea);
                self.push_target(stack, v);
                k += 1;
            }
        } else {
            let mut k = 0u32;
            loop {
                if k >= n.unwrap_or(256) {
                    break;
                }
                let ea = base.wrapping_add(4 * k);
                let Some(w) = self.rd32(ea) else { break };
                if n.is_none() && (w >> 24) & 0xF != 0xA {
                    break;
                }
                self.push_target(stack, ea);
                k += 1;
            }
        }
    }

    fn push_target(&mut self, stack: &mut Vec<u32>, t: u32) {
        if self.contains(t & !1) {
            self.set_leader(t);
            if !self.is_visited(t & !1, t & 1 != 0) {
                stack.push(t);
            }
        }
    }

    /// Explore code reachable from `entry` (bit0 = Thumb). `spec` = speculative: roll back everything
    /// and return false when the closure contains undefined encodings, runs into data, or jumps to
    /// implausible addresses. Non-speculative exploration never fails.
    pub fn explore(&mut self, entry: u32, spec: bool) -> bool {
        let log_start = self.log.len();
        let (arm0, thumb0, data0) = (
            self.stats.arm_insns,
            self.stats.thumb_insns,
            self.stats.data_words,
        );
        let mut stack = vec![entry];
        self.set_leader(entry);
        let mut ok = true;
        let mut count = 0usize;
        'outer: while let Some(pc) = stack.pop() {
            let thumb = pc & 1 != 0;
            let mut a = pc & !1;
            if !thumb && a & 3 != 0 {
                if spec {
                    self.last_reject = Some((pc, "misaligned ARM entry"));
                    ok = false;
                    break;
                }
                continue;
            }
            let mut first = true;
            loop {
                let Some(i) = self.idx(a) else {
                    if spec && !valid_external(a) {
                        self.last_reject = Some((a, "ran off the image into an invalid address"));
                        ok = false;
                        break 'outer;
                    }
                    break;
                };
                let fl = self.flags[i];
                if fl & (F_DATA | F_COVER) != 0 {
                    if spec {
                        self.last_reject = Some((a, "runs into data or code of another mode"));
                        ok = false;
                        break 'outer;
                    }
                    break;
                }
                let bit = if thumb { F_THUMB } else { F_ARM };
                if fl & bit != 0 {
                    if !first {
                        self.set_leader(a | thumb as u32);
                    }
                    break;
                }
                first = false;
                let Some(ins) = self.decode_at(a, thumb) else {
                    break;
                };
                if !thumb && self.idx(a + 2).is_none() {
                    break;
                }
                self.or_flag(i, bit);
                if ins.size == 4 {
                    self.or_flag(i + 1, F_COVER);
                }
                if thumb {
                    self.stats.thumb_insns += 1;
                } else {
                    self.stats.arm_insns += 1;
                }
                count += 1;
                if count > 200_000 {
                    break 'outer;
                }
                if let Some(l) = ins.lit {
                    if let Some(li) = self.idx(l) {
                        if self.flags[li] & (F_ARM | F_THUMB | F_COVER) == 0 {
                            self.mark_data(l);
                        }
                    }
                }
                let next = a.wrapping_add(ins.size);
                let st = thumb as u32;
                let always = ins.always();
                match ins.flow {
                    Flow::Seq => {
                        if ins.barrier {
                            self.set_leader(next | st);
                        }
                        a = next;
                    }
                    Flow::Jump(t) => {
                        if spec && !self.contains(t & !1) && !valid_external(t) {
                            self.last_reject = Some((t, "jump to an implausible address"));
                            ok = false;
                            break 'outer;
                        }
                        self.push_target(&mut stack, t);
                        if always {
                            break;
                        }
                        a = next;
                    }
                    Flow::Call(t) => {
                        if spec && !self.contains(t & !1) && !valid_external(t) {
                            self.last_reject = Some((t, "call to an implausible address"));
                            ok = false;
                            break 'outer;
                        }
                        self.push_target(&mut stack, t);
                        self.set_leader(next | st);
                        a = next;
                    }
                    Flow::Indirect => {
                        if !always {
                            a = next;
                        } else if !thumb && self.prev_is_mov_lr_pc(a) {
                            self.set_leader(next | st);
                            a = next;
                        } else {
                            break;
                        }
                    }
                    Flow::IndirectCall | Flow::Swi => {
                        self.set_leader(next | st);
                        a = next;
                    }
                    Flow::Stop => {
                        if spec {
                            self.last_reject = Some((a, "undefined or stop instruction"));
                            ok = false;
                            break 'outer;
                        }
                        break;
                    }
                    Flow::Table => {
                        self.handle_table(&ins, &mut stack);
                        if always {
                            break;
                        }
                        a = next;
                    }
                }
            }
        }
        if spec && (!ok || count < 2) {
            while self.log.len() > log_start {
                let (i, old) = self.log.pop().unwrap();
                self.flags[i] = old;
            }
            self.stats.arm_insns = arm0;
            self.stats.thumb_insns = thumb0;
            self.stats.data_words = data0;
            self.stats.spec_rejected += 1;
            return false;
        }
        if spec {
            self.stats.spec_accepted += 1;
        }
        self.log.truncate(log_start);
        // keep the log small in non-speculative mode as well
        if !spec {
            self.log.clear();
        }
        true
    }

    fn is_code_or_data(&self, i: usize) -> bool {
        self.flags[i] & (F_ARM | F_THUMB | F_COVER | F_DATA) != 0
    }

    /// Words in the image that look like pointers to code inside the image (not already code).
    fn candidate_words(&self) -> Vec<u32> {
        let mut v = Vec::new();
        let n = self.img.data.len() / 4;
        for k in 0..n {
            let a = self.img.base + (k * 4) as u32;
            let i = k * 2;
            if self.flags[i] & (F_ARM | F_THUMB | F_COVER) != 0
                || self.flags[i + 1] & (F_THUMB | F_COVER) != 0
            {
                continue;
            }
            let w = u32::from_le_bytes([
                self.img.data[k * 4],
                self.img.data[k * 4 + 1],
                self.img.data[k * 4 + 2],
                self.img.data[k * 4 + 3],
            ]);
            let _ = a;
            if self.plausible_target(w) {
                v.push(w);
            }
        }
        v
    }

    /// Try every pointer-like word (and `extra` pointers found in other images) as a code entry.
    pub fn scan_pointers(&mut self, extra: &[u32]) -> usize {
        let mut cands = self.candidate_words();
        cands.extend(extra.iter().copied().filter(|&w| self.plausible_target(w)));
        cands.sort_unstable();
        cands.dedup();
        let mut added = 0;
        for w in cands {
            if self.is_visited(w & !1, w & 1 != 0) {
                continue;
            }
            let Some(i) = self.idx(w & !1) else { continue };
            if self.is_code_or_data(i) {
                continue;
            }
            if self.explore(w, true) {
                added += 1;
            }
        }
        added
    }

    /// Function prologue heuristics in the gaps: `stmfd sp!, {..., lr}` and Thumb `push {..., lr}`.
    pub fn scan_prologues(&mut self) -> usize {
        let mut added = 0;
        let n = self.img.data.len() / 2;
        let mut i = 0;
        while i < n {
            if self.is_code_or_data(i) {
                i += 1;
                continue;
            }
            let a = self.img.base + (i * 2) as u32;
            let hw = u16::from_le_bytes([self.img.data[i * 2], self.img.data[i * 2 + 1]]);
            if a & 3 == 0 && i + 1 < n && !self.is_code_or_data(i + 1) {
                let w = hw as u32
                    | (u16::from_le_bytes([self.img.data[i * 2 + 2], self.img.data[i * 2 + 3]])
                        as u32)
                        << 16;
                if w & 0xFFFF_4000 == 0xE92D_4000 && self.explore(a, true) {
                    added += 1;
                    i += 1;
                    continue;
                }
            }
            if hw & 0xFF00 == 0xB500 && self.explore(a | 1, true) {
                added += 1;
            }
            i += 1;
        }
        added
    }

    /// Partition everything discovered into blocks.
    pub fn blocks(&self, max_insns: usize) -> Vec<BlockSpec> {
        let mut starts: Vec<u32> = Vec::new();
        for (i, &f) in self.flags.iter().enumerate() {
            let a = self.img.base + (i * 2) as u32;
            if f & F_LEAD_ARM != 0 && f & F_ARM != 0 {
                starts.push(a);
            }
            if f & F_LEAD_THUMB != 0 && f & F_THUMB != 0 {
                starts.push(a | 1);
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        let mut work = starts;
        while let Some(pc) = work.pop() {
            if !seen.insert(pc) {
                continue;
            }
            let thumb = pc & 1 != 0;
            let mut a = pc & !1;
            let page = a & !(PAGE - 1);
            let mut insns: Vec<Insn> = Vec::new();
            let mut next = pc;
            loop {
                let Some(i) = self.idx(a) else {
                    next = a | thumb as u32;
                    break;
                };
                let bit = if thumb { F_THUMB } else { F_ARM };
                let lead = if thumb { F_LEAD_THUMB } else { F_LEAD_ARM };
                if !insns.is_empty() && (self.flags[i] & lead != 0 || self.flags[i] & bit == 0) {
                    next = a | thumb as u32;
                    break;
                }
                if self.flags[i] & bit == 0 {
                    break;
                }
                if !insns.is_empty() && a & !(PAGE - 1) != page {
                    next = a | thumb as u32;
                    if self.flags[i] & bit != 0 {
                        work.push(next);
                    }
                    break;
                }
                let Some(ins) = self.decode_at(a, thumb) else {
                    break;
                };
                insns.push(ins);
                next = a.wrapping_add(ins.size) | thumb as u32;
                if ins.is_term() && ins.always() {
                    // flow-ending: leaders after calls/SWIs are registered separately
                    break;
                }
                a = a.wrapping_add(ins.size);
                if insns.len() >= max_insns {
                    if self.idx(a).map_or(false, |j| self.flags[j] & bit != 0) {
                        work.push(a | thumb as u32);
                    }
                    break;
                }
            }
            if !insns.is_empty() {
                out.push(BlockSpec { pc, insns, next });
            }
        }
        out.sort_by_key(|b| b.pc);
        out
    }

    pub fn leader_count(&self) -> usize {
        self.flags
            .iter()
            .filter(|&&f| f & (F_LEAD_ARM | F_LEAD_THUMB) != 0)
            .count()
    }
}

/// Convenience used by tests and the generator: run the full pipeline on an image.
pub fn discover(img: Image, entries: &[u32], extra_ptrs: &[u32], heuristics: bool) -> Discovery {
    let mut d = Discovery::new(img);
    for &e in entries {
        if d.contains(e & !1) {
            d.explore(e, false);
        }
    }
    if heuristics {
        for _ in 0..4 {
            let a = d.scan_pointers(extra_ptrs);
            let b = d.scan_prologues();
            if a + b == 0 {
                break;
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(base: u32, words: &[u32], v5: bool) -> Image {
        let mut data = Vec::new();
        for w in words {
            data.extend_from_slice(&w.to_le_bytes());
        }
        Image {
            name: "t".into(),
            base,
            data,
            v5,
        }
    }

    #[test]
    fn literal_pool_not_decoded_and_calls_followed() {
        // 0x1000: ldr r0,[pc,#4]   (pool at 0x100C)
        // 0x1004: bl 0x1010
        // 0x1008: bx lr
        // 0x100C: .word 0xE1A00000 (looks like code, is data)
        // 0x1010: mov r0,#1 ; bx lr
        let d = discover(
            img(
                0x1000,
                &[
                    0xE59F_0004,
                    0xEB00_0001,
                    0xE12F_FF1E,
                    0xE1A0_0000,
                    0xE3A0_0001,
                    0xE12F_FF1E,
                ],
                true,
            ),
            &[0x1000],
            &[],
            false,
        );
        let blocks = d.blocks(64);
        let starts: Vec<u32> = blocks.iter().map(|b| b.pc).collect();
        assert_eq!(starts, vec![0x1000, 0x1008, 0x1010]);
        assert_eq!(blocks[0].insns.len(), 2); // ldr, bl
        assert!(!blocks
            .iter()
            .any(|b| b.insns.iter().any(|i| i.addr == 0x100C)));
    }

    #[test]
    fn arm_jump_table_via_ldr_pc() {
        // cmp r0,#1 ; ldrls pc,[pc,r0,lsl #2] ; b default ; .word T0, T1 ; T0: mov r0,#0; bx lr ; T1 ...
        let words = [
            0xE350_0001, // 0x2000 cmp r0,#1
            0x979F_F100, // 0x2004 ldrls pc,[pc,r0,lsl #2]
            0xEA00_0005, // 0x2008 b 0x2024 (default)
            0x0000_201C, // 0x200C table[0]
            0x0000_2020, // 0x2010 table[1]
            0xE1A0_0000, // 0x2014 (filler)
            0xE1A0_0000, // 0x2018
            0xE3A0_0000, // 0x201C T0: mov r0,#0
            0xE12F_FF1E, // 0x2020 T1: bx lr
            0xE12F_FF1E, // 0x2024 default: bx lr
        ];
        let d = discover(img(0x2000, &words, true), &[0x2000], &[], false);
        let blocks = d.blocks(64);
        let starts: Vec<u32> = blocks.iter().map(|b| b.pc).collect();
        assert!(
            starts.contains(&0x201C) && starts.contains(&0x2020) && starts.contains(&0x2024),
            "{starts:x?}"
        );
        assert!(!starts.contains(&0x200C));
    }

    #[test]
    fn thumb_and_interworking() {
        // ARM: blx 0x3010 (thumb) ; bx lr .. thumb at 0x3010: push {lr}; pop {pc}
        // blx imm at 0x3000 => target = 0x3008 + off + h ; choose off so target = 0x3010: off=8 -> imm24=2, h=0
        let words = [0xFA00_0002, 0xE12F_FF1E, 0, 0, 0xBD00_B500];
        let d = discover(img(0x3000, &words, true), &[0x3000], &[], false);
        let blocks = d.blocks(64);
        assert!(
            blocks.iter().any(|b| b.pc == 0x3011 && b.insns.len() == 2),
            "{:?}",
            blocks.iter().map(|b| b.pc).collect::<Vec<_>>()
        );
    }

    #[test]
    fn blocks_never_cross_pages() {
        // 0x1FF8: 4 movs then straight into next page
        let mut words = vec![0xE1A0_0000u32; 0x1000 / 4];
        words.push(0xE12F_FF1E);
        let d = discover(img(0x1000, &words, true), &[0x1FF8], &[], false);
        for b in d.blocks(64) {
            let first = b.insns[0].addr & !0xFFF;
            assert!(b.insns.iter().all(|i| i.addr & !0xFFF == first));
        }
    }

    #[test]
    fn speculative_rejects_garbage() {
        // 0xFFFFFFFF words are undefined in ARM state
        let d_words = [0xFFFF_FFFFu32; 8];
        let mut d = Discovery::new(img(0x4000, &d_words, true));
        assert!(!d.explore(0x4000, true));
        assert_eq!(d.blocks(64).len(), 0);
    }

    #[test]
    fn return_address_after_manual_link_is_a_block() {
        // 0x5000: add lr,pc,#0 ; bx r0 ; 0x5008: mov r1,#1 ; bx lr   (call through a register)
        let words = [0xE28F_E000, 0xE12F_FF10, 0xE3A0_1001, 0xE12F_FF1E];
        let d = discover(img(0x5000, &words, false), &[0x5000], &[], false);
        let starts: Vec<u32> = d.blocks(64).iter().map(|b| b.pc).collect();
        assert!(starts.contains(&0x5008), "{starts:x?}");
    }

    #[test]
    fn two_instruction_thumb_stub_is_accepted_speculatively() {
        // swi 6 ; bx lr
        let mut d = Discovery::new(img(0x6000, &[0x4770_DF06], false));
        assert!(d.explore(0x6001, true));
        // swi ends a block (the HLE may halt); the bx lr after it is its own block
        let starts: Vec<u32> = d.blocks(64).iter().map(|b| b.pc).collect();
        assert_eq!(starts, vec![0x6001, 0x6003]);
    }
}
