//! 3D geometry + rasterizer. Owner: GPU3D. See docs/DESIGN.md.
//!
//! API (as wired by SYS):
//! - `read_reg/write_reg(addr, size, val)`: absolute addresses, DISP3DCNT (0x04000060), 0x04000320..=0x040006FF
//!   (GXSTAT, counters, results, clear/fog/toon/edge registers). Writes to 0x04000400..=0x0400043F and
//!   0x04000440..=0x040005FF are forwarded to `gx_fifo_write` / `gx_cmd_port` as a convenience.
//! - `gx_fifo_write(word)`: packed command words (4 commands per word, parameters following).
//! - `gx_cmd_port(cmd, param)`: direct ports.
//! - `step(units)`: advance the geometry engine by ARM9 cycles; returns true when SYS should re-check `fifo_state`.
//! - `fifo_state()`: GXSTAT bit25/26 equivalents + DMA request (FIFO less than half full).
//! - `vblank_start()`: at line 192; if SWAP_BUFFERS was executed, the pending geometry is handed to the rasterizer
//!   and the geometry engine (stalled by the swap) resumes.
//! - `render_start(tex)`: at line 214; rasterizes a swapped frame. Textures, palettes and render registers are read
//!   here, after the game's VBlank handler has uploaded them.
//! - `line(y)`: rendered scanline of the last swapped frame, 0xAARRGGBB, alpha 0 = empty.
//! - `busy()`: geometry engine busy flag (GXSTAT bit27).
//! GXSTAT bits 30-31 (IRQ mode) are readable through `read_reg(0x04000600, 4)`; SYS raises the IRQ.
//! Contract additions: none.
use crate::iface::TexMem;
use std::collections::VecDeque;

mod geom;
mod raster;
mod tex;

use geom::{param_count, GeoBuf, Mat, Vtx, IDENT};
use raster::{Raster, RenderRegs};
use tex::TexSnap;

#[derive(Clone, Copy, Default, Debug)]
pub struct FifoState {
    /// GXSTAT bit25 (fifo < half full) and bit26 (empty); SYS raises the GXFIFO IRQ per GXSTAT bits 30-31 using these, and triggers DMA mode 7 (GX FIFO) when `dma_request`.
    pub less_than_half: bool,
    pub empty: bool,
    pub dma_request: bool,
}

pub struct Gpu3d {
    io: Vec<u8>,
    queue: VecDeque<(u8, u32)>,
    pk_word: u32,
    pk_idx: u32,
    pk_cmd: u8,
    pk_need: usize,
    params: [u32; 32],
    nparams: usize,
    wait: i64,
    frac: u64,
    swap_wait: bool,
    swap_param: u32,

    mode: u8,
    proj: Mat,
    pos: Mat,
    vecm: Mat,
    texm: Mat,
    clip: Mat,
    clip_dirty: bool,
    proj_stack: Mat,
    proj_sp: u8,
    tex_stack: Mat,
    tex_sp: u8,
    stack_pos: [Mat; 32],
    stack_vec: [Mat; 32],
    sp: u8,
    mtx_err: bool,

    vx: i32,
    vy: i32,
    vz: i32,
    color: [i32; 3],
    tex_s: i32,
    tex_t: i32,
    normal_t: [i32; 3],
    diffuse: [i32; 3],
    ambient: [i32; 3],
    spec: [i32; 3],
    emis: [i32; 3],
    shin_en: bool,
    shin: [u8; 128],
    light_vec: [[i32; 3]; 4],
    light_col: [[i32; 3]; 4],
    pend_attr: u32,
    cur_attr: u32,
    teximg: u32,
    pltt: u32,
    begun: bool,
    ptype: u8,
    vcount: u32,
    vbuf: [Vtx; 4],
    vp: [u32; 4],

    pos_result: [i32; 4],
    vec_result: [i16; 3],
    box_result: bool,

    geo: GeoBuf,
    /// The swapped frame the rasterizer reads; `render_due` until `render_start` has drawn it.
    render_geo: GeoBuf,
    render_due: bool,
    raster: Raster,
    snap: TexSnap,
    front: Vec<[u32; 256]>,
    /// Debug only: when set, `render_start` keeps a copy of the rasterized geometry in `last_geo`.
    pub keep_last: bool,
    last_geo: Option<(Vec<geom::Poly>, Vec<geom::SVert>, RenderRegs, [u32; 5])>,
}

impl Gpu3d {
    pub fn new() -> Self {
        let mut g = Gpu3d {
            io: vec![0; 0x700],
            queue: VecDeque::with_capacity(512),
            pk_word: 0,
            pk_idx: 4,
            pk_cmd: 0,
            pk_need: 0,
            params: [0; 32],
            nparams: 0,
            wait: 0,
            frac: 0,
            swap_wait: false,
            swap_param: 0,
            mode: 0,
            proj: IDENT,
            pos: IDENT,
            vecm: IDENT,
            texm: IDENT,
            clip: IDENT,
            clip_dirty: false,
            proj_stack: IDENT,
            proj_sp: 0,
            tex_stack: IDENT,
            tex_sp: 0,
            stack_pos: [IDENT; 32],
            stack_vec: [IDENT; 32],
            sp: 0,
            mtx_err: false,
            vx: 0,
            vy: 0,
            vz: 0,
            color: [31; 3],
            tex_s: 0,
            tex_t: 0,
            normal_t: [0; 3],
            diffuse: [0; 3],
            ambient: [0; 3],
            spec: [0; 3],
            emis: [0; 3],
            shin_en: false,
            shin: [0; 128],
            light_vec: [[0; 3]; 4],
            light_col: [[0; 3]; 4],
            pend_attr: 0,
            cur_attr: 0,
            teximg: 0,
            pltt: 0,
            begun: false,
            ptype: 0,
            vcount: 0,
            vbuf: [Vtx::default(); 4],
            vp: [0, 0, 255, 191],
            pos_result: [0; 4],
            vec_result: [0; 3],
            box_result: false,
            geo: GeoBuf::default(),
            render_geo: GeoBuf::default(),
            render_due: false,
            raster: Raster::new(),
            snap: TexSnap::new(),
            front: vec![[0u32; 256]; 192],
            keep_last: false,
            last_geo: None,
        };
        g.io[0x340] = 0;
        g
    }

    // ---- registers ----

    fn fifo_count(&self) -> usize {
        self.queue.len().saturating_sub(4).min(256)
    }

    fn gxstat(&self) -> u32 {
        let c = self.fifo_count() as u32;
        let mut v = 0u32;
        v |= (self.box_result as u32) << 1;
        v |= (self.sp as u32 & 31) << 8;
        v |= (self.proj_sp as u32) << 13;
        v |= (self.mtx_err as u32) << 15;
        v |= c << 16;
        v |= ((c < 128) as u32) << 25;
        v |= ((c == 0) as u32) << 26;
        v |= (self.busy() as u32) << 27;
        v |= ((self.io[0x603] >> 6) as u32 & 3) << 30;
        v
    }

    fn rd32(&mut self, a: u32) -> u32 {
        let o = (a - 0x0400_0000) as usize;
        match o {
            0x320 => 0,
            0x600 => self.gxstat(),
            0x604 => self.geo.polys.len() as u32,
            0x606 => self.geo.verts.len() as u32,
            0x620..=0x62F => self.pos_result[(o - 0x620) / 4] as u32,
            0x630 => self.vec_result[0] as u16 as u32 | ((self.vec_result[1] as u16 as u32) << 16),
            0x634 => self.vec_result[2] as u16 as u32,
            0x640..=0x67F => {
                let m = self.clipmtx();
                m[(o - 0x640) / 4] as u32
            }
            0x680..=0x6A3 => {
                let j = (o - 0x680) / 4;
                self.vecm[(j / 3) * 4 + j % 3] as u32
            }
            _ => {
                if o + 4 <= self.io.len() {
                    u32::from_le_bytes([self.io[o], self.io[o + 1], self.io[o + 2], self.io[o + 3]])
                } else {
                    0
                }
            }
        }
    }

    pub fn read_reg(&mut self, addr: u32, size: u8) -> u32 {
        let w = self.rd32(addr & !3);
        let sh = (addr & 3) * 8;
        match size {
            1 => (w >> sh) & 0xFF,
            2 => (w >> sh) & 0xFFFF,
            _ => w,
        }
    }

    fn write_byte(&mut self, addr: u32, v: u8) {
        let o = (addr - 0x0400_0000) as usize;
        match o {
            0x61 => {
                let sticky = self.io[0x61] & 0x30 & !v;
                self.io[0x61] = (v & 0x4F) | sticky;
            }
            0x600..=0x603 => {
                if o == 0x601 && v & 0x80 != 0 {
                    self.mtx_err = false;
                }
                if o == 0x603 {
                    self.io[0x603] = v & 0xC0;
                }
            }
            0x604..=0x6FF => {}
            0x320..=0x32F => {}
            _ => {
                if o < self.io.len() {
                    self.io[o] = v;
                }
            }
        }
    }

    pub fn write_reg(&mut self, addr: u32, size: u8, val: u32) {
        if (0x0400_0400..0x0400_0440).contains(&addr) {
            self.gx_fifo_write(val);
            return;
        }
        if (0x0400_0440..0x0400_0600).contains(&addr) {
            self.gx_cmd_port(((addr - 0x0400_0400) >> 2) as u8, val);
            return;
        }
        for i in 0..size as u32 {
            self.write_byte(addr + i, (val >> (8 * i)) as u8);
        }
    }

    // ---- command FIFO ----

    fn push_entry(&mut self, cmd: u8, param: u32) {
        if self.queue.len() >= 260 && !self.swap_wait {
            // Real hardware stalls the writer; we drain instantly instead.
            while self.queue.len() >= 256 {
                let (c, p) = self.queue.pop_front().unwrap();
                self.exec_entry(c, p);
                self.wait = 0;
                if self.swap_wait {
                    break;
                }
            }
        }
        self.queue.push_back((cmd, param));
    }

    fn pk_advance(&mut self) {
        while self.pk_idx < 4 {
            let c = (self.pk_word >> (8 * self.pk_idx)) as u8;
            self.pk_idx += 1;
            if c == 0 {
                continue;
            }
            let n = param_count(c);
            if n == 0 {
                self.push_entry(c, 0);
            } else {
                self.pk_cmd = c;
                self.pk_need = n;
                return;
            }
        }
    }

    pub fn gx_fifo_write(&mut self, word: u32) {
        if self.pk_need > 0 {
            let c = self.pk_cmd;
            self.push_entry(c, word);
            self.pk_need -= 1;
            if self.pk_need == 0 {
                self.pk_advance();
            }
        } else {
            self.pk_word = word;
            self.pk_idx = 0;
            self.pk_advance();
        }
    }

    pub fn gx_cmd_port(&mut self, cmd: u8, param: u32) {
        if cmd == 0 {
            return;
        }
        self.push_entry(cmd, if param_count(cmd) == 0 { 0 } else { param });
    }

    fn exec_entry(&mut self, cmd: u8, param: u32) {
        let need = param_count(cmd);
        if need == 0 {
            self.wait = self.exec(cmd);
            self.nparams = 0;
            return;
        }
        self.params[self.nparams] = param;
        self.nparams += 1;
        if self.nparams >= need {
            self.nparams = 0;
            self.wait = self.exec(cmd);
        }
    }

    pub fn step(&mut self, units: u64) -> bool {
        let before = self.fifo_state();
        let tot = units + self.frac;
        self.frac = tot & 1;
        let mut c = (tot / 2) as i64;
        loop {
            if self.wait > 0 {
                let t = self.wait.min(c);
                self.wait -= t;
                c -= t;
                if self.wait > 0 {
                    break;
                }
            }
            if self.swap_wait {
                break;
            }
            let Some((cmd, p)) = self.queue.pop_front() else {
                break;
            };
            self.exec_entry(cmd, p);
            if c <= 0 && self.wait > 0 {
                break;
            }
        }
        let a = self.fifo_state();
        a.less_than_half != before.less_than_half || a.empty != before.empty
    }

    pub fn fifo_state(&self) -> FifoState {
        let c = self.fifo_count();
        FifoState {
            less_than_half: c < 128,
            empty: c == 0,
            dma_request: c < 128,
        }
    }

    pub fn busy(&self) -> bool {
        self.wait > 0 || !self.queue.is_empty() || self.swap_wait
    }

    // ---- frame output ----

    fn render_regs(&self) -> RenderRegs {
        let io = &self.io;
        let u16_at = |o: usize| u16::from_le_bytes([io[o], io[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes([io[o], io[o + 1], io[o + 2], io[o + 3]]);
        let mut edge = [0u16; 8];
        for (i, e) in edge.iter_mut().enumerate() {
            *e = u16_at(0x330 + i * 2);
        }
        let mut fog_tbl = [0u8; 32];
        for (i, f) in fog_tbl.iter_mut().enumerate() {
            *f = io[0x360 + i] & 0x7F;
        }
        let mut toon = [0u16; 32];
        for (i, t) in toon.iter_mut().enumerate() {
            *t = u16_at(0x380 + i * 2);
        }
        RenderRegs {
            cnt: u16_at(0x60),
            alpha_ref: io[0x340] & 31,
            clear_color: u32_at(0x350),
            clear_depth: u16_at(0x354),
            edge,
            fog_color: u32_at(0x358),
            fog_off: u16_at(0x35C),
            fog_tbl,
            toon,
            wbuf: self.render_geo.w_buffer,
            manual: self.render_geo.manual_sort,
        }
    }

    pub fn vblank_start(&mut self) {
        if !self.swap_wait {
            return;
        }
        self.swap_wait = false;
        std::mem::swap(&mut self.geo, &mut self.render_geo);
        self.geo.clear();
        // The buffering mode is a latch of the geometry engine, not a property of one frame.
        self.geo.w_buffer = self.render_geo.w_buffer;
        self.geo.manual_sort = self.render_geo.manual_sort;
        self.render_due = true;
    }

    pub fn render_start(&mut self, tex: &dyn TexMem) {
        if !std::mem::take(&mut self.render_due) {
            return;
        }
        let regs = self.render_regs();
        let geo = &self.render_geo;
        if regs.cnt & 1 != 0 && geo.polys.iter().any(|p| (p.tex >> 26) & 7 != 0) {
            self.snap.load(tex);
        }
        self.raster.render(geo, &regs, &self.snap, &mut self.front);
        if self.keep_last {
            self.last_geo = Some((geo.polys.clone(), geo.verts.clone(), regs, geo.drops));
        }
    }

    /// Debug: text dump of the polygons of the last swapped frame (needs `keep_last`).
    pub fn debug_dump(&self) -> String {
        let Some((polys, verts, regs, drops)) = &self.last_geo else {
            return "3D: no swapped frame kept".into();
        };
        let mut o = format!(
            "3D: disp3dcnt={:04x} polys={} verts={} clear={:08x} depth={:04x} alpharef={} fog={:08x} wbuf={} manual={}\n",
            regs.cnt, polys.len(), verts.len(), regs.clear_color, regs.clear_depth, regs.alpha_ref, regs.fog_color, regs.wbuf, regs.manual
        );
        o += &format!(
            "  submitted={} dropped: overflow={} far={} clipped={} culled={}\n",
            drops[0], drops[1], drops[2], drops[3], drops[4]
        );
        for (i, p) in polys.iter().enumerate() {
            o += &format!(
                "  poly{i} n={} attr={:08x}(alpha={} id={} mode={} cull={}{}{}) tex={:08x}(fmt={} {}x{} addr={:x}) pltt={:x} y={}..{} trans={} :",
                p.n,
                p.attr,
                (p.attr >> 16) & 31,
                (p.attr >> 24) & 63,
                (p.attr >> 4) & 3,
                (p.attr >> 6) & 3,
                if p.attr & (1 << 11) != 0 { " setDepth" } else { "" },
                if p.attr & (1 << 14) != 0 { " depthEq" } else { "" },
                p.tex,
                (p.tex >> 26) & 7,
                8 << ((p.tex >> 20) & 7),
                8 << ((p.tex >> 23) & 7),
                (p.tex & 0xFFFF) << 3,
                p.pltt,
                p.ymin,
                p.ymax,
                p.trans
            );
            for v in &verts[p.first as usize..(p.first as usize + p.n as usize).min(verts.len())] {
                o += &format!(
                    " ({},{} z={:.0} w={:.4} s={:.0} t={:.0})",
                    v.x,
                    v.y,
                    v.z,
                    if v.q != 0.0 { 1.0 / v.q } else { 0.0 },
                    v.s,
                    v.t
                );
            }
            o += "\n";
        }
        o
    }

    /// Debug: decode the texture of polygon `idx` of the last kept frame as (w, h, 0xAARRGGBB texels).
    pub fn debug_poly_texture(&self, idx: usize) -> Option<(u32, u32, Vec<u32>)> {
        let (polys, _, regs, _) = self.last_geo.as_ref()?;
        let p = polys.get(idx)?;
        let tp = tex::TexParam::new(p.tex, p.pltt);
        if tp.fmt == 0 {
            return None;
        }
        let _ = regs;
        let mut out = Vec::with_capacity((tp.w * tp.h) as usize);
        for y in 0..tp.h as i32 {
            for x in 0..tp.w as i32 {
                let (c, a) = tp.texel(&self.snap, x, y);
                let ch = |s: u32| {
                    let v = ((c as u32 >> s) & 31) * 255 / 31;
                    v
                };
                out.push(((a as u32 * 255 / 31) << 24) | ch(0) << 16 | ch(5) << 8 | ch(10));
            }
        }
        Some((tp.w, tp.h, out))
    }

    pub fn line(&self, line: u32) -> &[u32; 256] {
        &self.front[(line as usize).min(191)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoTex;
    impl TexMem for NoTex {
        fn tex8(&self, _: u32) -> u8 {
            0
        }
        fn tex_pal16(&self, _: u32) -> u16 {
            0
        }
    }

    fn vtx16(g: &mut Gpu3d, x: i32, y: i32, z: i32) {
        g.gx_cmd_port(0x23, (x as u16 as u32) | ((y as u16 as u32) << 16));
        g.gx_cmd_port(0x23, z as u16 as u32);
    }

    fn setup(g: &mut Gpu3d) {
        g.gx_cmd_port(0x10, 0);
        g.gx_cmd_port(0x15, 0);
        g.gx_cmd_port(0x10, 1);
        g.gx_cmd_port(0x15, 0);
        g.gx_cmd_port(0x60, 191 << 24 | 255 << 16);
        g.gx_cmd_port(0x29, (31 << 16) | (1 << 6) | (1 << 7));
        g.gx_cmd_port(0x20, 0x7FFF);
        g.write_reg(0x0400_0354, 2, 0x7FFF);
    }

    fn run(g: &mut Gpu3d) {
        g.gx_cmd_port(0x50, 0);
        g.step(10_000_000);
        g.vblank_start();
        g.render_start(&NoTex);
    }

    #[test]
    fn fullscreen_quad_covers_every_pixel_once() {
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.gx_cmd_port(0x40, 1);
        vtx16(&mut g, -0x1000, -0x1000, 0);
        vtx16(&mut g, 0x1000, -0x1000, 0);
        vtx16(&mut g, 0x1000, 0x1000, 0);
        vtx16(&mut g, -0x1000, 0x1000, 0);
        g.gx_cmd_port(0x41, 0);
        run(&mut g);
        for y in 0..192 {
            for x in 0..256 {
                assert_eq!(g.line(y)[x], 0xFFFF_FFFF, "px {x},{y}");
            }
        }
    }

    #[test]
    fn half_quad_and_cull() {
        let mut g = Gpu3d::new();
        setup(&mut g);
        // left half of the screen, CCW in clip space = front
        g.gx_cmd_port(0x40, 1);
        vtx16(&mut g, -0x1000, -0x1000, 0);
        vtx16(&mut g, 0, -0x1000, 0);
        vtx16(&mut g, 0, 0x1000, 0);
        vtx16(&mut g, -0x1000, 0x1000, 0);
        g.gx_cmd_port(0x41, 0);
        run(&mut g);
        let covered = (0..192)
            .map(|y| g.line(y).iter().filter(|&&p| p != 0).count())
            .sum::<usize>();
        assert_eq!(covered, 128 * 192);
        // back-face only (CW) with culling of back faces => nothing
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.gx_cmd_port(0x29, (31 << 16) | (1 << 7));
        g.gx_cmd_port(0x40, 1);
        vtx16(&mut g, -0x1000, 0x1000, 0);
        vtx16(&mut g, 0, 0x1000, 0);
        vtx16(&mut g, 0, -0x1000, 0);
        vtx16(&mut g, -0x1000, -0x1000, 0);
        g.gx_cmd_port(0x41, 0);
        run(&mut g);
        assert_eq!(g.line(10)[10], 0);
    }

    #[test]
    fn packed_fifo_and_gxstat() {
        let mut g = Gpu3d::new();
        // packed: MTX_MODE(1 param) PUSH(0) POP(1 param)
        g.gx_fifo_write(0x12_11_10 | 0);
        g.gx_fifo_write(2); // MTX_MODE param
        g.gx_fifo_write(1); // POP param
        assert_eq!(g.queue.len(), 3);
        assert!(g.busy());
        g.step(1000);
        assert!(g.queue.is_empty());
        assert_eq!(g.mode, 2);
        assert_eq!(g.sp, 0);
        assert!(!g.mtx_err);
        g.gx_cmd_port(0x12, 1);
        g.step(1000);
        assert!(
            g.read_reg(0x0400_0600, 4) & (1 << 15) != 0,
            "pop of empty stack flags error"
        );
        g.write_reg(0x0400_0601, 1, 0x80);
        assert!(!g.mtx_err);
    }

    #[test]
    fn translucent_blends_over_opaque() {
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.write_reg(0x0400_0060, 2, 1 << 3);
        let quad = |g: &mut Gpu3d, z: i32| {
            g.gx_cmd_port(0x40, 1);
            vtx16(g, -0x1000, -0x1000, z);
            vtx16(g, 0x1000, -0x1000, z);
            vtx16(g, 0x1000, 0x1000, z);
            vtx16(g, -0x1000, 0x1000, z);
            g.gx_cmd_port(0x41, 0);
        };
        g.gx_cmd_port(0x20, 0x001F); // red
        quad(&mut g, 0);
        g.gx_cmd_port(0x29, (15 << 16) | (1 << 6) | (1 << 7) | (1 << 24));
        g.gx_cmd_port(0x20, 0x7C00); // blue
        quad(&mut g, -0x400);
        run(&mut g);
        let p = g.line(50)[50];
        assert_eq!(p >> 24, 0xFF);
        let (r, b) = ((p >> 16) & 0xFF, p & 0xFF);
        assert!(r > 100 && r < 160 && b > 100 && b < 160, "mix {p:#x}");
    }

    #[test]
    fn alpha_textures_are_drawn_after_opaque_polygons() {
        // A5I3: every texel is palette colour 0 (blue) at alpha 15, so the polygon is translucent even at polygon
        // alpha 31. Submitted first and nearer than an opaque red quad, it must still blend over that quad.
        struct Half;
        impl TexMem for Half {
            fn tex8(&self, _: u32) -> u8 {
                15 << 3
            }
            fn tex_pal16(&self, _: u32) -> u16 {
                0x7C00
            }
        }
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.write_reg(0x0400_0060, 2, 1 | (1 << 3)); // texture mapping, blending
        let quad = |g: &mut Gpu3d, z: i32| {
            g.gx_cmd_port(0x40, 1);
            vtx16(g, -0x1000, -0x1000, z);
            vtx16(g, 0x1000, -0x1000, z);
            vtx16(g, 0x1000, 0x1000, z);
            vtx16(g, -0x1000, 0x1000, z);
            g.gx_cmd_port(0x41, 0);
        };
        g.gx_cmd_port(0x2A, 6 << 26); // A5I3, 8x8
        quad(&mut g, -0x400);
        g.gx_cmd_port(0x2A, 0);
        g.gx_cmd_port(0x20, 0x001F); // red
        quad(&mut g, 0);
        g.gx_cmd_port(0x50, 0);
        g.step(10_000_000);
        g.vblank_start();
        g.render_start(&Half);
        let p = g.line(50)[50];
        let (r, b) = ((p >> 16) & 0xFF, p & 0xFF);
        assert!(r > 100 && r < 160 && b > 100 && b < 160, "mix {p:#x}");
    }

    #[test]
    fn swap_stalls_until_vblank() {
        let mut g = Gpu3d::new();
        g.gx_cmd_port(0x50, 0);
        g.gx_cmd_port(0x10, 1);
        g.step(100_000);
        assert!(g.busy());
        assert_eq!(g.mode, 0);
        g.vblank_start();
        g.step(100_000);
        assert_eq!(g.mode, 1);
    }

    #[test]
    fn textures_are_read_at_render_start_not_at_the_swap() {
        struct Flat(u16);
        impl TexMem for Flat {
            fn tex8(&self, _: u32) -> u8 {
                1
            }
            fn tex_pal16(&self, _: u32) -> u16 {
                self.0
            }
        }
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.write_reg(0x0400_0060, 2, 1); // texture mapping
        g.gx_cmd_port(0x2A, 4 << 26); // 256-colour texture, 8x8
        g.gx_cmd_port(0x40, 1);
        vtx16(&mut g, -0x1000, -0x1000, 0);
        vtx16(&mut g, 0x1000, -0x1000, 0);
        vtx16(&mut g, 0x1000, 0x1000, 0);
        vtx16(&mut g, -0x1000, 0x1000, 0);
        g.gx_cmd_port(0x50, 0);
        g.step(10_000_000);
        g.vblank_start();
        // the palette uploaded during VBlank (blue) is the one the frame is drawn with
        g.render_start(&Flat(0x7C00));
        assert_eq!(g.line(50)[50], 0xFF00_00FF);
    }

    #[test]
    fn matrix_stack_push_pop() {
        let mut g = Gpu3d::new();
        g.gx_cmd_port(0x10, 1);
        g.gx_cmd_port(0x1C, 0x1000);
        g.gx_cmd_port(0x1C, 0);
        g.gx_cmd_port(0x1C, 0);
        g.gx_cmd_port(0x11, 0);
        g.gx_cmd_port(0x1C, 0x1000);
        g.gx_cmd_port(0x1C, 0);
        g.gx_cmd_port(0x1C, 0);
        g.step(10_000);
        assert_eq!(g.pos[12], 0x2000);
        g.gx_cmd_port(0x12, 1);
        g.step(10_000);
        assert_eq!(g.pos[12], 0x1000);
    }

    #[test]
    fn vtx_diff_is_in_units_of_one_4096th() {
        let mut g = Gpu3d::new();
        setup(&mut g);
        // fullscreen-ish quad built with VTX_16 then VTX_DIFF offsets of +/-0x200 (= 1/8 unit)
        g.gx_cmd_port(0x40, 1);
        vtx16(&mut g, -0x1000, -0x1000, 0);
        g.gx_cmd_port(0x28, 0x1FF); // x += 511
        g.gx_cmd_port(0x28, 0x1FFu32 << 10); // y += 511
        g.gx_cmd_port(0x28, 0x3FF); // x -= 1
        g.gx_cmd_port(0x41, 0);
        g.step(10_000_000);
        assert_eq!(g.geo.polys.len(), 1);
        let v = &g.geo.verts;
        // x: -1.0 -> -1.0+1/8 -> still -0.875 + 0 ... compare the first two vertices' screen x
        let dx = (v[1].x - v[0].x).abs();
        // 511/4096 of the half-width (128px) = ~16px; an 8x error would give 128px
        assert_eq!(dx, 16, "{:?}", v);
    }

    #[test]
    fn edge_marking_only_between_different_polygon_ids() {
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.write_reg(0x0400_0060, 2, 1 << 5); // edge marking on
        g.write_reg(0x0400_0330, 2, 0x001F); // edge colour for ids 0..7: red
                                             // two adjacent quads with the same polygon id: no edge in between
        for (x0, x1) in [(-0x1000, 0), (0, 0x1000)] {
            g.gx_cmd_port(0x40, 1);
            vtx16(&mut g, x0, -0x800, 0);
            vtx16(&mut g, x1, -0x800, 0);
            vtx16(&mut g, x1, 0x800, 0);
            vtx16(&mut g, x0, 0x800, 0);
            g.gx_cmd_port(0x41, 0);
        }
        run(&mut g);
        let red = |p: u32| p != 0 && ((p >> 16) & 0xFF) > 0xF0 && ((p >> 8) & 0xFF) < 0x10;
        assert!(
            !red(g.line(96)[127]) && !red(g.line(96)[128]),
            "seam between same-id polygons marked"
        );
        // outline against the clear plane (id 0 too, but different depth/edge flag): top boundary row is marked
        // only when ids differ, so use a different id for a third polygon
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.write_reg(0x0400_0060, 2, 1 << 5);
        g.write_reg(0x0400_0330, 2, 0x001F);
        g.write_reg(0x0400_0350, 4, 0x7FFF | (5 << 24)); // clear colour with polygon id 5
        g.gx_cmd_port(0x40, 1);
        vtx16(&mut g, -0x800, -0x800, 0);
        vtx16(&mut g, 0x800, -0x800, 0);
        vtx16(&mut g, 0x800, 0x800, 0);
        vtx16(&mut g, -0x800, 0x800, 0);
        g.gx_cmd_port(0x41, 0);
        run(&mut g);
        assert!(
            red(g.line(96)[64]),
            "left outline missing: {:08x}",
            g.line(96)[64]
        );
        assert!(!red(g.line(96)[128]), "interior marked");
    }

    #[test]
    fn texgen_mode1_translation_terms_are_unscaled() {
        // Spirit Tracks wheels rotate their texture about the wheel centre via the texture matrix (translation in the
        // fourth row); scaling that translation by 16 maps the wheel disc onto the wrong part of the texture.
        let mut g = Gpu3d::new();
        setup(&mut g);
        g.keep_last = true;
        g.gx_cmd_port(0x10, 3);
        g.gx_cmd_port(0x15, 0);
        for p in [0x20000u32, 0x40000, 0] {
            g.gx_cmd_port(0x1C, p);
        }
        g.gx_cmd_port(0x10, 1);
        g.gx_cmd_port(0x2A, 1 << 30);
        g.gx_cmd_port(0x40, 0);
        g.gx_cmd_port(0x22, 0x10 | (0x20 << 16)); // S = 1 texel, T = 2 texels (12.4)
        vtx16(&mut g, -0x800, -0x800, 0);
        vtx16(&mut g, 0x800, -0x800, 0);
        vtx16(&mut g, 0x800, 0x800, 0);
        g.gx_cmd_port(0x41, 0);
        run(&mut g);
        let (_, verts, _, _) = g.last_geo.as_ref().unwrap();
        assert_eq!(verts.len(), 3);
        // S' = S + 2 texels, T' = T + 4 texels
        assert_eq!((verts[0].s, verts[0].t), (48.0, 96.0));
    }

    /// Texture matrix scaled by 256.0 (20.12) as Phantom Hourglass builds it for its sea/environment surfaces: a unit
    /// normal/vertex coordinate maps to 256 raw (12.4) texcoord units, added to the S/T base.
    fn texgen_setup(g: &mut Gpu3d, mode: u32) {
        setup(g);
        g.keep_last = true;
        g.gx_cmd_port(0x10, 3);
        g.gx_cmd_port(0x15, 0);
        g.gx_cmd_port(0x1B, 0x10_0000);
        g.gx_cmd_port(0x1B, 0x10_0000);
        g.gx_cmd_port(0x1B, 0x10_0000);
        g.gx_cmd_port(0x10, 1);
        g.gx_cmd_port(0x2A, mode << 30);
        g.gx_cmd_port(0x40, 0);
        g.gx_cmd_port(0x22, 0x10 | (0x10 << 16)); // S = T = 1 texel
    }

    fn first_vertex_st(g: &mut Gpu3d) -> (f32, f32) {
        g.gx_cmd_port(0x41, 0);
        run(g);
        let (_, verts, _, _) = g.last_geo.as_ref().unwrap();
        (verts[0].s, verts[0].t)
    }

    #[test]
    fn texgen_mode2_uses_untransformed_normal_scaled_by_matrix() {
        let mut g = Gpu3d::new();
        texgen_setup(&mut g, 2);
        // Rotate the vector matrix a quarter turn (x -> y); the texgen normal must not follow it.
        g.gx_cmd_port(0x10, 2);
        for p in [0, 0x1000, 0, 0xFFFF_F000, 0, 0, 0, 0, 0x1000] {
            g.gx_cmd_port(0x1A, p);
        }
        g.step(100_000);
        assert_eq!(g.vecm[1], 0x1000);
        g.gx_cmd_port(0x21, 0x100 | (0x80 << 10)); // n = (0.5, 0.25, 0)
        vtx16(&mut g, 0, 0, 0);
        vtx16(&mut g, 0x100, 0, 0);
        vtx16(&mut g, 0, 0x100, 0);
        // S' = 16 + 0.5*256, T' = 16 + 0.25*256
        assert_eq!(first_vertex_st(&mut g), (16.0 + 128.0, 16.0 + 64.0));
    }

    #[test]
    fn texgen_mode3_uses_vertex_scaled_by_matrix() {
        let mut g = Gpu3d::new();
        texgen_setup(&mut g, 3);
        g.gx_cmd_port(0x21, 0x100); // the normal is irrelevant in vertex mode
        vtx16(&mut g, 0x800, -0x400, 0); // v = (0.5, -0.25, 0)
        vtx16(&mut g, 0x900, -0x400, 0);
        vtx16(&mut g, 0x800, 0x400, 0);
        assert_eq!(first_vertex_st(&mut g), (16.0 + 128.0, 16.0 - 64.0));
    }
}
