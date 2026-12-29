//! GBA APU: four PSG channels, two Direct Sound FIFOs, mixer at 32 768 Hz.

pub const SAMPLE_RATE: u32 = 32_768;

/// CPU cycles per output sample (16 777 216 / 32 768).
const CYCLES_PER_SAMPLE: u32 = 512;
/// CPU cycles per frame-sequencer step (512 Hz).
const CYCLES_PER_SEQ: u32 = 32_768;

const DUTY: [[u8; 8]; 4] = [
    [0, 0, 0, 0, 0, 0, 0, 1],
    [1, 0, 0, 0, 0, 0, 0, 1],
    [1, 0, 0, 0, 0, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 0],
];

/// Read masks for 0x60..0x8F (bits that read back; the rest read 0).
const READ_MASK: [u8; 0x30] = [
    0x7F, 0x00, 0xC0, 0xFF, 0x00, 0x40, 0x00, 0x00, // 60..67
    0xC0, 0xFF, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, // 68..6F
    0xE0, 0x00, 0x00, 0xE0, 0x00, 0x40, 0x00, 0x00, // 70..77
    0x00, 0xFF, 0x00, 0x00, 0xFF, 0x40, 0x00, 0x00, // 78..7F
    0x77, 0xFF, 0x0F, 0x77, 0x80, 0x00, 0x00, 0x00, // 80..87
    0xFF, 0xC3, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 88..8F
];

/// Pulse channel (1 has the sweep unit).
#[derive(Default, Clone)]
struct Square {
    on: bool,
    dac: bool,
    duty: u8,
    pos: u8,
    timer: u32,
    freq: u16,
    len: u16,
    len_en: bool,
    vol: u8,
    env_init: u8,
    env_inc: bool,
    env_period: u8,
    env_timer: u8,
    sweep_shift: u8,
    sweep_dec: bool,
    sweep_period: u8,
    sweep_timer: u8,
    sweep_en: bool,
    shadow: u16,
}

impl Square {
    fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Square {
            on,
            dac,
            duty,
            pos,
            timer,
            freq,
            len,
            len_en,
            vol,
            env_init,
            env_inc,
            env_period,
            env_timer,
            sweep_shift,
            sweep_dec,
            sweep_period,
            sweep_timer,
            sweep_en,
            shadow,
        } = self;
        s.bool(on);
        s.bool(dac);
        s.u8(duty);
        s.u8(pos);
        s.u32(timer);
        s.u16(freq);
        s.u16(len);
        s.bool(len_en);
        s.u8(vol);
        s.u8(env_init);
        s.bool(env_inc);
        s.u8(env_period);
        s.u8(env_timer);
        s.u8(sweep_shift);
        s.bool(sweep_dec);
        s.u8(sweep_period);
        s.u8(sweep_timer);
        s.bool(sweep_en);
        s.u16(shadow);
    }

    fn period(&self) -> u32 {
        (2048 - self.freq as u32) * 16
    }

    fn advance(&mut self, mut n: u32) {
        if !self.on {
            return;
        }
        if self.timer == 0 {
            self.timer = self.period();
        }
        while n >= self.timer {
            n -= self.timer;
            self.pos = (self.pos + 1) & 7;
            self.timer = self.period();
        }
        self.timer -= n;
    }

    fn output(&self) -> u8 {
        if self.on && DUTY[self.duty as usize][self.pos as usize] != 0 {
            self.vol
        } else {
            0
        }
    }

    fn clock_length(&mut self) {
        if self.len_en && self.len > 0 {
            self.len -= 1;
            if self.len == 0 {
                self.on = false;
            }
        }
    }

    fn clock_env(&mut self) {
        if self.env_period == 0 {
            return;
        }
        self.env_timer = self.env_timer.saturating_sub(1);
        if self.env_timer == 0 {
            self.env_timer = self.env_period;
            if self.env_inc && self.vol < 15 {
                self.vol += 1;
            } else if !self.env_inc && self.vol > 0 {
                self.vol -= 1;
            }
        }
    }

    fn sweep_calc(&self) -> u16 {
        let d = self.shadow >> self.sweep_shift;
        if self.sweep_dec {
            self.shadow.wrapping_sub(d)
        } else {
            self.shadow + d
        }
    }

    fn clock_sweep(&mut self) {
        if self.sweep_timer > 0 {
            self.sweep_timer -= 1;
        }
        if self.sweep_timer != 0 {
            return;
        }
        self.sweep_timer = if self.sweep_period == 0 {
            8
        } else {
            self.sweep_period
        };
        if !(self.sweep_en && self.sweep_period != 0) {
            return;
        }
        let nf = self.sweep_calc();
        if nf > 2047 {
            self.on = false;
        } else if self.sweep_shift != 0 {
            self.shadow = nf;
            self.freq = nf;
            if self.sweep_calc() > 2047 {
                self.on = false;
            }
        }
    }

    fn trigger(&mut self) {
        self.on = self.dac;
        if self.len == 0 {
            self.len = 64;
        }
        self.pos = 0;
        self.timer = self.period();
        self.vol = self.env_init;
        self.env_timer = self.env_period;
        self.shadow = self.freq;
        self.sweep_timer = if self.sweep_period == 0 {
            8
        } else {
            self.sweep_period
        };
        self.sweep_en = self.sweep_period != 0 || self.sweep_shift != 0;
        if self.sweep_shift != 0 && self.sweep_calc() > 2047 {
            self.on = false;
        }
    }
}

#[derive(Default, Clone)]
struct Wave {
    on: bool,
    dac: bool,
    dim64: bool,
    bank: u8,
    pos: u8,
    timer: u32,
    freq: u16,
    len: u16,
    len_en: bool,
    vol_code: u8,
    force75: bool,
    ram: [[u8; 16]; 2],
}

impl Wave {
    fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Wave {
            on,
            dac,
            dim64,
            bank,
            pos,
            timer,
            freq,
            len,
            len_en,
            vol_code,
            force75,
            ram,
        } = self;
        s.bool(on);
        s.bool(dac);
        s.bool(dim64);
        s.u8(bank);
        s.u8(pos);
        s.u32(timer);
        s.u16(freq);
        s.u16(len);
        s.bool(len_en);
        s.u8(vol_code);
        s.bool(force75);
        ram.iter_mut().for_each(|b| s.bytes(b));
    }

    fn period(&self) -> u32 {
        (2048 - self.freq as u32) * 8
    }

    fn advance(&mut self, mut n: u32) {
        if !self.on {
            return;
        }
        if self.timer == 0 {
            self.timer = self.period();
        }
        let mask = if self.dim64 { 63 } else { 31 };
        while n >= self.timer {
            n -= self.timer;
            self.pos = (self.pos + 1) & mask;
            self.timer = self.period();
        }
        self.timer -= n;
    }

    fn raw_sample(&self) -> u8 {
        let (bank, idx) = if self.dim64 {
            ((self.pos >> 5) as usize, (self.pos & 31) as usize)
        } else {
            (self.bank as usize, self.pos as usize)
        };
        let b = self.ram[bank][idx >> 1];
        if idx & 1 == 0 {
            b >> 4
        } else {
            b & 15
        }
    }

    fn output(&self) -> u8 {
        if !self.on {
            return 0;
        }
        let s = self.raw_sample() as u32;
        let mult = if self.force75 {
            3
        } else {
            [0, 4, 2, 1][self.vol_code as usize & 3]
        };
        ((s * mult) >> 2) as u8
    }

    fn clock_length(&mut self) {
        if self.len_en && self.len > 0 {
            self.len -= 1;
            if self.len == 0 {
                self.on = false;
            }
        }
    }

    fn trigger(&mut self) {
        self.on = self.dac;
        if self.len == 0 {
            self.len = 256;
        }
        self.pos = 0;
        self.timer = self.period();
    }
}

#[derive(Clone)]
struct Noise {
    on: bool,
    dac: bool,
    lfsr: u16,
    timer: u32,
    ratio: u8,
    width7: bool,
    shift: u8,
    len: u16,
    len_en: bool,
    vol: u8,
    env_init: u8,
    env_inc: bool,
    env_period: u8,
    env_timer: u8,
}

impl Default for Noise {
    fn default() -> Self {
        Noise {
            on: false,
            dac: false,
            lfsr: 0x7FFF,
            timer: 0,
            ratio: 0,
            width7: false,
            shift: 0,
            len: 0,
            len_en: false,
            vol: 0,
            env_init: 0,
            env_inc: false,
            env_period: 0,
            env_timer: 0,
        }
    }
}

impl Noise {
    fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Noise {
            on,
            dac,
            lfsr,
            timer,
            ratio,
            width7,
            shift,
            len,
            len_en,
            vol,
            env_init,
            env_inc,
            env_period,
            env_timer,
        } = self;
        s.bool(on);
        s.bool(dac);
        s.u16(lfsr);
        s.u32(timer);
        s.u8(ratio);
        s.bool(width7);
        s.u8(shift);
        s.u16(len);
        s.bool(len_en);
        s.u8(vol);
        s.u8(env_init);
        s.bool(env_inc);
        s.u8(env_period);
        s.u8(env_timer);
    }

    fn period(&self) -> u32 {
        let base = if self.ratio == 0 {
            32
        } else {
            64 * self.ratio as u32
        };
        base << self.shift
    }

    fn step(&mut self) {
        let x = (self.lfsr ^ (self.lfsr >> 1)) & 1;
        self.lfsr >>= 1;
        self.lfsr |= x << 14;
        if self.width7 {
            self.lfsr = (self.lfsr & !0x40) | (x << 6);
        }
    }

    fn advance(&mut self, mut n: u32) {
        if !self.on {
            return;
        }
        if self.timer == 0 {
            self.timer = self.period();
        }
        while n >= self.timer {
            n -= self.timer;
            self.step();
            self.timer = self.period();
        }
        self.timer -= n;
    }

    fn output(&self) -> u8 {
        if self.on && self.lfsr & 1 == 0 {
            self.vol
        } else {
            0
        }
    }

    fn clock_length(&mut self) {
        if self.len_en && self.len > 0 {
            self.len -= 1;
            if self.len == 0 {
                self.on = false;
            }
        }
    }

    fn clock_env(&mut self) {
        if self.env_period == 0 {
            return;
        }
        self.env_timer = self.env_timer.saturating_sub(1);
        if self.env_timer == 0 {
            self.env_timer = self.env_period;
            if self.env_inc && self.vol < 15 {
                self.vol += 1;
            } else if !self.env_inc && self.vol > 0 {
                self.vol -= 1;
            }
        }
    }

    fn trigger(&mut self) {
        self.on = self.dac;
        if self.len == 0 {
            self.len = 64;
        }
        self.lfsr = 0x7FFF;
        self.timer = self.period();
        self.vol = self.env_init;
        self.env_timer = self.env_period;
    }
}

#[derive(Default, Clone)]
struct Fifo {
    buf: [i8; 32],
    head: usize,
    len: usize,
    cur: i8,
}

impl Fifo {
    fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Fifo {
            buf,
            head,
            len,
            cur,
        } = self;
        let mut raw = buf.map(|b| b as u8);
        s.bytes(&mut raw);
        *buf = raw.map(|b| b as i8);
        s.usize(head);
        s.usize(len);
        let mut c = *cur as u8;
        s.u8(&mut c);
        *cur = c as i8;
        *head &= 31;
        *len = (*len).min(32);
    }

    fn push(&mut self, b: i8) {
        if self.len < 32 {
            self.buf[(self.head + self.len) & 31] = b;
            self.len += 1;
        }
    }
    fn pop(&mut self) {
        if self.len > 0 {
            self.cur = self.buf[self.head];
            self.head = (self.head + 1) & 31;
            self.len -= 1;
        }
    }
    fn reset(&mut self) {
        *self = Fifo::default();
    }
}

#[derive(Clone)]
pub struct Apu {
    regs: [u8; 0x30],
    ch1: Square,
    ch2: Square,
    ch3: Wave,
    ch4: Noise,
    fifo: [Fifo; 2],
    master: bool,
    bias: u16,
    seq_step: u8,
    seq_phase: u32,
    sample_phase: u32,
    out: Vec<i16>,
}

impl Default for Apu {
    fn default() -> Self {
        Self::new()
    }
}

impl Apu {
    /// Every field, in order, for save states (see `nds_state`). The queued output samples are part of it.
    pub fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Apu {
            regs,
            ch1,
            ch2,
            ch3,
            ch4,
            fifo,
            master,
            bias,
            seq_step,
            seq_phase,
            sample_phase,
            out,
        } = self;
        s.bytes(regs);
        ch1.state(s);
        ch2.state(s);
        ch3.state(s);
        ch4.state(s);
        fifo.iter_mut().for_each(|f| f.state(s));
        s.bool(master);
        s.u16(bias);
        s.u8(seq_step);
        s.u32(seq_phase);
        s.u32(sample_phase);
        s.i16_vec(out);
    }

    pub fn new() -> Self {
        let mut a = Apu {
            regs: [0; 0x30],
            ch1: Square::default(),
            ch2: Square::default(),
            ch3: Wave::default(),
            ch4: Noise::default(),
            fifo: [Fifo::default(), Fifo::default()],
            master: false,
            bias: 0x200,
            seq_step: 0,
            seq_phase: 0,
            sample_phase: 0,
            out: Vec::new(),
        };
        a.regs[0x28] = 0x00;
        a
    }

    pub fn read_reg8(&self, off: u32) -> u8 {
        match off {
            0x60..=0x8F => {
                let i = (off - 0x60) as usize;
                match off {
                    0x84 => {
                        let st = self.ch1.on as u8
                            | (self.ch2.on as u8) << 1
                            | (self.ch3.on as u8) << 2
                            | (self.ch4.on as u8) << 3;
                        (self.master as u8) << 7 | st
                    }
                    0x88 => self.bias as u8,
                    0x89 => (self.bias >> 8) as u8 & READ_MASK[i],
                    _ => self.regs[i] & READ_MASK[i],
                }
            }
            0x90..=0x9F => {
                let i = (off - 0x90) as usize;
                self.ch3.ram[(self.ch3.bank ^ 1) as usize][i]
            }
            _ => 0,
        }
    }

    pub fn write_reg8(&mut self, off: u32, v: u8) {
        match off {
            0x90..=0x9F => {
                let i = (off - 0x90) as usize;
                let b = (self.ch3.bank ^ 1) as usize;
                self.ch3.ram[b][i] = v;
            }
            0x84 => {
                let m = v & 0x80 != 0;
                if m && !self.master {
                    self.seq_step = 0;
                    self.seq_phase = 0;
                } else if !m && self.master {
                    self.power_off();
                }
                self.master = m;
            }
            0x82 => self.regs[0x22] = v & 0x0F,
            0x83 => {
                self.regs[0x23] = v & 0x77;
                if v & 0x08 != 0 {
                    self.fifo[0].reset();
                }
                if v & 0x80 != 0 {
                    self.fifo[1].reset();
                }
            }
            0x88 => self.bias = (self.bias & 0xFF00) | (v & 0xFE) as u16,
            0x89 => self.bias = (self.bias & 0x00FF) | ((v & 0xC3) as u16) << 8,
            0x60..=0x81 if self.master => self.write_psg(off, v),
            _ => {}
        }
    }

    fn power_off(&mut self) {
        for r in &mut self.regs[0..0x22] {
            *r = 0;
        }
        self.ch1 = Square::default();
        self.ch2 = Square::default();
        let ram = self.ch3.ram;
        self.ch3 = Wave::default();
        self.ch3.ram = ram;
        self.ch4 = Noise::default();
    }

    fn write_psg(&mut self, off: u32, v: u8) {
        let i = (off - 0x60) as usize;
        self.regs[i] = v;
        match off {
            0x60 => {
                let c = &mut self.ch1;
                c.sweep_shift = v & 7;
                c.sweep_dec = v & 8 != 0;
                c.sweep_period = (v >> 4) & 7;
            }
            0x62..=0x65 => Self::write_square(&mut self.ch1, off - 0x60, v),
            0x68..=0x6D => {
                if matches!(off, 0x68 | 0x69 | 0x6C | 0x6D) {
                    Self::write_square(&mut self.ch2, off - 0x66, v)
                }
            }
            0x70 => {
                let c = &mut self.ch3;
                c.dim64 = v & 0x20 != 0;
                c.bank = (v >> 6) & 1;
                c.dac = v & 0x80 != 0;
                if !c.dac {
                    c.on = false;
                }
            }
            0x72 => self.ch3.len = 256 - v as u16,
            0x73 => {
                self.ch3.vol_code = (v >> 5) & 3;
                self.ch3.force75 = v & 0x80 != 0;
            }
            0x74 => self.ch3.freq = (self.ch3.freq & 0x700) | v as u16,
            0x75 => {
                let c = &mut self.ch3;
                c.freq = (c.freq & 0xFF) | ((v & 7) as u16) << 8;
                c.len_en = v & 0x40 != 0;
                if v & 0x80 != 0 {
                    c.trigger();
                }
            }
            0x78 => self.ch4.len = 64 - (v & 63) as u16,
            0x79 => {
                let c = &mut self.ch4;
                c.env_init = v >> 4;
                c.env_inc = v & 8 != 0;
                c.env_period = v & 7;
                c.dac = v & 0xF8 != 0;
                if !c.dac {
                    c.on = false;
                }
            }
            0x7C => {
                let c = &mut self.ch4;
                c.ratio = v & 7;
                c.width7 = v & 8 != 0;
                c.shift = v >> 4;
            }
            0x7D => {
                let c = &mut self.ch4;
                c.len_en = v & 0x40 != 0;
                if v & 0x80 != 0 {
                    c.trigger();
                }
            }
            _ => {}
        }
    }

    /// `rel`: 2 = duty/length, 3 = envelope, 4 = freq low, 5 = freq high/control.
    fn write_square(c: &mut Square, rel: u32, v: u8) {
        match rel {
            2 => {
                c.duty = v >> 6;
                c.len = 64 - (v & 63) as u16;
            }
            3 => {
                c.env_init = v >> 4;
                c.env_inc = v & 8 != 0;
                c.env_period = v & 7;
                c.dac = v & 0xF8 != 0;
                if !c.dac {
                    c.on = false;
                }
            }
            4 => c.freq = (c.freq & 0x700) | v as u16,
            5 => {
                c.freq = (c.freq & 0xFF) | ((v & 7) as u16) << 8;
                c.len_en = v & 0x40 != 0;
                if v & 0x80 != 0 {
                    c.trigger();
                }
            }
            _ => {}
        }
    }

    pub fn fifo_push(&mut self, ch: usize, word: u32) {
        let f = &mut self.fifo[ch & 1];
        for b in word.to_le_bytes() {
            f.push(b as i8);
        }
    }

    pub fn timer_overflow(&mut self, timer: usize) -> [bool; 2] {
        let h = self.regs[0x23];
        let mut req = [false; 2];
        for ch in 0..2 {
            let sel = (h >> (2 + 4 * ch)) & 1;
            if sel as usize == timer {
                self.fifo[ch].pop();
                req[ch] = self.fifo[ch].len <= 16;
            }
        }
        req
    }

    pub fn tick(&mut self, cycles: u32) {
        let mut left = cycles;
        while left > 0 {
            let n = left
                .min(CYCLES_PER_SAMPLE - self.sample_phase)
                .min(CYCLES_PER_SEQ - self.seq_phase);
            left -= n;
            if self.master {
                self.ch1.advance(n);
                self.ch2.advance(n);
                self.ch3.advance(n);
                self.ch4.advance(n);
            }
            self.sample_phase += n;
            self.seq_phase += n;
            if self.seq_phase == CYCLES_PER_SEQ {
                self.seq_phase = 0;
                if self.master {
                    self.clock_seq();
                }
            }
            if self.sample_phase == CYCLES_PER_SAMPLE {
                self.sample_phase = 0;
                self.mix();
            }
        }
    }

    fn clock_seq(&mut self) {
        let s = self.seq_step;
        self.seq_step = (s + 1) & 7;
        if s & 1 == 0 {
            self.ch1.clock_length();
            self.ch2.clock_length();
            self.ch3.clock_length();
            self.ch4.clock_length();
        }
        if s == 2 || s == 6 {
            self.ch1.clock_sweep();
        }
        if s == 7 {
            self.ch1.clock_env();
            self.ch2.clock_env();
            self.ch4.clock_env();
        }
    }

    fn mix(&mut self) {
        if !self.master {
            self.out.push(0);
            self.out.push(0);
            return;
        }
        let outs = [
            self.ch1.output() as i32,
            self.ch2.output() as i32,
            self.ch3.output() as i32,
            self.ch4.output() as i32,
        ];
        let cnt_l = self.regs[0x20];
        let en = self.regs[0x21];
        let h_lo = self.regs[0x22];
        let h_hi = self.regs[0x23];
        let psg_shift = match h_lo & 3 {
            0 => 2,
            1 => 1,
            _ => 0,
        };
        let mut side = [0i32; 2]; // [left, right]
        for s in 0..2 {
            let (mask, vol) = if s == 0 {
                (en >> 4, (cnt_l >> 4) & 7)
            } else {
                (en & 15, cnt_l & 7)
            };
            let mut sum = 0;
            for (c, o) in outs.iter().enumerate() {
                if mask >> c & 1 != 0 {
                    sum += o;
                }
            }
            // Output levels follow the hardware documentation (GBATEK, "Max Output Levels"): a Direct Sound FIFO spans the full 10-bit range
            // (+-0x200: a signed byte times 4 at 100 %, times 2 at 50 %), a PSG channel a quarter of it (a 4-bit level times master volume
            // 1..8 times 2: 0..0xF0 for the documented +-0x80), all channels add up and the sum is clipped to 0..0x3FF after the bias is added.
            let mut v = ((sum * (vol as i32 + 1) * 2) >> psg_shift) + (self.bias & 0x3FF) as i32;
            for f in 0..2 {
                let enr = (h_hi >> (4 * f)) & 1 != 0;
                let enl = (h_hi >> (4 * f + 1)) & 1 != 0;
                let on = if s == 0 { enl } else { enr };
                if on {
                    let full = (h_lo >> (2 + f)) & 1 != 0;
                    let smp = self.fifo[f].cur as i32;
                    v += if full { smp * 4 } else { smp * 2 };
                }
            }
            // SOUNDBIAS bits 14-15 pick the amplitude resolution: 9, 8, 7 or 6 bits of the 10-bit value (the low bit or bits are lost).
            let lost = (self.bias >> 14 & 3) as u32 + 1;
            side[s] = v.clamp(0, 0x3FF) & !((1 << lost) - 1);
        }
        self.out.push(((side[0] - 0x200) * 64) as i16);
        self.out.push(((side[1] - 0x200) * 64) as i16);
    }

    pub fn drain(&mut self, out: &mut Vec<i16>) {
        out.extend_from_slice(&self.out);
        self.out.clear();
    }
}

#[cfg(test)]
mod tests;
