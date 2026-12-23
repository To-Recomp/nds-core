//! Sound unit. Owner: SPU. See docs/DESIGN.md.
//!
//! API (fixed contract with SYS):
//! * `Spu::new()`
//! * `read_reg(off, size)` / `write_reg(off, size, val)`: `off` relative to 0x04000400 (ARM7 bus).
//! * `run_to(now, mem)`: `now` is in ARM9-cycle units (67.028 MHz). One output sample (32768 Hz,
//!   i.e. 1024 ARM7/bus cycles) is produced every `UNITS_PER_SAMPLE` = 2048 units.
//!   NOTE: the DESIGN text says "1024 units"; 1 bus cycle = 2 units, so the exact period is 2048.
//! * `drain(out)`: appends interleaved L,R i16.
//!
//! Channel timer: a channel advances one sample every `(0x10000 - TIMER)` ticks of
//! the 16.757 MHz channel clock (= 2 bus cycles = 4 units).

use crate::iface::{Arm7Read, Arm7Write};

/// Combined read+write view of ARM7 memory.
pub trait ArmMem: Arm7Read + Arm7Write {}
impl<T: Arm7Read + Arm7Write> ArmMem for T {}

/// ARM9-cycle units per output sample (1024 bus cycles).
pub const UNITS_PER_SAMPLE: u64 = 2048;
/// Channel-clock ticks per output sample.
const TICKS_PER_SAMPLE: i64 = 512;

const IDX_TAB: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
const STEP_TAB: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

const REG_SIZE: usize = 0x120;
const SOUNDCNT: usize = 0x100;
const SOUNDBIAS: usize = 0x104;
const CAP_CNT: [usize; 2] = [0x108, 0x109];
const CAP_DAD: [usize; 2] = [0x110, 0x118];
const CAP_LEN: [usize; 2] = [0x114, 0x11C];

#[derive(Clone, Copy, Default)]
struct Chan {
    /// Remaining channel-clock ticks until the next sample step.
    ticks_left: i64,
    /// Position: bytes/samples (PCM8/16: samples; ADPCM: nibbles incl. header).
    pos: u32,
    /// Current held sample (16-bit scale).
    sample: i32,
    held: bool,
    psg_pos: u32,
    lfsr: u32,
    pred: i32,
    index: i32,
    loop_pred: i32,
    loop_index: i32,
    /// Output after volume/divider (pre-pan).
    out: i32,
}

#[derive(Clone, Copy, Default)]
struct Cap {
    /// Remaining channel-clock ticks until the next captured sample (paced by channel 1/3's timer).
    ticks_left: i64,
    pos: u32,
    /// Pending PCM8 byte (low) awaiting its pair.
    pending: u8,
}

pub struct Spu {
    regs: [u8; REG_SIZE],
    ch: [Chan; 16],
    cap: [Cap; 2],
    next_sample: u64,
    out: Vec<i16>,
}

impl Default for Spu {
    fn default() -> Self {
        Self::new()
    }
}

fn rd32(regs: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([regs[o], regs[o + 1], regs[o + 2], regs[o + 3]])
}

impl Spu {
    pub fn new() -> Self {
        let mut regs = [0u8; REG_SIZE];
        regs[SOUNDBIAS + 1] = 0x02;
        Spu {
            regs,
            ch: [Chan::default(); 16],
            cap: [Cap::default(); 2],
            next_sample: 0,
            out: Vec::new(),
        }
    }

    /// `off` relative to 0x04000400 on the ARM7 bus. size = 1/2/4.
    pub fn read_reg(&self, off: u32, size: u8) -> u32 {
        let off = off as usize;
        let n = match size {
            1 => 1,
            2 => 2,
            _ => 4,
        };
        if off + n > REG_SIZE {
            return 0;
        }
        let mut v = 0u32;
        for i in 0..n {
            v |= (self.regs[off + i] as u32) << (8 * i);
        }
        v
    }

    pub fn write_reg(&mut self, off: u32, size: u8, val: u32) {
        let off = off as usize;
        let n = match size {
            1 => 1,
            2 => 2,
            _ => 4,
        };
        if off + n > REG_SIZE {
            return;
        }
        let old_ch = if off < 0x100 {
            rd32(&self.regs, off & !0xF)
        } else {
            0
        };
        let old_cap = [self.regs[CAP_CNT[0]], self.regs[CAP_CNT[1]]];
        for i in 0..n {
            self.regs[off + i] = (val >> (8 * i)) as u8;
        }
        if off < 0x100 {
            let base = off & !0xF;
            let c = base >> 4;
            // sanitize
            let w = base + 4;
            let s = rd32(&self.regs, w) & 0x07FF_FFFF;
            self.regs[w..w + 4].copy_from_slice(&s.to_le_bytes());
            let l = rd32(&self.regs, base + 12) & 0x003F_FFFF;
            self.regs[base + 12..base + 16].copy_from_slice(&l.to_le_bytes());
            let new = rd32(&self.regs, base);
            if (new ^ old_ch) & 0x8000_0000 != 0 {
                if new & 0x8000_0000 != 0 {
                    self.start_channel(c);
                } else {
                    self.ch[c].held = false;
                    self.ch[c].sample = 0;
                }
            }
        } else {
            let m = u16::from_le_bytes([self.regs[SOUNDCNT], self.regs[SOUNDCNT + 1]]) & 0xBF7F;
            self.regs[SOUNDCNT..SOUNDCNT + 2].copy_from_slice(&m.to_le_bytes());
            self.regs[SOUNDCNT + 2] = 0;
            self.regs[SOUNDCNT + 3] = 0;
            let b = u16::from_le_bytes([self.regs[SOUNDBIAS], self.regs[SOUNDBIAS + 1]]) & 0x3FF;
            self.regs[SOUNDBIAS..SOUNDBIAS + 2].copy_from_slice(&b.to_le_bytes());
            self.regs[SOUNDBIAS + 2] = 0;
            self.regs[SOUNDBIAS + 3] = 0;
            for k in 0..2 {
                self.regs[CAP_CNT[k]] &= 0x8F;
                let d = rd32(&self.regs, CAP_DAD[k]) & 0x07FF_FFFC;
                self.regs[CAP_DAD[k]..CAP_DAD[k] + 4].copy_from_slice(&d.to_le_bytes());
                self.regs[CAP_LEN[k] + 2] = 0;
                self.regs[CAP_LEN[k] + 3] = 0;
                if (self.regs[CAP_CNT[k]] ^ old_cap[k]) & 0x80 != 0
                    && self.regs[CAP_CNT[k]] & 0x80 != 0
                {
                    self.cap[k] = Cap {
                        ticks_left: self.period(2 * k + 1),
                        ..Cap::default()
                    };
                }
            }
        }
    }

    /// Debug: one line per channel (active ones) plus SOUNDCNT/SOUNDBIAS.
    pub fn debug_dump(&self) -> String {
        let mut o = format!(
            "SOUNDCNT={:04x} SOUNDBIAS={:03x} cap0={:02x} cap1={:02x}\n",
            self.read_reg(SOUNDCNT as u32, 2),
            self.read_reg(SOUNDBIAS as u32, 2),
            self.regs[CAP_CNT[0]],
            self.regs[CAP_CNT[1]]
        );
        for c in 0..16 {
            let cnt = self.cnt(c);
            if cnt & 0x8000_0000 == 0 && !self.ch[c].held {
                continue;
            }
            o += &format!(
                "  ch{c:2} cnt={cnt:08x} (vol={} div={} hold={} pan={} dut={} rep={} fmt={}) src={:07x} timer={:04x} ls={:x} len={:x} pos={} sample={} out={}\n",
                cnt & 0x7F,
                (cnt >> 8) & 3,
                (cnt >> 15) & 1,
                (cnt >> 16) & 0x7F,
                (cnt >> 24) & 7,
                (cnt >> 27) & 3,
                (cnt >> 29) & 3,
                self.src(c),
                self.timer(c),
                self.loopstart(c),
                self.length(c),
                self.ch[c].pos,
                self.ch[c].sample,
                self.ch[c].out
            );
        }
        o
    }

    fn cnt(&self, c: usize) -> u32 {
        rd32(&self.regs, c * 16)
    }
    fn src(&self, c: usize) -> u32 {
        rd32(&self.regs, c * 16 + 4)
    }
    fn timer(&self, c: usize) -> u32 {
        u16::from_le_bytes([self.regs[c * 16 + 8], self.regs[c * 16 + 9]]) as u32
    }
    fn loopstart(&self, c: usize) -> u32 {
        u16::from_le_bytes([self.regs[c * 16 + 10], self.regs[c * 16 + 11]]) as u32
    }
    fn length(&self, c: usize) -> u32 {
        rd32(&self.regs, c * 16 + 12) & 0x3F_FFFF
    }
    fn period(&self, c: usize) -> i64 {
        0x10000 - self.timer(c) as i64
    }
    fn stop(&mut self, c: usize) {
        let v = self.cnt(c) & 0x7FFF_FFFF;
        self.regs[c * 16..c * 16 + 4].copy_from_slice(&v.to_le_bytes());
        self.ch[c].held = v & 0x8000 != 0;
        if !self.ch[c].held {
            self.ch[c].sample = 0;
        }
    }

    fn start_channel(&mut self, c: usize) {
        let period = self.period(c);
        let ch = &mut self.ch[c];
        ch.ticks_left = period;
        ch.pos = 0;
        ch.held = false;
        ch.sample = 0;
        ch.psg_pos = 0;
        ch.lfsr = 0x7FFF;
        ch.pred = 0;
        ch.index = 0;
        let format = (self.cnt(c) >> 29) & 3;
        if format == 2 {
            // ADPCM header is read lazily at the first step (pos == 0).
            self.ch[c].pos = 0;
        }
        if format != 3 && self.length(c) == 0 && self.loopstart(c) == 0 {
            self.stop(c);
        }
    }

    /// Advance a channel by one sample step.
    fn step_channel(&mut self, c: usize, mem: &mut dyn ArmMem) {
        let cnt = self.cnt(c);
        let format = (cnt >> 29) & 3;
        let repeat = (cnt >> 27) & 3;
        let src = self.src(c);
        let ls = self.loopstart(c);
        let len = self.length(c);
        let total_words = ls + len;
        match format {
            0 => {
                let total = total_words.wrapping_mul(4);
                let v = mem.read8(src.wrapping_add(self.ch[c].pos) & 0x0FFF_FFFF) as i8 as i32;
                self.ch[c].sample = v << 8;
                self.ch[c].pos += 1;
                if self.ch[c].pos >= total {
                    self.end_of_data(c, repeat, ls.wrapping_mul(4), len);
                }
            }
            1 => {
                let total = total_words.wrapping_mul(2);
                let a = src.wrapping_add(self.ch[c].pos.wrapping_mul(2)) & 0x0FFF_FFFE;
                self.ch[c].sample = mem.read16(a) as i16 as i32;
                self.ch[c].pos += 1;
                if self.ch[c].pos >= total {
                    self.end_of_data(c, repeat, ls.wrapping_mul(2), len);
                }
            }
            2 => {
                if self.ch[c].pos == 0 {
                    let h = mem.read32(src & 0x0FFF_FFFC);
                    let ch = &mut self.ch[c];
                    ch.pred = h as u16 as i16 as i32;
                    ch.index = (((h >> 16) & 0x7F) as i32).min(88);
                    ch.sample = ch.pred;
                    ch.pos = 8;
                }
                let loop_pos = (ls.wrapping_mul(8)).max(8);
                let total = total_words.wrapping_mul(8);
                let pos = self.ch[c].pos;
                if pos == loop_pos {
                    let ch = &mut self.ch[c];
                    ch.loop_pred = ch.pred;
                    ch.loop_index = ch.index;
                }
                let word = mem.read32(src.wrapping_add((pos >> 3).wrapping_mul(4)) & 0x0FFF_FFFC);
                let n = ((word >> ((pos & 7) * 4)) & 0xF) as i32;
                let ch = &mut self.ch[c];
                let step = STEP_TAB[ch.index as usize];
                let mut diff = step >> 3;
                if n & 1 != 0 {
                    diff += step >> 2;
                }
                if n & 2 != 0 {
                    diff += step >> 1;
                }
                if n & 4 != 0 {
                    diff += step;
                }
                ch.pred = if n & 8 != 0 {
                    ch.pred - diff
                } else {
                    ch.pred + diff
                }
                .clamp(-0x7FFF, 0x7FFF);
                ch.index = (ch.index + IDX_TAB[(n & 7) as usize]).clamp(0, 88);
                ch.sample = ch.pred;
                ch.pos = pos + 1;
                if ch.pos >= total {
                    if repeat == 2 || len == 0 {
                        self.stop(c);
                    } else {
                        let ch = &mut self.ch[c];
                        ch.pos = loop_pos;
                        ch.pred = ch.loop_pred;
                        ch.index = ch.loop_index;
                    }
                }
            }
            _ => {
                if c >= 14 {
                    let ch = &mut self.ch[c];
                    let carry = ch.lfsr & 1;
                    ch.lfsr >>= 1;
                    if carry != 0 {
                        ch.lfsr ^= 0x6000;
                        ch.sample = -0x7FFF;
                    } else {
                        ch.sample = 0x7FFF;
                    }
                } else if c >= 8 {
                    let duty = (cnt >> 24) & 7;
                    let ch = &mut self.ch[c];
                    let p = ch.psg_pos & 7;
                    ch.sample = if duty != 7 && p >= 7 - duty {
                        0x7FFF
                    } else {
                        -0x7FFF
                    };
                    ch.psg_pos = (p + 1) & 7;
                } else {
                    self.ch[c].sample = 0;
                }
            }
        }
    }

    fn end_of_data(&mut self, c: usize, repeat: u32, loop_pos: u32, len: u32) {
        if repeat == 2 || len == 0 {
            self.stop(c);
        } else {
            self.ch[c].pos = loop_pos;
        }
    }

    pub fn run_to(&mut self, now: u64, mem: &mut dyn ArmMem) {
        while self.next_sample <= now {
            self.next_sample += UNITS_PER_SAMPLE;
            self.gen_sample(mem);
        }
    }

    fn gen_sample(&mut self, mem: &mut dyn ArmMem) {
        let mut lp = [0i32; 16];
        let mut rp = [0i32; 16];
        for c in 0..16 {
            if self.cnt(c) & 0x8000_0000 != 0 {
                let mut budget = TICKS_PER_SAMPLE;
                loop {
                    if self.cnt(c) & 0x8000_0000 == 0 {
                        break;
                    }
                    let tl = self.ch[c].ticks_left;
                    if tl > budget {
                        self.ch[c].ticks_left = tl - budget;
                        break;
                    }
                    budget -= tl;
                    self.ch[c].ticks_left = self.period(c);
                    self.step_channel(c, mem);
                }
            }
            let cnt = self.cnt(c);
            let active = cnt & 0x8000_0000 != 0 || self.ch[c].held;
            let mut out = 0;
            if active {
                let mut vol = (cnt & 0x7F) as i32;
                if vol == 127 {
                    vol = 128;
                }
                let sh = match (cnt >> 8) & 3 {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    _ => 4,
                };
                out = ((self.ch[c].sample * vol) >> 7) >> sh;
            }
            self.ch[c].out = out;
        }
        // capture "add" mode: channel 1 / 3 output includes channel 0 / 2 output.
        let mut raw = [0i32; 16];
        for c in 0..16 {
            raw[c] = self.ch[c].out;
        }
        for k in 0..2 {
            if self.regs[CAP_CNT[k]] & 1 != 0 {
                self.ch[2 * k + 1].out += raw[2 * k];
            }
        }
        for c in 0..16 {
            let mut pan = ((self.cnt(c) >> 16) & 0x7F) as i32;
            if pan == 127 {
                pan = 128;
            }
            let o = self.ch[c].out;
            lp[c] = (o * (128 - pan)) >> 7;
            rp[c] = (o * pan) >> 7;
        }

        let sc = u16::from_le_bytes([self.regs[SOUNDCNT], self.regs[SOUNDCNT + 1]]) as u32;
        let mut ml = 0i32;
        let mut mr = 0i32;
        // Capture source "mixer": channels 1 and 3 play the capture buffers back (reverb), so recording
        // them would feed the loop onto itself; the capture sees the mix without them.
        let mut cml = 0i32;
        let mut cmr = 0i32;
        for c in 0..16 {
            if c != 1 && c != 3 {
                cml += lp[c];
                cmr += rp[c];
            }
            if (c == 1 && sc & 0x1000 != 0) || (c == 3 && sc & 0x2000 != 0) {
                continue;
            }
            ml += lp[c];
            mr += rp[c];
        }
        let pick = |sel: u32, mix: i32, a: i32, b: i32| match sel {
            0 => mix,
            1 => a,
            2 => b,
            _ => a + b,
        };
        let l = pick((sc >> 8) & 3, ml, lp[1], lp[3]);
        let r = pick((sc >> 10) & 3, mr, rp[1], rp[3]);
        let mut mv = (sc & 0x7F) as i32;
        if mv == 127 {
            mv = 128;
        }
        let l = ((l.clamp(-0x7FFF_FF, 0x7FFF_FF) * mv) >> 7).clamp(-0x8000, 0x7FFF);
        let r = ((r.clamp(-0x7FFF_FF, 0x7FFF_FF) * mv) >> 7).clamp(-0x8000, 0x7FFF);

        // Captures: one sample per tick of the associated channel's (1 / 3) timer.
        for k in 0..2 {
            if self.regs[CAP_CNT[k]] & 0x80 != 0 {
                let ccnt = self.regs[CAP_CNT[k]];
                let src = if k == 0 { cml } else { cmr };
                let v = if ccnt & 2 != 0 {
                    raw[2 * k]
                } else {
                    (src.clamp(-0x7FFF_FF, 0x7FFF_FF) * mv) >> 7
                }
                .clamp(-0x8000, 0x7FFF);
                let mut budget = TICKS_PER_SAMPLE;
                while self.regs[CAP_CNT[k]] & 0x80 != 0 {
                    let tl = self.cap[k].ticks_left;
                    if tl > budget {
                        self.cap[k].ticks_left = tl - budget;
                        break;
                    }
                    budget -= tl;
                    self.cap[k].ticks_left = self.period(2 * k + 1);
                    self.capture_write(k, v, mem);
                }
            }
        }

        let (ol, or) = if sc & 0x8000 != 0 {
            let bias = (u16::from_le_bytes([self.regs[SOUNDBIAS], self.regs[SOUNDBIAS + 1]])
                & 0x3FF) as i32;
            let d = (bias - 0x200) * 64;
            let f = |v: i32| ((v + d).clamp(-0x8000, 0x7FFF) - d).clamp(-0x8000, 0x7FFF) as i16;
            (f(l), f(r))
        } else {
            (0, 0)
        };
        self.out.push(ol);
        self.out.push(or);
    }

    fn capture_write(&mut self, k: usize, v: i32, mem: &mut dyn ArmMem) {
        let ccnt = self.regs[CAP_CNT[k]];
        let dad = rd32(&self.regs, CAP_DAD[k]) & 0x07FF_FFFC;
        let mut len =
            u16::from_le_bytes([self.regs[CAP_LEN[k]], self.regs[CAP_LEN[k] + 1]]) as u32 * 4;
        if len == 0 {
            len = 4;
        }
        let pcm8 = ccnt & 8 != 0;
        let cap = &mut self.cap[k];
        let addr = dad.wrapping_add(cap.pos) & 0x0FFF_FFFF;
        if pcm8 {
            let b = ((v >> 8) as i8) as u8;
            if cap.pos & 1 == 0 {
                cap.pending = b;
            } else {
                mem.write16(addr & !1, cap.pending as u16 | ((b as u16) << 8));
            }
            cap.pos += 1;
        } else {
            mem.write16(addr & !1, v as i16 as u16);
            cap.pos += 2;
        }
        if cap.pos >= len {
            cap.pos = 0;
            if ccnt & 4 != 0 {
                self.regs[CAP_CNT[k]] &= 0x7F;
            }
        }
    }

    /// Append interleaved L,R i16 samples produced since last call.
    pub fn drain(&mut self, out: &mut Vec<i16>) {
        out.extend_from_slice(&self.out);
        self.out.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestMem {
        d: Vec<u8>,
    }
    impl Arm7Read for TestMem {
        fn read8(&mut self, a: u32) -> u8 {
            self.d.get(a as usize).copied().unwrap_or(0)
        }
        fn read16(&mut self, a: u32) -> u16 {
            self.read8(a) as u16 | (self.read8(a + 1) as u16) << 8
        }
        fn read32(&mut self, a: u32) -> u32 {
            self.read16(a) as u32 | (self.read16(a + 2) as u32) << 16
        }
    }
    impl Arm7Write for TestMem {
        fn write16(&mut self, a: u32, v: u16) {
            self.d[a as usize] = v as u8;
            self.d[a as usize + 1] = (v >> 8) as u8;
        }
        fn write32(&mut self, a: u32, v: u32) {
            self.write16(a, v as u16);
            self.write16(a + 2, (v >> 16) as u16);
        }
    }

    fn setup(c: u32, cnt: u32, src: u32, timer: u32, ls: u32, len: u32) -> Spu {
        let mut s = Spu::new();
        s.write_reg(0x100, 2, 0x8000 | 127);
        let b = c * 16;
        s.write_reg(b + 4, 4, src);
        s.write_reg(b + 8, 2, timer);
        s.write_reg(b + 10, 2, ls);
        s.write_reg(b + 12, 4, len);
        s.write_reg(b, 4, cnt | 0x8000_0000);
        s
    }

    fn run_samples(s: &mut Spu, mem: &mut TestMem, n: u64) -> Vec<i16> {
        s.run_to(n * UNITS_PER_SAMPLE - 1, mem);
        let mut o = Vec::new();
        s.drain(&mut o);
        o
    }

    #[test]
    fn pcm8_loop() {
        let mut mem = TestMem { d: vec![0; 64] };
        // 4 samples at 0x10: 10, 20, 30, 40; period 512 ticks = 1 output sample per step.
        mem.d[0x10..0x14].copy_from_slice(&[10, 20, 30, 40]);
        let mut s = setup(0, 127 | (1 << 27), 0x10, 0x10000 - 512, 0, 1);
        let o = run_samples(&mut s, &mut mem, 9);
        let l: Vec<i16> = o.chunks(2).map(|c| c[0]).collect();
        // pan 0 => all left, vol 127->128 => unity.
        assert_eq!(l[0], 10 << 8);
        assert_eq!(l[1], 20 << 8);
        assert_eq!(l[3], 40 << 8);
        assert_eq!(l[4], 10 << 8);
        assert_eq!(l[8], 10 << 8);
    }

    #[test]
    fn timer_stepping() {
        let mut mem = TestMem { d: vec![0; 64] };
        mem.d[0x10..0x18].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        // period 256 ticks => 2 steps per output sample.
        let mut s = setup(0, 127 | (1 << 27), 0x10, 0x10000 - 256, 0, 2);
        let o = run_samples(&mut s, &mut mem, 3);
        let l: Vec<i16> = o.chunks(2).map(|c| c[0]).collect();
        assert_eq!(l, vec![2 << 8, 4 << 8, 6 << 8]);
    }

    #[test]
    fn psg_duty() {
        let mut mem = TestMem { d: vec![0; 4] };
        for duty in 0..7u32 {
            let mut s = setup(8, 127 | (duty << 24) | (3 << 29), 0, 0x10000 - 512, 0, 0);
            let o = run_samples(&mut s, &mut mem, 8);
            let high = o.chunks(2).filter(|c| c[0] > 0).count() as u32;
            assert_eq!(high, duty + 1, "duty {duty} {:?}", o);
        }
        let mut s = setup(8, 127 | (7 << 24) | (3 << 29), 0, 0x10000 - 512, 0, 0);
        let o = run_samples(&mut s, &mut mem, 8);
        assert!(o.chunks(2).all(|c| c[0] < 0), "{:?}", o);
    }

    #[test]
    fn adpcm_decode_and_loop() {
        let mut mem = TestMem { d: vec![0; 64] };
        // header: pred=100, index=0; data word: nibbles 7,0,F,8,...
        mem.d[0..4].copy_from_slice(&(100u32).to_le_bytes());
        mem.d[4..8].copy_from_slice(&0x0000_08F0u32.wrapping_add(7).to_le_bytes());
        // nibbles (low first): 7,F,8,0,0,0,0,0
        let mut s = setup(0, 127 | (2 << 29) | (1 << 27), 0, 0x10000 - 512, 1, 1);
        let o = run_samples(&mut s, &mut mem, 3);
        let l: Vec<i16> = o.chunks(2).map(|c| c[0]).collect();
        // step 7: diff = 0 + 7>>2? (7>>3=0) +1(7>>2=1)+3(7>>1)+7 = 11 => 111, index +8 = 8 (step 16)
        assert_eq!(l[0], 111);
        // nibble 0xF: step 16: diff=2+4+8+16=30, negative => 81, index +8=16 (step 34)? 8+8
        assert_eq!(l[1], 81);
        // nibble 8: step[16]=34: diff=4 negative => 77
        assert_eq!(l[2], 77);
    }

    #[test]
    fn weird_registers_dont_panic() {
        let mut mem = TestMem { d: vec![0; 16] };
        let mut s = Spu::new();
        for c in 0..16u32 {
            for f in 0..4u32 {
                s.write_reg(c * 16, 4, 0xFFFF_FFFF ^ (f << 29));
                s.write_reg(c * 16 + 4, 4, 0xFFFF_FFFF);
                s.write_reg(c * 16 + 12, 4, 0xFFFF_FFFF);
            }
        }
        s.write_reg(0x108, 1, 0xFF);
        s.write_reg(0x109, 1, 0xFF);
        s.write_reg(0x100, 4, 0xFFFF_FFFF);
        s.run_to(UNITS_PER_SAMPLE * 4, &mut mem);
    }

    #[test]
    fn capture_pcm16() {
        let mut mem = TestMem { d: vec![0; 64] };
        mem.d[0x10..0x14].copy_from_slice(&[0x40, 0x40, 0x40, 0x40]);
        let mut s = setup(0, 127 | (1 << 27), 0x10, 0x10000 - 512, 0, 1);
        s.write_reg(0x110, 4, 0x20);
        s.write_reg(0x114, 2, 1);
        s.write_reg(0x18, 2, 0x10000 - 512); // channel 1's timer paces capture 0
        s.write_reg(0x108, 1, 0x80 | 4);
        run_samples(&mut s, &mut mem, 4);
        assert_eq!(mem.read16(0x20), 0x4000);
        assert_eq!(s.read_reg(0x108, 1) & 0x80, 0);
    }

    #[test]
    fn capture_is_paced_by_channel_timer() {
        let mut mem = TestMem { d: vec![0; 64] };
        mem.d[0x10..0x14].copy_from_slice(&[0x40, 0x40, 0x40, 0x40]);
        let mut s = setup(0, 127 | (1 << 27), 0x10, 0x10000 - 512, 0, 1);
        s.write_reg(0x110, 4, 0x20);
        s.write_reg(0x114, 2, 8); // 32 bytes
        s.write_reg(0x18, 2, 0x10000 - 1024); // one captured sample per two output samples
        s.write_reg(0x108, 1, 0x80);
        run_samples(&mut s, &mut mem, 8);
        let written = (0..16u32).filter(|i| mem.read16(0x20 + i * 2) != 0).count();
        assert_eq!(written, 4);
    }

    #[test]
    fn reverb_playback_is_not_fed_back_into_capture() {
        // Channel 1 loops the capture-0 buffer at unity gain while capture 0 records the mixer:
        // the recording must not contain channel 1 itself (otherwise the loop never decays).
        let mut mem = TestMem { d: vec![0; 0x100] };
        for i in 0..8 {
            mem.d[0x20 + i * 2 + 1] = 0x40; // buffer pre-filled with 0x4000
        }
        let mut s = Spu::new();
        s.write_reg(0x100, 2, 0x8000 | 127); // channel 1 goes to the mixer (bits 12/13 clear)
        s.write_reg(0x14, 4, 0x20);
        s.write_reg(0x18, 2, 0x10000 - 512);
        s.write_reg(0x1C, 4, 4); // 16 bytes
        s.write_reg(0x10, 4, 0x8000_007F | (1 << 27) | (1 << 29)); // PCM16 loop, pan 0
        s.write_reg(0x110, 4, 0x20);
        s.write_reg(0x114, 2, 4);
        s.write_reg(0x108, 1, 0x80);
        let o = run_samples(&mut s, &mut mem, 32);
        assert!(o.chunks(2).any(|c| c[0] == 0x4000), "channel 1 is audible");
        for i in 0..8u32 {
            assert_eq!(mem.read16(0x20 + i * 2), 0, "sample {i}");
        }
    }
}
