//! IO register dispatch (0x04000000 region) for both CPUs, plus timers, DMA, IPC and the math unit.

use super::*;

#[inline]
fn lane(sz: u8, addr: u32) -> (u32, u32) {
    let shift = (addr & 3) * 8;
    let m = match sz {
        1 => 0xFFu32,
        2 => 0xFFFF,
        _ => 0xFFFF_FFFF,
    };
    (shift, m)
}

fn isqrt(v: u64) -> u32 {
    let v = v as u128;
    let mut r = (v as f64).sqrt() as u128;
    while r * r > v {
        r -= 1;
    }
    while (r + 1) * (r + 1) <= v {
        r += 1;
    }
    r as u32
}

impl Bus {
    // ---- dispatch -----------------------------------------------------------------------------

    pub(super) fn io_read(&mut self, cpu: usize, addr: u32, sz: u8) -> u32 {
        let off = addr & 0x00FF_FFFF;
        if off >= 0x80_0000 {
            return 0; // wifi: not emulated
        }
        if off >= 0x10_0000 {
            return match off - 0x10_0000 {
                0..=3 => self.ipc_recv(cpu),
                0x10..=0x13 => {
                    let (v, eff) = self.cart.read_data();
                    self.cart_effect(eff);
                    v
                }
                _ => 0,
            };
        }
        let reg = off & 0xFFFF;
        if cpu == 0 {
            match reg {
                0x000..=0x003 | 0x008..=0x05F | 0x064..=0x067 | 0x06C..=0x06F => {
                    return self.gpu2d_a.as_ref().map_or(0, |g| g.read_reg(reg, sz));
                }
                0x1000..=0x106F => {
                    return self
                        .gpu2d_b
                        .as_ref()
                        .map_or(0, |g| g.read_reg(reg - 0x1000, sz));
                }
                0x060..=0x063 | 0x320..=0x3FF | 0x600..=0x6FF => {
                    return self
                        .gpu3d
                        .as_mut()
                        .map_or(0, |g| g.read_reg(0x0400_0000 | reg, sz));
                }
                _ => {}
            }
        } else if (0x400..0x520).contains(&reg) {
            return self.spu.as_ref().map_or(0, |s| s.read_reg(reg - 0x400, sz));
        }
        let (shift, m) = lane(sz, addr);
        (self.reg_read(cpu, reg & !3) >> shift) & m
    }

    pub(super) fn io_write(&mut self, cpu: usize, addr: u32, sz: u8, v: u32) {
        let off = addr & 0x00FF_FFFF;
        if off >= 0x80_0000 {
            return;
        }
        if off >= 0x10_0000 {
            return;
        }
        let reg = off & 0xFFFF;
        if cpu == 0 {
            match reg {
                0x000..=0x003 | 0x008..=0x05F | 0x064..=0x067 | 0x06C..=0x06F => {
                    if let Some(g) = self.gpu2d_a.as_mut() {
                        g.write_reg(reg, sz, v);
                    }
                    return;
                }
                0x068..=0x06B => {
                    self.disp_fifo_write(v);
                    return;
                }
                0x1000..=0x106F => {
                    if let Some(g) = self.gpu2d_b.as_mut() {
                        g.write_reg(reg - 0x1000, sz, v);
                    }
                    return;
                }
                0x060..=0x063 | 0x320..=0x3FF | 0x600..=0x6FF => {
                    if let Some(g) = self.gpu3d.as_mut() {
                        g.write_reg(0x0400_0000 | reg, sz, v);
                    }
                    if (0x600..0x604).contains(&reg) {
                        self.gx_irq_armed = true;
                    }
                    return;
                }
                0x400..=0x43F => {
                    self.gx_irq_armed = true;
                    if let Some(g) = self.gpu3d.as_mut() {
                        g.gx_fifo_write(v);
                    }
                    return;
                }
                0x440..=0x5FF => {
                    self.gx_irq_armed = true;
                    if let Some(g) = self.gpu3d.as_mut() {
                        g.gx_cmd_port(((reg - 0x400) >> 2) as u8, v);
                    }
                    return;
                }
                _ => {}
            }
        } else if (0x400..0x520).contains(&reg) {
            if let Some(s) = self.spu.as_mut() {
                s.write_reg(reg - 0x400, sz, v);
            }
            return;
        }
        let (shift, m) = lane(sz, addr);
        self.reg_write(
            cpu,
            reg & !3,
            v.wrapping_shl(shift) & (m << shift),
            m << shift,
        );
    }

    fn disp_fifo_write(&mut self, _v: u32) {
        // Main-memory display FIFO is fed by DMA mode 4 (see video.rs); direct CPU writes ignored.
    }

    fn cart_effect(&mut self, eff: cart::CartEffect) {
        if eff.irq {
            // the card belongs to the ARM7 when EXMEMCNT bit 11 is set
            self.raise_irq((self.exmem >> 11) as usize & 1, 19);
        }
        if eff.dma {
            self.dma_cart_trigger();
        }
    }

    // ---- 32-bit register file ---------------------------------------------------------------------

    fn reg_read(&mut self, cpu: usize, r: u32) -> u32 {
        match r {
            0x004 => self.dispstat(cpu) | self.vcount << 16,
            0x0B0..=0x0DF => {
                let i = (r - 0xB0) / 12;
                let d = &self.dma[cpu][i as usize];
                match (r - 0xB0) % 12 {
                    0 => d.sad,
                    4 => d.dad,
                    _ => d.cnt,
                }
            }
            0x0E0..=0x0EF => self.dma_fill[((r - 0xE0) >> 2) as usize],
            0x100..=0x10F => {
                let now = self.cycles;
                self.timers_sync(cpu, now);
                let t = &self.timers[cpu][((r - 0x100) >> 2) as usize];
                t.counter as u32 | (t.ctrl as u32) << 16
            }
            0x130 => self.keyinput() as u32 | (self.keycnt[cpu] as u32) << 16,
            0x134 => {
                if cpu == 1 {
                    0x8000 | (self.extkeyin() as u32) << 16
                } else {
                    0
                }
            }
            0x138 => {
                if cpu == 1 {
                    self.rtc.read() as u32
                } else {
                    0
                }
            }
            0x180 => self.ipcsync_read(cpu),
            0x184 => self.ipcfifocnt_read(cpu),
            0x1A0 => self.cart.auxspicnt as u32 | (self.cart.auxspidata as u32) << 16,
            0x1A4 => self.cart.romctrl,
            0x1A8 => u32::from_le_bytes([
                self.cart.romcmd[0],
                self.cart.romcmd[1],
                self.cart.romcmd[2],
                self.cart.romcmd[3],
            ]),
            0x1AC => u32::from_le_bytes([
                self.cart.romcmd[4],
                self.cart.romcmd[5],
                self.cart.romcmd[6],
                self.cart.romcmd[7],
            ]),
            0x1C0 => {
                if cpu == 1 {
                    self.spi.cnt as u32 | (self.spi.data as u32) << 16
                } else {
                    0
                }
            }
            0x204 => self.exmem as u32,
            0x208 => self.ime[cpu],
            0x210 => self.ie[cpu],
            0x214 => self.iflag[cpu],
            0x240 => {
                if cpu == 0 {
                    u32::from_le_bytes([
                        self.vram.cnt[0],
                        self.vram.cnt[1],
                        self.vram.cnt[2],
                        self.vram.cnt[3],
                    ])
                } else {
                    self.vram.vramstat() as u32 | ((self.wramcnt as u32) << 8)
                }
            }
            0x244 => {
                if cpu == 0 {
                    u32::from_le_bytes([
                        self.vram.cnt[4],
                        self.vram.cnt[5],
                        self.vram.cnt[6],
                        self.wramcnt,
                    ])
                } else {
                    0
                }
            }
            0x248 => {
                if cpu == 0 {
                    self.vram.cnt[7] as u32 | (self.vram.cnt[8] as u32) << 8
                } else {
                    0
                }
            }
            0x280 => self.divcnt as u32,
            0x290 => self.div_numer as u32,
            0x294 => (self.div_numer >> 32) as u32,
            0x298 => self.div_denom as u32,
            0x29C => (self.div_denom >> 32) as u32,
            0x2A0 => self.div_result as u32,
            0x2A4 => (self.div_result >> 32) as u32,
            0x2A8 => self.div_rem as u32,
            0x2AC => (self.div_rem >> 32) as u32,
            0x2B0 => self.sqrtcnt as u32,
            0x2B4 => self.sqrt_result,
            0x2B8 => self.sqrt_param as u32,
            0x2BC => (self.sqrt_param >> 32) as u32,
            0x300 => self.postflg[cpu] as u32,
            0x304 => {
                if cpu == 0 {
                    self.powcnt1 as u32
                } else {
                    self.powcnt2 as u32
                }
            }
            0x308 => {
                if cpu == 1 {
                    self.biosprot
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    fn reg_write(&mut self, cpu: usize, r: u32, v: u32, mask: u32) {
        let merge = |old: u32| (old & !mask) | (v & mask);
        match r {
            0x004 => {
                let m = mask as u16;
                let cur = self.dispstat_en[cpu];
                let vv = v as u16;
                // enable bits 3..5 live in dispstat_en, vcount compare = bits 8..15 + bit 7
                self.dispstat_en[cpu] = (cur & !(m & 0x38)) | (vv & m & 0x38);
                let mut cmp = self.vc_cmp[cpu];
                if m & 0xFF00 != 0 {
                    cmp = (cmp & 0x100) | ((vv >> 8) & 0xFF);
                }
                if m & 0x80 != 0 {
                    cmp = (cmp & 0xFF) | (((vv >> 7) & 1) << 8);
                }
                self.vc_cmp[cpu] = cmp & 0x1FF;
            }
            0x0B0..=0x0DF => self.dma_reg_write(cpu, r, v, mask),
            0x0E0..=0x0EF => {
                let i = ((r - 0xE0) >> 2) as usize;
                self.dma_fill[i] = merge(self.dma_fill[i]);
            }
            0x100..=0x10F => self.timer_reg_write(cpu, ((r - 0x100) >> 2) as usize, v, mask),
            0x130 => {
                if mask & 0xFFFF_0000 != 0 {
                    let old = self.keycnt[cpu];
                    let m = (mask >> 16) as u16;
                    self.keycnt[cpu] = (old & !m) | ((v >> 16) as u16 & m);
                    self.keypad_irq_check();
                }
            }
            0x134 => {}
            0x138 => {
                if cpu == 1 {
                    self.rtc.write(v as u16, mask as u16);
                }
            }
            0x180 => self.ipcsync_write(cpu, v, mask),
            0x184 => self.ipcfifocnt_write(cpu, v, mask),
            0x188 => self.ipc_send(cpu, v),
            0x1A0 => {
                if mask & 0xFFFF != 0 {
                    self.cart.write_auxspicnt(v as u16, mask as u16);
                }
                if mask & 0xFF_0000 != 0 {
                    let eff = self.cart.write_auxspidata((v >> 16) as u8);
                    self.cart_effect(eff);
                }
            }
            0x1A4 => {
                let eff = self.cart.write_romctrl(v, mask);
                self.cart_effect(eff);
            }
            0x1A8 | 0x1AC => {
                let base = if r == 0x1A8 { 0 } else { 4 };
                for i in 0..4 {
                    if mask >> (i * 8) & 0xFF != 0 {
                        self.cart.romcmd[base + i] = (v >> (i * 8)) as u8;
                    }
                }
            }
            0x1C0 => {
                if cpu == 1 {
                    if mask & 0xFFFF != 0 {
                        self.spi.write_cnt(v as u16, mask as u16);
                    }
                    if mask & 0xFF_0000 != 0 {
                        let irq = self.spi.write_data((v >> 16) as u8);
                        if irq {
                            self.raise_irq(1, 23);
                        }
                    }
                }
            }
            0x204 => {
                if cpu == 0 {
                    self.exmem = (self.exmem & !(mask as u16)) | (v as u16 & mask as u16);
                }
            }
            0x208 => self.ime[cpu] = merge(self.ime[cpu]) & 1,
            0x210 => self.ie[cpu] = merge(self.ie[cpu]),
            0x214 => self.iflag[cpu] &= !(v & mask),
            0x240 => {
                if cpu == 0 {
                    for i in 0..4 {
                        if mask >> (i * 8) & 0xFF != 0 {
                            self.vram.set_cnt(i, (v >> (i * 8)) as u8);
                        }
                    }
                }
            }
            0x244 => {
                if cpu == 0 {
                    for i in 0..3 {
                        if mask >> (i * 8) & 0xFF != 0 {
                            self.vram.set_cnt(4 + i, (v >> (i * 8)) as u8);
                        }
                    }
                    if mask >> 24 != 0 {
                        self.wramcnt = (v >> 24) as u8 & 3;
                    }
                }
            }
            0x248 => {
                if cpu == 0 {
                    if mask & 0xFF != 0 {
                        self.vram.set_cnt(7, v as u8);
                    }
                    if mask & 0xFF00 != 0 {
                        self.vram.set_cnt(8, (v >> 8) as u8);
                    }
                }
            }
            0x280..=0x2AC => {
                if cpu == 0 {
                    self.div_write(r, v, mask);
                }
            }
            0x2B0..=0x2BC => {
                if cpu == 0 {
                    self.sqrt_write(r, v, mask);
                }
            }
            0x300 => {
                if mask & 0xFF != 0 {
                    self.postflg[cpu] = (self.postflg[cpu] & 1) | (v as u8 & 3);
                }
                if cpu == 1 && mask & 0xFF00 != 0 {
                    let h = (v >> 8) as u8;
                    if h >> 6 >= 2 {
                        self.halt_req[1] = true;
                    }
                }
            }
            0x304 => {
                if cpu == 0 {
                    self.powcnt1 = merge(self.powcnt1 as u32) as u16;
                } else {
                    self.powcnt2 = merge(self.powcnt2 as u32) as u8;
                }
            }
            0x308 => {
                if cpu == 1 {
                    self.biosprot = merge(self.biosprot);
                }
            }
            _ => {}
        }
    }

    // ---- DISPSTAT / keys ------------------------------------------------------------------------------

    fn dispstat(&self, cpu: usize) -> u32 {
        let vb = (192..=261).contains(&self.vcount) as u32;
        let hb = self.hblank_done as u32;
        let vm = (self.vcount == self.vc_cmp[cpu] as u32) as u32;
        let cmp = self.vc_cmp[cpu] as u32;
        vb | hb << 1 | vm << 2 | self.dispstat_en[cpu] as u32 | (cmp >> 8) << 7 | (cmp & 0xFF) << 8
    }

    fn keyinput(&self) -> u16 {
        !self.keys & 0x3FF
    }

    fn extkeyin(&self) -> u16 {
        let mut v = 0x007F;
        if self.keys & 0x400 != 0 {
            v &= !1;
        }
        if self.keys & 0x800 != 0 {
            v &= !2;
        }
        if self.spi.touch.is_some() {
            v &= !0x40;
        }
        v
    }

    pub fn set_input(&mut self, keys: u16, touch: Option<(u8, u8)>) {
        self.keys = keys & 0xFFF;
        self.spi.touch = touch.map(|(x, y)| (x, y.min(191)));
        self.keypad_irq_check();
    }

    /// Host-side microphone: `true` makes the mic ADC return loud noise (blowing), `false` silence.
    pub fn set_mic_blow(&mut self, blow: bool) {
        self.spi.mic_blow = blow;
    }

    /// True when the touch screen shows the game's 3D world view and nothing needing the pen
    /// covers it, i.e. gameplay (walk by pen) as opposed to menus (point and click). Frontends use
    /// it to switch the stick between walking and a cursor. Rules, all from video state only:
    /// - engine A (the only one with the 3D layer) is routed to the lower screen
    ///   (POWCNT1 bit 15 clear) and has BG0 = 3D (DISPCNT bit 3);
    /// - that has held for `TOUCH_STABLE_FRAMES` vblanks: cinematics and title screens flip the
    ///   screens every frame to show the 3D picture on both, which is no touch scene;
    /// - the sprite layer covers less than `TOUCH_OVERLAY_PX` of the screen: menu bars, dialogue
    ///   and choice boxes, save prompts are OBJ overlays on top of a still-enabled 3D layer, while
    ///   the gameplay HUD (hearts, Menu button, item slots) is a small fraction of it.
    pub fn touch_screen_is_3d(&self) -> bool {
        self.touch3d_raw
            && self.touch3d_age >= TOUCH_STABLE_FRAMES
            && self.touch_obj_cover_px() < TOUCH_OVERLAY_PX
    }

    /// The touch screen shows the 3D world under a medium-sized sprite overlay: an area / room-name banner (coverage between
    /// `TOUCH_OVERLAY_PX` and `TOUCH_DIALOGUE_PX`), which `touch_screen_is_3d` counts as a menu. The pad treats it as the
    /// world again unless the screen has widgets of its own (see `PadInput::banner`).
    pub fn touch_screen_is_banner(&self) -> bool {
        let px = self.touch_obj_cover_px();
        self.touch3d_raw
            && self.touch3d_age >= TOUCH_STABLE_FRAMES
            && (TOUCH_OVERLAY_PX..TOUCH_DIALOGUE_PX).contains(&px)
    }

    /// Called at each vblank: samples whether engine A shows its 3D layer on the touch screen and
    /// for how many vblanks that value has not changed.
    pub(crate) fn sample_touch_context(&mut self) {
        let raw =
            self.powcnt1 & 0x8000 == 0 && self.gpu2d_a.as_ref().is_some_and(|g| g.bg0_is_3d());
        if raw != self.touch3d_raw {
            self.touch3d_raw = raw;
            self.touch3d_age = 0;
        } else {
            self.touch3d_age = self.touch3d_age.saturating_add(1);
        }
    }

    /// Screen area (pixels) covered by the bounding boxes of engine A's visible OBJs.
    pub fn touch_obj_cover_px(&self) -> u32 {
        obj_cover_px(&self.oam[..0x400])
    }

    fn keypad_irq_check(&mut self) {
        for c in 0..2 {
            let k = self.keycnt[c];
            if k & 0x4000 == 0 {
                continue;
            }
            let mask = k & 0x3FF;
            let pressed = self.keys & 0x3FF;
            let hit = if k & 0x8000 != 0 {
                mask != 0 && pressed & mask == mask
            } else {
                pressed & mask != 0
            };
            if hit {
                self.raise_irq(c, 12);
            }
        }
    }

    // ---- math unit ------------------------------------------------------------------------------------

    fn div_write(&mut self, r: u32, v: u32, mask: u32) {
        let m64 = |old: u64, hi: bool| -> u64 {
            if hi {
                (old & !((mask as u64) << 32)) | (((v & mask) as u64) << 32)
            } else {
                (old & !(mask as u64)) | ((v & mask) as u64)
            }
        };
        match r {
            0x280 => {
                self.divcnt = (self.divcnt & !(mask as u16) | (v as u16 & mask as u16)) & 3
                    | (self.divcnt & 0xC000)
            }
            0x290 => self.div_numer = m64(self.div_numer, false),
            0x294 => self.div_numer = m64(self.div_numer, true),
            0x298 => self.div_denom = m64(self.div_denom, false),
            0x29C => self.div_denom = m64(self.div_denom, true),
            _ => return,
        }
        self.div_compute();
    }

    fn div_compute(&mut self) {
        let mode = self.divcnt & 3;
        let (n, d) = match mode {
            0 => (self.div_numer as i32 as i64, self.div_denom as i32 as i64),
            1 | 3 => (self.div_numer as i64, self.div_denom as i32 as i64),
            _ => (self.div_numer as i64, self.div_denom as i64),
        };
        if d == 0 {
            self.divcnt |= 0x4000;
            self.div_result = if mode == 0 {
                if n < 0 {
                    0xFFFF_FFFF_0000_0001
                } else {
                    0x0000_0000_FFFF_FFFF
                }
            } else if n < 0 {
                1
            } else {
                u64::MAX
            };
            self.div_rem = n as u64;
        } else {
            self.divcnt &= !0x4000;
            if n == i64::MIN && d == -1 {
                self.div_result = n as u64;
                self.div_rem = 0;
            } else {
                self.div_result = (n / d) as u64;
                self.div_rem = (n % d) as u64;
            }
        }
    }

    fn sqrt_write(&mut self, r: u32, v: u32, mask: u32) {
        match r {
            0x2B0 => self.sqrtcnt = (self.sqrtcnt & !(mask as u16) | (v as u16 & mask as u16)) & 1,
            0x2B8 => self.sqrt_param = (self.sqrt_param & !(mask as u64)) | ((v & mask) as u64),
            0x2BC => {
                self.sqrt_param =
                    (self.sqrt_param & !((mask as u64) << 32)) | (((v & mask) as u64) << 32)
            }
            _ => return,
        }
        let p = if self.sqrtcnt & 1 != 0 {
            self.sqrt_param
        } else {
            self.sqrt_param & 0xFFFF_FFFF
        };
        self.sqrt_result = isqrt(p);
    }

    // ---- timers -----------------------------------------------------------------------------------------

    fn timer_period(ctrl: u16) -> u64 {
        2u64 << [0, 6, 8, 10][(ctrl & 3) as usize]
    }

    fn timer_reg_write(&mut self, cpu: usize, i: usize, v: u32, mask: u32) {
        let now = self.cycles;
        self.timers_sync(cpu, now);
        let t = &mut self.timers[cpu][i];
        if mask & 0xFFFF != 0 {
            t.reload = ((t.reload as u32 & !mask) | (v & mask & 0xFFFF)) as u16;
        }
        if mask >> 16 != 0 {
            let old = t.ctrl;
            let m = (mask >> 16) as u16;
            let n = (old & !m) | ((v >> 16) as u16 & m);
            t.ctrl = n & 0xC7;
            if old & 0x80 == 0 && n & 0x80 != 0 {
                t.counter = t.reload;
                t.t0 = now;
            }
        }
    }

    /// Bring the (non-cascaded) timers of `cpu` up to time `now`, raising overflow IRQs.
    pub(super) fn timers_sync(&mut self, cpu: usize, now: u64) {
        for i in 0..4 {
            let t = self.timers[cpu][i];
            if t.ctrl & 0x80 == 0 || (t.ctrl & 4 != 0 && i > 0) {
                continue;
            }
            if now <= t.t0 {
                continue;
            }
            let p = Self::timer_period(t.ctrl);
            let mut ticks = (now - t.t0) / p;
            self.timers[cpu][i].t0 += ticks * p;
            while ticks > 0 {
                let t = &mut self.timers[cpu][i];
                let to_ovf = 0x10000 - t.counter as u64;
                if ticks >= to_ovf {
                    ticks -= to_ovf;
                    t.counter = t.reload;
                    self.timer_overflow(cpu, i);
                } else {
                    t.counter += ticks as u16;
                    ticks = 0;
                }
            }
        }
    }

    fn timer_overflow(&mut self, cpu: usize, i: usize) {
        if self.timers[cpu][i].ctrl & 0x40 != 0 {
            self.raise_irq(cpu, 3 + i as u32);
        }
        if i < 3 {
            let n = &mut self.timers[cpu][i + 1];
            if n.ctrl & 0x84 == 0x84 {
                let (c, o) = n.counter.overflowing_add(1);
                if o {
                    n.counter = n.reload;
                    self.timer_overflow(cpu, i + 1);
                } else {
                    n.counter = c;
                }
            }
        }
    }

    /// Absolute time of the earliest timer overflow (u64::MAX if none).
    pub(super) fn timers_next_event(&self) -> u64 {
        let mut best = u64::MAX;
        for cpu in 0..2 {
            for i in 0..4 {
                let t = &self.timers[cpu][i];
                if t.ctrl & 0x80 == 0 || (t.ctrl & 4 != 0 && i > 0) {
                    continue;
                }
                let e = t.t0 + (0x10000 - t.counter as u64) * Self::timer_period(t.ctrl);
                best = best.min(e);
            }
        }
        best
    }

    // ---- IPC --------------------------------------------------------------------------------------------

    fn ipcsync_read(&self, c: usize) -> u32 {
        (self.ipc_out[1 - c] & 0xF) as u32
            | (self.ipc_out[c] as u32 & 0xF) << 8
            | (self.ipc_sync_irq[c] as u32) << 14
    }

    fn ipcsync_write(&mut self, c: usize, v: u32, mask: u32) {
        if mask & 0xF00 != 0 {
            self.ipc_out[c] = (v >> 8) as u8 & 0xF;
        }
        if mask & 0x4000 != 0 {
            self.ipc_sync_irq[c] = v & 0x4000 != 0;
        }
        if mask & 0x2000 != 0 && v & 0x2000 != 0 && self.ipc_sync_irq[1 - c] {
            self.raise_irq(1 - c, 16);
        }
    }

    fn ipcfifocnt_read(&self, c: usize) -> u32 {
        let s = &self.fifo[c];
        let r = &self.fifo[1 - c];
        (s.is_empty() as u32)
            | (s.len() >= 16) as u32 * 2
            | (self.ipc_cnt[c] as u32 & 0x8404)
            | (r.is_empty() as u32) << 8
            | ((r.len() >= 16) as u32) << 9
            | (self.ipc_err[c] as u32) << 14
    }

    fn ipcfifocnt_write(&mut self, c: usize, v: u32, mask: u32) {
        let old = self.ipc_cnt[c];
        let m = mask as u16 & 0x8404;
        let n = (old & !m) | (v as u16 & m);
        self.ipc_cnt[c] = n;
        if mask & 8 != 0 && v & 8 != 0 {
            let was = !self.fifo[c].is_empty();
            self.fifo[c].clear();
            if was && n & 4 != 0 {
                self.raise_irq(c, 17);
            }
        }
        if n & 4 != 0 && old & 4 == 0 && self.fifo[c].is_empty() {
            self.raise_irq(c, 17);
        }
        if n & 0x400 != 0 && old & 0x400 == 0 && !self.fifo[1 - c].is_empty() {
            self.raise_irq(c, 18);
        }
        if mask & 0x4000 != 0 && v & 0x4000 != 0 {
            self.ipc_err[c] = false;
        }
    }

    fn ipc_send(&mut self, c: usize, v: u32) {
        if self.ipc_cnt[c] & 0x8000 == 0 {
            return;
        }
        if self.fifo[c].len() >= 16 {
            self.ipc_err[c] = true;
            return;
        }
        let was_empty = self.fifo[c].is_empty();
        self.fifo[c].push_back(v);
        if was_empty && self.ipc_cnt[1 - c] & 0x400 != 0 {
            self.raise_irq(1 - c, 18);
        }
    }

    fn ipc_recv(&mut self, c: usize) -> u32 {
        if self.ipc_cnt[c] & 0x8000 == 0 {
            return self.fifo[1 - c]
                .front()
                .copied()
                .unwrap_or(self.ipc_last[c]);
        }
        match self.fifo[1 - c].pop_front() {
            None => {
                self.ipc_err[c] = true;
                self.ipc_last[c]
            }
            Some(v) => {
                self.ipc_last[c] = v;
                if self.fifo[1 - c].is_empty() && self.ipc_cnt[1 - c] & 4 != 0 {
                    self.raise_irq(1 - c, 17);
                }
                v
            }
        }
    }

    // ---- DMA --------------------------------------------------------------------------------------------

    fn dma_count_mask(cpu: usize, ch: usize) -> u32 {
        if cpu == 0 {
            0x1F_FFFF
        } else if ch == 3 {
            0xFFFF
        } else {
            0x3FFF
        }
    }

    pub(super) fn dma_count(cpu: usize, ch: usize, cnt: u32) -> u32 {
        let m = Self::dma_count_mask(cpu, ch);
        let c = cnt & m;
        if c == 0 {
            m + 1
        } else {
            c
        }
    }

    /// Normalised start timing: 0 imm, 1 vblank, 2 hblank, 3 display start, 4 display FIFO, 5 cart, 6 GBA slot, 7 GX FIFO.
    pub(super) fn dma_timing(cpu: usize, cnt: u32) -> u8 {
        let ctrl = cnt >> 16;
        if cpu == 0 {
            ((ctrl >> 11) & 7) as u8
        } else {
            match (ctrl >> 12) & 3 {
                0 => 0,
                1 => 1,
                2 => 5,
                _ => 6,
            }
        }
    }

    fn dma_reg_write(&mut self, cpu: usize, r: u32, v: u32, mask: u32) {
        let ch = ((r - 0xB0) / 12) as usize;
        let merge = |old: u32| (old & !mask) | (v & mask);
        match (r - 0xB0) % 12 {
            0 => {
                let m = if cpu == 1 && ch == 0 {
                    0x07FF_FFFF
                } else {
                    0x0FFF_FFFF
                };
                self.dma[cpu][ch].sad = merge(self.dma[cpu][ch].sad) & m;
            }
            4 => {
                let m = if cpu == 1 && ch != 3 {
                    0x07FF_FFFF
                } else {
                    0x0FFF_FFFF
                };
                self.dma[cpu][ch].dad = merge(self.dma[cpu][ch].dad) & m;
            }
            _ => {
                let old = self.dma[cpu][ch].cnt;
                let n = merge(old);
                self.dma[cpu][ch].cnt = n;
                if old >> 31 == 0 && n >> 31 != 0 {
                    let d = &mut self.dma[cpu][ch];
                    d.isad = d.sad;
                    d.idad = d.dad;
                    d.icnt = Self::dma_count(cpu, ch, n);
                    match Self::dma_timing(cpu, n) {
                        0 => self.dma_run(cpu, ch, u32::MAX),
                        3 | 6 => {}
                        5 => self.dma_cart_trigger_one(cpu, ch),
                        _ => {}
                    }
                }
            }
        }
    }

    pub(super) fn dma_run(&mut self, cpu: usize, ch: usize, chunk: u32) {
        let d = self.dma[cpu][ch];
        if d.cnt >> 31 == 0 {
            return;
        }
        let ctrl = d.cnt >> 16;
        let word = ctrl & 0x400 != 0;
        let n = d.icnt.min(chunk);
        if n == 0 {
            return;
        }
        let unit: u32 = if word { 4 } else { 2 };
        let sstep = match (ctrl >> 7) & 3 {
            1 => unit.wrapping_neg(),
            2 => 0,
            _ => unit,
        };
        let dstep = match (ctrl >> 5) & 3 {
            1 => unit.wrapping_neg(),
            2 => 0,
            _ => unit,
        };
        let id = if cpu == 0 { CpuId::Arm9 } else { CpuId::Arm7 };
        let (mut s, mut dd) = (d.isad, d.idad);
        for _ in 0..n {
            if word {
                let v = self.read_sz(id, s & !3, 4, false);
                self.write_sz(id, dd & !3, v, 4, false);
            } else {
                let v = self.read_sz(id, s & !1, 2, false);
                self.write_sz(id, dd & !1, v, 2, false);
            }
            s = s.wrapping_add(sstep);
            dd = dd.wrapping_add(dstep);
        }
        self.cycles += n as u64 * if word { 4 } else { 2 };
        let timing = Self::dma_timing(cpu, d.cnt);
        let dm = &mut self.dma[cpu][ch];
        dm.isad = s;
        dm.idad = dd;
        dm.icnt -= n;
        if dm.icnt == 0 {
            if ctrl & 0x4000 != 0 {
                self.iflag[cpu] |= 1 << (8 + ch);
            }
            let dm = &mut self.dma[cpu][ch];
            if ctrl & 0x200 != 0 && timing != 0 {
                dm.icnt = Self::dma_count(cpu, ch, dm.cnt);
                if (ctrl >> 5) & 3 == 3 {
                    dm.idad = dm.dad;
                }
            } else {
                dm.cnt &= !(1 << 31);
            }
        }
    }

    /// Start all armed channels of `cpu` with normalised start timing `timing`.
    pub(super) fn dma_trigger(&mut self, cpu: usize, timing: u8) {
        for ch in 0..4 {
            let d = self.dma[cpu][ch];
            if d.cnt >> 31 == 0 || Self::dma_timing(cpu, d.cnt) != timing {
                continue;
            }
            match timing {
                4 => self.dma_run(cpu, ch, 4),
                5 => self.dma_cart_trigger_one(cpu, ch),
                7 => self.dma_run(cpu, ch, 112),
                _ => self.dma_run(cpu, ch, u32::MAX),
            }
        }
    }

    /// Cart data is ready: run channel `ch` (cart timing) while the card buffer has words.
    fn dma_cart_trigger_one(&mut self, cpu: usize, ch: usize) {
        loop {
            let d = self.dma[cpu][ch];
            let left = self.cart.words_left();
            if d.cnt >> 31 == 0 || Self::dma_timing(cpu, d.cnt) != 5 || left == 0 {
                break;
            }
            self.dma_run(cpu, ch, left as u32);
            if self.cart.words_left() == left {
                break; // source was not the card data port
            }
        }
    }

    pub(super) fn dma_cart_trigger(&mut self) {
        self.dma_trigger(0, 5);
        self.dma_trigger(1, 5);
    }
}

/// Vblanks the touch screen must keep showing the 3D layer before it counts as the world view.
pub const TOUCH_STABLE_FRAMES: u8 = 3;
/// Sprite coverage (pixels of 256x192) from which the touch screen counts as a menu / dialogue:
/// measured gameplay HUDs cover ~2.2-2.7k (train driving UI up to ~8.3k), menu bars 14k+, dialogue
/// and choice boxes 25k+.
pub const TOUCH_OVERLAY_PX: u32 = 11_000;
/// Sprite coverage from which an overlay is a dialogue / choice box rather than a banner: the Spirit Tracks room-name
/// banner covers 14.3k, dialogue boxes 25k+.
pub const TOUCH_DIALOGUE_PX: u32 = 20_000;

/// Pixels of the 256x192 screen covered by the (clipped) bounding boxes of the enabled OBJs in
/// `oam` (128 entries of 8 bytes). Overlaps are counted once per sprite: a coarse measure of how
/// much of the screen the 2D overlay (menu bars, dialogue boxes, buttons) occupies.
pub fn obj_cover_px(oam: &[u8]) -> u32 {
    const SIZES: [[(i32, i32); 4]; 3] = [
        [(8, 8), (16, 16), (32, 32), (64, 64)],
        [(16, 8), (32, 8), (32, 16), (64, 32)],
        [(8, 16), (8, 32), (16, 32), (32, 64)],
    ];
    let r16 = |o: usize| u16::from_le_bytes([oam[o], oam[o + 1]]) as i32;
    let mut total = 0;
    for i in 0..128 {
        let (a0, a1) = (r16(i * 8), r16(i * 8 + 2));
        let rot = a0 & 0x100 != 0;
        if (!rot && a0 & 0x200 != 0) || a0 >> 14 == 3 {
            continue;
        }
        let (mut w, mut h) = SIZES[(a0 >> 14) as usize][(a1 >> 14) as usize];
        if rot && a0 & 0x200 != 0 {
            (w, h) = (w * 2, h * 2);
        }
        let y = a0 & 255;
        let x = ((a1 & 0x1FF) << 23) >> 23;
        // Y wraps at 256: a box starting below the screen can still enter from the top.
        let vis_h = (h.min(192 - y.min(192))).max(0)
            + if y + h > 256 {
                (y + h - 256).min(192)
            } else {
                0
            };
        let vis_w = (x + w).min(256) - x.max(0);
        if vis_w > 0 && vis_h > 0 {
            total += (vis_w * vis_h) as u32;
        }
    }
    total
}
