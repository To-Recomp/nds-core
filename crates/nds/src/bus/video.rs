//! Scheduler (scanline events, timers), per-line rendering and screen composition.

use super::vram::VramView;
use super::*;
use crate::gpu2d::Env2d;
use crate::iface::{CYCLES_PER_LINE, LINES_PER_FRAME, SCREEN_H, SCREEN_W};

/// The 3D rendering engine starts drawing the swapped frame on this line, late enough for the VBlank handler to have
/// uploaded its textures.
const RENDER_3D_LINE: u32 = 214;

/// Cycle offset of the start of H-blank inside a scanline (256 dots * 12 units).
const HBLANK_AT: u64 = 3072;

impl Bus {
    /// Absolute time of the next scheduler event (line start, hblank or timer overflow).
    pub fn next_event_time(&self) -> u64 {
        let line = if self.hblank_done {
            self.line_t + CYCLES_PER_LINE
        } else {
            self.line_t + HBLANK_AT
        };
        line.min(self.timers_next_event())
    }

    /// Handle every event due at or before `now`.
    pub fn process_events(&mut self, now: u64) {
        loop {
            if !self.hblank_done && self.line_t + HBLANK_AT <= now {
                self.hblank_event();
            } else if self.line_t + CYCLES_PER_LINE <= now {
                self.line_t += CYCLES_PER_LINE;
                self.line_event();
            } else {
                break;
            }
        }
        self.timers_sync(0, now);
        self.timers_sync(1, now);
    }

    fn hblank_event(&mut self) {
        self.hblank_done = true;
        for c in 0..2 {
            if self.dispstat_en[c] & 0x10 != 0 {
                self.raise_irq(c, 1);
            }
        }
        if self.vcount < SCREEN_H as u32 {
            self.dma_trigger(0, 2);
        }
    }

    fn line_event(&mut self) {
        self.hblank_done = false;
        let n = (self.vcount + 1) % LINES_PER_FRAME;
        self.vcount = n;
        if n < SCREEN_H as u32 {
            self.render_line(n);
            self.dma_trigger(0, 3);
        }
        for c in 0..2 {
            if self.dispstat_en[c] & 0x20 != 0 && n == self.vc_cmp[c] as u32 {
                self.raise_irq(c, 2);
            }
        }
        if n == SCREEN_H as u32 {
            self.vblank_start();
        }
        if n == RENDER_3D_LINE {
            if let Some(g) = self.gpu3d.as_mut() {
                g.render_start(&self.vram);
            }
        }
    }

    fn vblank_start(&mut self) {
        for c in 0..2 {
            if self.dispstat_en[c] & 0x08 != 0 {
                self.raise_irq(c, 0);
            }
        }
        if let Some(a) = self.gpu2d_a.as_mut() {
            a.vblank_start();
        }
        if let Some(b) = self.gpu2d_b.as_mut() {
            b.vblank_start();
        }
        if let Some(g) = self.gpu3d.as_mut() {
            g.vblank_start();
        }
        self.dma_trigger(0, 1);
        self.dma_trigger(1, 1);
        self.sample_touch_context();
        self.frame_done = true;
    }

    /// Advance the geometry engine / sound unit to `now`.
    pub fn step_devices(&mut self, now: u64) {
        let mut popped = false;
        if now > self.last_3d_step {
            let units = now - self.last_3d_step;
            self.last_3d_step = now;
            if let Some(g) = self.gpu3d.as_mut() {
                // the hardware re-evaluates the FIFO IRQ condition on every command pop
                popped = g.busy();
                g.step(units);
            }
        }
        self.poll_gx(popped);
        if let Some(mut spu) = self.spu.take() {
            spu.run_to(now, &mut Arm7Mem(self));
            self.spu = Some(spu);
        }
    }

    fn poll_gx(&mut self, popped: bool) {
        let Some(g) = self.gpu3d.as_mut() else { return };
        let stat = g.read_reg(0x0400_0600, 4);
        let fs = g.fifo_state();
        let cond = match (stat >> 30) & 3 {
            1 => fs.less_than_half,
            2 => fs.empty,
            _ => false,
        };
        // Writes / state changes schedule the IRQ a little later: the real geometry engine drains
        // the FIFO over time, and games clear a stale IF bit right after starting a transfer.
        if cond && (!self.gx_irq_prev || self.gx_irq_armed || popped) && self.gx_irq_due.is_none() {
            self.gx_irq_due = Some(self.cycles + 1500);
            self.gx_irq_armed = false;
        }
        if !cond {
            self.gx_irq_due = None;
        } else if self.gx_irq_due.map_or(false, |d| self.cycles >= d) {
            self.raise_irq(0, 21);
            self.gx_irq_due = None;
        }
        self.gx_irq_prev = cond;
        if fs.dma_request {
            self.dma_trigger(0, 7);
        }
    }

    /// Refill the main-memory display FIFO for one line from an armed "display FIFO" DMA channel.
    fn fill_disp_fifo(&mut self) {
        self.disp_fifo.buf.clear();
        self.disp_fifo.pos = 0;
        for ch in 0..4 {
            let d = self.dma[0][ch];
            if d.cnt >> 31 == 0 || Self::dma_timing(0, d.cnt) != 4 {
                continue;
            }
            // capture the words the DMA moves into the FIFO port instead of writing them anywhere
            let ctrl = d.cnt >> 16;
            let step: u32 = match (ctrl >> 7) & 3 {
                1 => 0u32.wrapping_sub(4),
                2 => 0,
                _ => 4,
            };
            let mut s = d.isad;
            let mut left = d.icnt;
            let mut got = 0;
            while got < 128 && left > 0 {
                let v = self.read_sz(CpuId::Arm9, s & !3, 4, false);
                self.disp_fifo.buf.push(v);
                s = s.wrapping_add(step);
                left -= 1;
                got += 1;
            }
            let dm = &mut self.dma[0][ch];
            dm.isad = s;
            dm.icnt = left;
            if left == 0 {
                if ctrl & 0x4000 != 0 {
                    self.iflag[0] |= 1 << (8 + ch);
                }
                let dm = &mut self.dma[0][ch];
                if ctrl & 0x200 != 0 {
                    dm.icnt = Self::dma_count(0, ch, dm.cnt);
                } else {
                    dm.cnt &= !(1 << 31);
                }
            }
            break;
        }
    }

    fn render_line(&mut self, n: u32) {
        self.fill_disp_fifo();
        let top_is_a = self.powcnt1 & 0x8000 != 0;
        let mut out_a = [0u32; SCREEN_W];
        let mut out_b = [0u32; SCREEN_W];
        let Bus {
            gpu2d_a,
            gpu2d_b,
            gpu3d,
            vram,
            pal,
            oam,
            disp_fifo,
            powcnt1,
            ..
        } = self;
        if let Some(a) = gpu2d_a.as_mut() {
            if *powcnt1 & 2 != 0 {
                let layer = if a.bg0_is_3d() {
                    gpu3d.as_ref().map(|g| g.line(n))
                } else {
                    None
                };
                let mut fifo = || disp_fifo.pop();
                let mut view = VramView {
                    vram: &mut *vram,
                    engine_b: false,
                };
                let mut env = Env2d {
                    vram: &mut view,
                    pal: &pal[..0x400],
                    oam: &oam[..0x400],
                    layer3d: layer,
                    main_ram_fifo: &mut fifo,
                };
                a.render_line(n, &mut env, &mut out_a);
            }
        }
        if let Some(b) = gpu2d_b.as_mut() {
            if *powcnt1 & 0x200 != 0 {
                let mut nofifo = || 0u32;
                let mut view = VramView {
                    vram: &mut *vram,
                    engine_b: true,
                };
                let mut env = Env2d {
                    vram: &mut view,
                    pal: &pal[0x400..],
                    oam: &oam[0x400..],
                    layer3d: None,
                    main_ram_fifo: &mut nofifo,
                };
                b.render_line(n, &mut env, &mut out_b);
            }
        }
        let n = n as usize;
        let (ta, tb) = if top_is_a {
            (n, SCREEN_H + n)
        } else {
            (SCREEN_H + n, n)
        };
        self.fb[ta * SCREEN_W..(ta + 1) * SCREEN_W].copy_from_slice(&out_a);
        self.fb[tb * SCREEN_W..(tb + 1) * SCREEN_W].copy_from_slice(&out_b);
    }
}
