//! 2D engines A/B. Owner: GPU2D. See docs/DESIGN.md.
//!
//! API (SYS wires it):
//! - `Gpu2d::new(is_b)`; `read_reg/write_reg(off, size, val)` with `off` inside the engine's
//!   0x70-byte register window (0x04000000 for A, 0x04001000 for B).
//! - `render_line(line, env, out)`: once per visible line 0..191, in order; produces final
//!   0x00RRGGBB (after display mode and master brightness). Engine A capture goes through
//!   `env.vram.lcdc_write16` (DISPCAPCNT bit 31 clears itself when the capture finishes).
//! - `vblank_start()`: reloads the affine reference points.
//! - `bg0_is_3d()`: true when engine A BG0 reads `env.layer3d`.
//!
//! Internally colours are BGR555 per line; BG layer buffers hold `0x8000_0000 | alpha5<<16 | bgr555`
//! (0 = transparent), OBJ buffer additionally carries priority and blend flags.
use crate::iface::Vram2d;

/// Per-scanline environment handed in by SYS.
pub struct Env2d<'a> {
    pub vram: &'a mut dyn Vram2d,
    /// This engine's own palette (1KB, BG 0..0x200 + OBJ 0x200..0x400), little endian.
    pub pal: &'a [u8],
    /// This engine's own OAM (1KB), little endian.
    pub oam: &'a [u8],
    /// Engine A only: 3D layer for this line, 256 px, 0xAARRGGBB with 8-bit alpha (0 = transparent). None for engine B / no 3D this frame.
    pub layer3d: Option<&'a [u32; 256]>,
    /// Display mode 3 (main RAM FIFO): returns next 32-bit word (2 pixels BGR555 packed).
    pub main_ram_fifo: &'a mut dyn FnMut() -> u32,
}

const REG_LEN: usize = 0x70;
const VALID: u32 = 0x8000_0000;
/// A pixel of the 3D layer: it blends with its own alpha, never with EVA / EVB.
const F_3D: u32 = 1 << 28;
const F_OBJ_SEMI: u32 = 1 << 24;
const F_OBJ_BMP_ALPHA: u32 = 1 << 25;

struct Regs {
    b: [u8; REG_LEN],
    /// Latched reference points: BG2X, BG2Y, BG3X, BG3Y (20.8 signed).
    ref_pt: [i32; 4],
}

impl Regs {
    #[inline]
    fn r16(&self, off: usize) -> u32 {
        self.b[off] as u32 | (self.b[off + 1] as u32) << 8
    }
    #[inline]
    fn r32(&self, off: usize) -> u32 {
        self.r16(off) | self.r16(off + 2) << 16
    }
    #[inline]
    fn dispcnt(&self) -> u32 {
        self.r32(0)
    }
    #[inline]
    fn bgcnt(&self, id: usize) -> u32 {
        self.r16(8 + id * 2)
    }
}

struct Lines {
    bg: [[u32; 256]; 4],
    bg_valid: [bool; 4],
    obj: [u32; 256],
    obj_win: [bool; 256],
    win_mask: [u8; 256],
    comp: [u16; 256],
    fifo_line: [u16; 256],
}

pub struct Gpu2d {
    pub is_b: bool,
    regs: Regs,
    ln: Box<Lines>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Off,
    Text,
    Text3d,
    Affine,
    ExtMap,
    Bitmap8,
    Direct,
    Large,
}

#[inline]
fn expand(c: u16) -> u32 {
    let e = |v: u32| (v << 3) | (v >> 2);
    let c = c as u32;
    e(c & 31) << 16 | e((c >> 5) & 31) << 8 | e((c >> 10) & 31)
}

#[inline]
fn pal16(p: &[u8], off: usize) -> u16 {
    let o = off & (p.len() - 1);
    p[o] as u16 | (p[o + 1] as u16) << 8
}

#[inline]
fn oam16(o: &[u8], off: usize) -> u32 {
    o[off] as u32 | (o[off + 1] as u32) << 8
}

#[inline]
fn bg8(v: &dyn Vram2d, off: u32) -> u8 {
    (v.bg16(off & !1) >> ((off & 1) * 8)) as u8
}

#[inline]
fn obj8(v: &dyn Vram2d, off: u32) -> u8 {
    (v.obj16(off & !1) >> ((off & 1) * 8)) as u8
}

fn blend_alpha(a: u16, b: u16, eva: u32, evb: u32) -> u16 {
    let ch = |s: u32| (((a as u32 >> s) & 31) * eva + ((b as u32 >> s) & 31) * evb) >> 4;
    (ch(0).min(31) | ch(5).min(31) << 5 | ch(10).min(31) << 10) as u16
}

fn blend_fade(c: u16, y: u32, up: bool) -> u16 {
    let ch = |s: u32| {
        let v = (c as u32 >> s) & 31;
        if up {
            v + (((31 - v) * y) >> 4)
        } else {
            v - ((v * y) >> 4)
        }
    };
    (ch(0) | ch(5) << 5 | ch(10) << 10) as u16
}

fn sign28(v: u32) -> i32 {
    ((v << 4) as i32) >> 4
}

impl Gpu2d {
    pub fn new(is_b: bool) -> Self {
        Gpu2d {
            is_b,
            regs: Regs {
                b: [0; REG_LEN],
                ref_pt: [0; 4],
            },
            ln: Box::new(Lines {
                bg: [[0; 256]; 4],
                bg_valid: [false; 4],
                obj: [0; 256],
                obj_win: [false; 256],
                win_mask: [0x3F; 256],
                comp: [0; 256],
                fifo_line: [0; 256],
            }),
        }
    }

    /// `off` = register offset inside this engine's window: 0x000..=0x06F relative to 0x04000000 (A) or 0x04001000 (B). size = 1, 2 or 4 bytes.
    pub fn read_reg(&self, off: u32, size: u8) -> u32 {
        let mut v = 0u32;
        for i in 0..size as u32 {
            let o = off + i;
            let readable = matches!(o, 0x00..=0x0F | 0x48..=0x4B | 0x50..=0x53 | 0x6C..=0x6D)
                || (!self.is_b && (0x64..=0x67).contains(&o));
            if readable && (o as usize) < REG_LEN {
                v |= (self.regs.b[o as usize] as u32) << (8 * i);
            }
        }
        v
    }

    pub fn write_reg(&mut self, off: u32, size: u8, val: u32) {
        let off = off as usize;
        for i in 0..size as usize {
            let o = off + i;
            if o < REG_LEN {
                self.regs.b[o] = (val >> (8 * i)) as u8;
            }
        }
        if self.is_b && off + size as usize > 0x64 && off < 0x68 {
            for o in off.max(0x64)..(off + size as usize).min(0x68) {
                self.regs.b[o] = 0;
            }
        }
        for (k, base) in [0x28usize, 0x2C, 0x38, 0x3C].into_iter().enumerate() {
            if off < base + 4 && off + size as usize > base {
                self.regs.ref_pt[k] = sign28(self.regs.r32(base));
            }
        }
    }

    /// Raw register file (debugging).
    pub fn debug_regs(&self) -> &[u8] {
        &self.regs.b
    }

    pub fn bg0_is_3d(&self) -> bool {
        !self.is_b && self.regs.dispcnt() & 8 != 0
    }

    pub fn vblank_start(&mut self) {
        for (k, base) in [0x28usize, 0x2C, 0x38, 0x3C].into_iter().enumerate() {
            self.regs.ref_pt[k] = sign28(self.regs.r32(base));
        }
        self.ln.bg_valid = [false; 4];
    }

    pub fn render_line(&mut self, line: u32, env: &mut Env2d, out: &mut [u32; 256]) {
        let is_b = self.is_b;
        let Gpu2d { regs, ln, .. } = self;
        let dc = regs.dispcnt();
        let forced = dc & 0x80 != 0;
        let mode = if is_b { (dc >> 16) & 1 } else { (dc >> 16) & 3 };
        let capcnt = if is_b { 0 } else { regs.r32(0x64) };
        let (cap_w, cap_h) = match (capcnt >> 20) & 3 {
            0 => (128u32, 128u32),
            1 => (256, 64),
            2 => (256, 128),
            _ => (256, 192),
        };
        let cap = capcnt & (1 << 31) != 0 && line < cap_h;

        if forced {
            ln.comp = [0x7FFF; 256];
        } else if mode == 1 || cap {
            Self::compose(regs, ln, is_b, line, env);
        }

        // Display output.
        let mut have_fifo = false;
        if forced || mode == 0 {
            *out = [0x00FF_FFFF; 256];
        } else {
            match mode {
                1 => {
                    for x in 0..256 {
                        out[x] = expand(ln.comp[x]);
                    }
                }
                2 => {
                    let base = ((dc >> 18) & 3) * 0x20000 + line * 512;
                    for x in 0..256u32 {
                        out[x as usize] = expand(env.vram.lcdc16(base + x * 2));
                    }
                }
                _ => {
                    for i in 0..128 {
                        let w = (env.main_ram_fifo)();
                        ln.fifo_line[i * 2] = w as u16;
                        ln.fifo_line[i * 2 + 1] = (w >> 16) as u16;
                    }
                    have_fifo = true;
                    for x in 0..256 {
                        out[x] = expand(ln.fifo_line[x]);
                    }
                }
            }
        }

        if cap {
            Self::capture(
                regs, ln, line, env, capcnt, cap_w, cap_h, mode, forced, have_fifo,
            );
        }

        // Master brightness.
        let mb = regs.r16(0x6C);
        let f = (mb & 31).min(16);
        match (mb >> 14) & 3 {
            1 if f > 0 => {
                for p in out.iter_mut() {
                    let up = |c: u32| c + (((255 - c) * f) >> 4);
                    *p = up(*p >> 16 & 255) << 16 | up(*p >> 8 & 255) << 8 | up(*p & 255);
                }
            }
            2 if f > 0 => {
                for p in out.iter_mut() {
                    let dn = |c: u32| c - ((c * f) >> 4);
                    *p = dn(*p >> 16 & 255) << 16 | dn(*p >> 8 & 255) << 8 | dn(*p & 255);
                }
            }
            _ => {}
        }

        // Advance affine reference points.
        if line < 192 {
            for k in 0..2 {
                let base = 0x20 + k * 0x10;
                let pb = regs.r16(base + 2) as i16 as i32;
                let pd = regs.r16(base + 6) as i16 as i32;
                regs.ref_pt[k * 2] = regs.ref_pt[k * 2].wrapping_add(pb);
                regs.ref_pt[k * 2 + 1] = regs.ref_pt[k * 2 + 1].wrapping_add(pd);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn capture(
        regs: &mut Regs,
        ln: &mut Lines,
        line: u32,
        env: &mut Env2d,
        capcnt: u32,
        w: u32,
        h: u32,
        mode: u32,
        forced: bool,
        have_fifo: bool,
    ) {
        let dc = regs.dispcnt();
        let eva = (capcnt & 31).min(16);
        let evb = ((capcnt >> 8) & 31).min(16);
        let wbank = (capcnt >> 16) & 3;
        let woff = ((capcnt >> 18) & 3) * 0x8000;
        let src_sel = (capcnt >> 29) & 3;
        let a_3d = capcnt & (1 << 24) != 0;
        let b_fifo = capcnt & (1 << 25) != 0;
        let roff = if mode == 2 {
            0
        } else {
            ((capcnt >> 26) & 3) * 0x8000
        };
        let rbank = (dc >> 18) & 3;

        let mut b = [0u16; 256];
        if src_sel != 0 {
            if b_fifo {
                if !have_fifo {
                    for i in 0..(w as usize / 2) {
                        let word = (env.main_ram_fifo)();
                        ln.fifo_line[i * 2] = word as u16;
                        ln.fifo_line[i * 2 + 1] = (word >> 16) as u16;
                    }
                }
                b[..w as usize].copy_from_slice(&ln.fifo_line[..w as usize]);
            } else {
                let base = rbank * 0x20000;
                for x in 0..w {
                    let o = (roff + line * 512 + x * 2) & 0x1FFFF;
                    b[x as usize] = env.vram.lcdc16(base + o) | 0x8000;
                }
            }
        }
        let dst_base = wbank * 0x20000;
        for x in 0..w as usize {
            // Source A with alpha flag.
            let a: u16 = if a_3d {
                match env.layer3d {
                    Some(l) if !forced && l[x] >> 24 != 0 => {
                        let p = l[x];
                        (((p >> 19) & 31) | ((p >> 11) & 31) << 5 | ((p >> 3) & 31) << 10) as u16
                            | 0x8000
                    }
                    _ => 0,
                }
            } else {
                ln.comp[x] | 0x8000
            };
            let r = match src_sel {
                0 => a,
                1 => b[x],
                _ => {
                    let ea = if a & 0x8000 != 0 { eva } else { 0 };
                    let eb = if b[x] & 0x8000 != 0 { evb } else { 0 };
                    let ch = |s: u32| {
                        ((((a as u32 >> s) & 31) * ea + ((b[x] as u32 >> s) & 31) * eb) >> 4)
                            .min(31)
                    };
                    let alpha = (ea > 0 && a & 0x8000 != 0) || (eb > 0 && b[x] & 0x8000 != 0);
                    (ch(0) | ch(5) << 5 | ch(10) << 10) as u16 | if alpha { 0x8000 } else { 0 }
                }
            };
            // rows are always 256 pixels apart, whatever the capture width
            let o = (woff + line * 512 + x as u32 * 2) & 0x1FFFF;
            env.vram.lcdc_write16(dst_base + o, r);
        }
        if line + 1 >= h {
            regs.b[0x67] &= 0x7F;
        }
    }

    fn bg_kind(r: &Regs, is_b: bool, mode: u32, id: usize) -> Kind {
        let cnt = r.bgcnt(id);
        let ext = |cnt: u32| {
            if cnt & 0x80 == 0 {
                Kind::ExtMap
            } else if cnt & 4 == 0 {
                Kind::Bitmap8
            } else {
                Kind::Direct
            }
        };
        match (mode, id) {
            (_, 0) => {
                if !is_b && r.dispcnt() & 8 != 0 {
                    Kind::Text3d
                } else if mode == 6 {
                    Kind::Off
                } else {
                    Kind::Text
                }
            }
            (6, 1) | (6, 3) => Kind::Off,
            (7, _) => Kind::Off,
            (_, 1) => Kind::Text,
            (0 | 1 | 3, 2) => Kind::Text,
            (2 | 4, 2) => Kind::Affine,
            (5, 2) => ext(cnt),
            (6, 2) => Kind::Large,
            (0, 3) => Kind::Text,
            (1 | 2, 3) => Kind::Affine,
            (3 | 4 | 5, 3) => ext(cnt),
            _ => Kind::Off,
        }
    }

    fn compose(regs: &Regs, ln: &mut Lines, is_b: bool, line: u32, env: &mut Env2d) {
        let dc = regs.dispcnt();
        let mode = dc & 7;
        let enabled = (dc >> 8) & 0x1F;
        let mosaic = regs.r16(0x4C);
        let (mh, mv) = ((mosaic & 15) + 1, ((mosaic >> 4) & 15) + 1);

        let mut order = [0u8; 4];
        let mut n = 0usize;
        for id in 0..4usize {
            if (enabled >> id) & 1 == 0 {
                ln.bg_valid[id] = false;
                continue;
            }
            let kind = Self::bg_kind(regs, is_b, mode, id);
            if kind == Kind::Off {
                ln.bg_valid[id] = false;
                continue;
            }
            let cnt = regs.bgcnt(id);
            let mos = cnt & 0x40 != 0;
            let reuse = mos && mv > 1 && line % mv != 0 && ln.bg_valid[id];
            if !reuse {
                let buf = &mut ln.bg[id];
                match kind {
                    Kind::Text => Self::render_text(regs, is_b, env, id, line, buf),
                    Kind::Text3d => Self::render_3d(regs, env, line, buf),
                    _ => Self::render_affine(regs, is_b, env, id, kind, buf),
                }
                if mos && mh > 1 {
                    let mut i = 0;
                    while i < 256 {
                        let v = buf[i];
                        let end = (i + mh as usize).min(256);
                        for p in &mut buf[i + 1..end] {
                            *p = v;
                        }
                        i = end;
                    }
                }
                ln.bg_valid[id] = true;
            }
            // insertion sort by (priority, id)
            let prio = cnt & 3;
            let mut j = n;
            while j > 0 {
                let pj = regs.bgcnt(order[j - 1] as usize) & 3;
                if pj > prio {
                    order[j] = order[j - 1];
                    j -= 1;
                } else {
                    break;
                }
            }
            order[j] = id as u8;
            n += 1;
        }

        if enabled & 0x10 != 0 {
            Self::render_obj(regs, is_b, env, line, ln);
        } else {
            ln.obj = [0; 256];
            ln.obj_win = [false; 256];
        }

        // Windows.
        let win_on = dc & 0xE000 != 0;
        if win_on {
            let winin = regs.r16(0x48);
            let winout = regs.r16(0x4A);
            let mut vin = [false; 2];
            let mut hr = [(0u32, 0u32); 2];
            for w in 0..2 {
                let h = regs.r16(0x40 + w * 2);
                let v = regs.r16(0x44 + w * 2);
                let (y1, y2) = ((v >> 8) & 255, v & 255);
                let y2 = if y2 > 192 { 256 } else { y2 };
                vin[w] = if y1 <= y2 {
                    line >= y1 && line < y2
                } else {
                    line >= y1 || line < y2
                };
                hr[w] = ((h >> 8) & 255, h & 255);
            }
            let in_h = |w: usize, x: u32| {
                let (x1, x2) = hr[w];
                let x2 = if x2 > 256 { 256 } else { x2 };
                if x1 <= x2 {
                    x >= x1 && x < x2
                } else {
                    x >= x1 || x < x2
                }
            };
            for x in 0..256u32 {
                let m = if dc & 0x2000 != 0 && vin[0] && in_h(0, x) {
                    winin & 0x3F
                } else if dc & 0x4000 != 0 && vin[1] && in_h(1, x) {
                    (winin >> 8) & 0x3F
                } else if dc & 0x8000 != 0 && ln.obj_win[x as usize] {
                    (winout >> 8) & 0x3F
                } else {
                    winout & 0x3F
                };
                ln.win_mask[x as usize] = m as u8;
            }
        }

        let bldcnt = regs.r16(0x50);
        let bldalpha = regs.r16(0x52);
        let eva = (bldalpha & 31).min(16);
        let evb = ((bldalpha >> 8) & 31).min(16);
        let bldy = (regs.r16(0x54) & 31).min(16);
        let fx_mode = (bldcnt >> 6) & 3;
        let backdrop = pal16(env.pal, 0) & 0x7FFF;
        let backdrop_pix = VALID | backdrop as u32;

        for x in 0..256usize {
            let mask = if win_on { ln.win_mask[x] as u32 } else { 0x3F };
            let obj = ln.obj[x];
            let op = (obj >> 16) & 3;
            let mut found = [(5u8, backdrop_pix); 2];
            let mut cnt = 0usize;
            let mut obj_done = obj == 0 || mask & 0x10 == 0;
            for &id in &order[..n] {
                let id = id as usize;
                if !obj_done && op <= regs.bgcnt(id) & 3 {
                    found[cnt] = (4, obj);
                    cnt += 1;
                    obj_done = true;
                    if cnt == 2 {
                        break;
                    }
                }
                let p = ln.bg[id][x];
                if p != 0 && (mask >> id) & 1 != 0 {
                    found[cnt] = (id as u8, p);
                    cnt += 1;
                    if cnt == 2 {
                        break;
                    }
                }
            }
            if cnt < 2 && !obj_done {
                found[cnt] = (4, obj);
                cnt += 1;
            }
            let _ = cnt;
            let (tid, tpix) = found[0];
            let (sid, spix) = found[1];
            let tcol = (tpix & 0x7FFF) as u16;
            let scol = (spix & 0x7FFF) as u16;
            let mut res = tcol;
            if mask & 0x20 != 0 {
                let t_first = (bldcnt >> tid) & 1 != 0;
                let s_second = (bldcnt >> (8 + sid as u32)) & 1 != 0;
                if tid == 4 && tpix & F_OBJ_SEMI != 0 && s_second {
                    res = blend_alpha(tcol, scol, eva, evb);
                } else if tid == 4 && tpix & F_OBJ_BMP_ALPHA != 0 && s_second {
                    let a = (tpix >> 26) & 15;
                    let ea = a + 1;
                    res = blend_alpha(tcol, scol, ea, 16 - ea);
                } else if tid == 0 && tpix & F_3D != 0 && ((tpix >> 16) & 31 < 31 || s_second) {
                    let a = (tpix >> 16) & 31;
                    let ch = |s: u32| {
                        ((((tcol as u32 >> s) & 31) * (a + 1)
                            + ((scol as u32 >> s) & 31) * (31 - a))
                            >> 5)
                            .min(31)
                    };
                    res = (ch(0) | ch(5) << 5 | ch(10) << 10) as u16;
                } else {
                    match fx_mode {
                        1 if t_first && s_second => res = blend_alpha(tcol, scol, eva, evb),
                        2 if t_first => res = blend_fade(tcol, bldy, true),
                        3 if t_first => res = blend_fade(tcol, bldy, false),
                        _ => {}
                    }
                }
            }
            ln.comp[x] = res;
        }
    }

    fn render_3d(r: &Regs, env: &Env2d, _line: u32, out: &mut [u32; 256]) {
        *out = [0; 256];
        let Some(l) = env.layer3d else { return };
        let hofs = r.r16(0x10) & 0x1FF;
        for x in 0..256u32 {
            let sx = (x + hofs) & 0x1FF;
            if sx >= 256 {
                continue;
            }
            let p = l[sx as usize];
            let a8 = p >> 24;
            if a8 == 0 {
                continue;
            }
            let mut a5 = a8 >> 3;
            if a5 == 0 {
                a5 = 1;
            }
            let c = ((p >> 19) & 31) | ((p >> 11) & 31) << 5 | ((p >> 3) & 31) << 10;
            out[x as usize] = VALID | c | a5 << 16 | F_3D;
        }
    }

    fn render_text(r: &Regs, is_b: bool, env: &Env2d, id: usize, line: u32, out: &mut [u32; 256]) {
        let dc = r.dispcnt();
        let cnt = r.bgcnt(id);
        let vmask: u32 = if is_b { 0x1FFFF } else { 0x7FFFF };
        let size = (cnt >> 14) & 3;
        let wmask = if size & 1 != 0 { 511 } else { 255 };
        let hmask = if size & 2 != 0 { 511 } else { 255 };
        let hofs = r.r16(0x10 + id * 4) & 0x1FF;
        let vofs = r.r16(0x12 + id * 4) & 0x1FF;
        let y = (line + vofs) & hmask;
        let ty = y >> 3;
        let fy0 = y & 7;
        let char_base = ((dc >> 24) & 7) * 0x10000 + ((cnt >> 2) & 15) * 0x4000;
        let map_base = ((dc >> 27) & 7) * 0x10000 + ((cnt >> 8) & 31) * 0x800;
        let bpp8 = cnt & 0x80 != 0;
        let extpal = bpp8 && dc & (1 << 30) != 0;
        let slot = match id {
            0 => {
                if cnt & 0x2000 != 0 {
                    2
                } else {
                    0
                }
            }
            1 => {
                if cnt & 0x2000 != 0 {
                    3
                } else {
                    1
                }
            }
            2 => 2,
            _ => 3,
        };
        let v = &*env.vram;
        let mut last_tx = u32::MAX;
        let mut row = 0u64;
        let mut hflip = false;
        let mut palnum = 0u32;
        for x in 0..256u32 {
            let sx = (x + hofs) & wmask;
            let tx = sx >> 3;
            if tx != last_tx {
                last_tx = tx;
                let block = match size {
                    0 => 0,
                    1 => tx >> 5,
                    2 => ty >> 5,
                    _ => (tx >> 5) + ((ty >> 5) << 1),
                };
                let ma = map_base + block * 0x800 + (((ty & 31) * 32 + (tx & 31)) << 1);
                let e = v.bg16(ma & vmask) as u32;
                let tile = e & 0x3FF;
                hflip = e & 0x400 != 0;
                let fy = if e & 0x800 != 0 { 7 - fy0 } else { fy0 };
                palnum = e >> 12;
                if bpp8 {
                    let a = (char_base + tile * 64 + fy * 8) & vmask;
                    row = v.bg16(a) as u64
                        | (v.bg16((a + 2) & vmask) as u64) << 16
                        | (v.bg16((a + 4) & vmask) as u64) << 32
                        | (v.bg16((a + 6) & vmask) as u64) << 48;
                } else {
                    let a = (char_base + tile * 32 + fy * 4) & vmask;
                    row = v.bg16(a) as u64 | (v.bg16((a + 2) & vmask) as u64) << 16;
                }
            }
            let fx = if hflip { 7 - (sx & 7) } else { sx & 7 };
            let c;
            if bpp8 {
                let idx = ((row >> (fx * 8)) & 0xFF) as u32;
                if idx == 0 {
                    out[x as usize] = 0;
                    continue;
                }
                c = if extpal {
                    v.bg_ext_pal16(slot * 0x2000 + palnum * 512 + idx * 2)
                } else {
                    pal16(env.pal, (idx * 2) as usize)
                };
            } else {
                let idx = ((row >> (fx * 4)) & 0xF) as u32;
                if idx == 0 {
                    out[x as usize] = 0;
                    continue;
                }
                c = pal16(env.pal, ((palnum * 16 + idx) * 2) as usize);
            }
            out[x as usize] = VALID | (c as u32 & 0x7FFF);
        }
    }

    fn render_affine(
        r: &Regs,
        is_b: bool,
        env: &Env2d,
        id: usize,
        kind: Kind,
        out: &mut [u32; 256],
    ) {
        let dc = r.dispcnt();
        let cnt = r.bgcnt(id);
        let vmask: u32 = if is_b { 0x1FFFF } else { 0x7FFFF };
        let k = id - 2;
        let pa = r.r16(0x20 + k * 0x10) as i16 as i32;
        let pc = r.r16(0x24 + k * 0x10) as i16 as i32;
        let mut px = r.ref_pt[k * 2];
        let mut py = r.ref_pt[k * 2 + 1];
        let wrap = cnt & 0x2000 != 0;
        let size = (cnt >> 14) & 3;
        let (w, h): (i32, i32) = match kind {
            Kind::Affine | Kind::ExtMap => {
                let d = 128 << size;
                (d, d)
            }
            Kind::Bitmap8 | Kind::Direct => match size {
                0 => (128, 128),
                1 => (256, 256),
                2 => (512, 256),
                _ => (512, 512),
            },
            _ => {
                if size & 1 == 0 {
                    (512, 1024)
                } else {
                    (1024, 512)
                }
            }
        };
        let char_base = ((dc >> 24) & 7) * 0x10000 + ((cnt >> 2) & 15) * 0x4000;
        let map_base = ((dc >> 27) & 7) * 0x10000 + ((cnt >> 8) & 31) * 0x800;
        let bmp_base = ((dc >> 27) & 7) * 0x10000 + ((cnt >> 8) & 31) * 0x4000;
        let extpal = dc & (1 << 30) != 0;
        let v = &*env.vram;
        for x in 0..256usize {
            let mut tx = px >> 8;
            let mut ty = py >> 8;
            px = px.wrapping_add(pa);
            py = py.wrapping_add(pc);
            if wrap {
                tx &= w - 1;
                ty &= h - 1;
            } else if tx < 0 || ty < 0 || tx >= w || ty >= h {
                out[x] = 0;
                continue;
            }
            let (tx, ty) = (tx as u32, ty as u32);
            let c: u16;
            match kind {
                Kind::Affine => {
                    let tw = (w >> 3) as u32;
                    let tile = bg8(v, (map_base + (ty >> 3) * tw + (tx >> 3)) & vmask) as u32;
                    let idx =
                        bg8(v, (char_base + tile * 64 + (ty & 7) * 8 + (tx & 7)) & vmask) as u32;
                    if idx == 0 {
                        out[x] = 0;
                        continue;
                    }
                    c = pal16(env.pal, (idx * 2) as usize);
                }
                Kind::ExtMap => {
                    let tw = (w >> 3) as u32;
                    let e = v.bg16((map_base + (((ty >> 3) * tw + (tx >> 3)) << 1)) & vmask) as u32;
                    let tile = e & 0x3FF;
                    let fx = if e & 0x400 != 0 { 7 - (tx & 7) } else { tx & 7 };
                    let fy = if e & 0x800 != 0 { 7 - (ty & 7) } else { ty & 7 };
                    let idx = bg8(v, (char_base + tile * 64 + fy * 8 + fx) & vmask) as u32;
                    if idx == 0 {
                        out[x] = 0;
                        continue;
                    }
                    c = if extpal {
                        v.bg_ext_pal16(id as u32 * 0x2000 + (e >> 12) * 512 + idx * 2)
                    } else {
                        pal16(env.pal, (idx * 2) as usize)
                    };
                }
                Kind::Bitmap8 | Kind::Large => {
                    let idx = bg8(v, (bmp_base + ty * w as u32 + tx) & vmask) as u32;
                    if idx == 0 {
                        out[x] = 0;
                        continue;
                    }
                    c = pal16(env.pal, (idx * 2) as usize);
                }
                _ => {
                    let p = v.bg16((bmp_base + ((ty * w as u32 + tx) << 1)) & vmask);
                    if p & 0x8000 == 0 {
                        out[x] = 0;
                        continue;
                    }
                    c = p;
                }
            }
            out[x] = VALID | (c as u32 & 0x7FFF);
        }
    }

    fn render_obj(r: &Regs, is_b: bool, env: &Env2d, line: u32, ln: &mut Lines) {
        ln.obj = [0; 256];
        ln.obj_win = [false; 256];
        const SIZES: [[(i32, i32); 4]; 3] = [
            [(8, 8), (16, 16), (32, 32), (64, 64)],
            [(16, 8), (32, 8), (32, 16), (64, 32)],
            [(8, 16), (8, 32), (16, 32), (32, 64)],
        ];
        let dc = r.dispcnt();
        let oam = env.oam;
        let v = &*env.vram;
        let vmask: u32 = if is_b { 0x1FFFF } else { 0x3FFFF };
        let one_d = dc & 0x10 != 0;
        let shift = (dc >> 20) & 3;
        let ext = dc & (1 << 31) != 0;
        let mosaic = r.r16(0x4C);
        let (omh, omv) = (((mosaic >> 8) & 15) + 1, ((mosaic >> 12) & 15) + 1);
        let line_i = line as i32;
        for i in 0..128usize {
            let a0 = oam16(oam, i * 8);
            let rot = a0 & 0x100 != 0;
            if !rot && a0 & 0x200 != 0 {
                continue;
            }
            let a1 = oam16(oam, i * 8 + 2);
            let a2 = oam16(oam, i * 8 + 4);
            let mode = (a0 >> 10) & 3;
            let shape = (a0 >> 14) as usize;
            if shape == 3 {
                continue;
            }
            let (w, h) = SIZES[shape][(a1 >> 14) as usize];
            let dbl = rot && a0 & 0x200 != 0;
            let (bw, bh) = if dbl { (w * 2, h * 2) } else { (w, h) };
            let y = (a0 & 255) as i32;
            let ry = (line_i - y) & 255;
            if ry >= bh {
                continue;
            }
            let x0 = (((a1 & 0x1FF) << 23) as i32) >> 23;
            if x0 >= 256 || x0 + bw <= 0 {
                continue;
            }
            let mos = a0 & 0x1000 != 0;
            let ry = if mos && omv > 1 {
                (ry - (line % omv) as i32).max(0)
            } else {
                ry
            };
            let prio = (a2 >> 10) & 3;
            let (pa, pb, pc, pd) = if rot {
                let g = ((a1 >> 9) & 31) as usize * 32;
                (
                    oam16(oam, g + 6) as i16 as i32,
                    oam16(oam, g + 14) as i16 as i32,
                    oam16(oam, g + 22) as i16 as i32,
                    oam16(oam, g + 30) as i16 as i32,
                )
            } else {
                (0, 0, 0, 0)
            };
            let hflip = !rot && a1 & 0x1000 != 0;
            let vflip = !rot && a1 & 0x2000 != 0;
            let bpp8 = a0 & 0x2000 != 0;
            let tile_idx = a2 & 0x3FF;
            let xs = x0.max(0);
            let xe = (x0 + bw).min(256);
            for sx in xs..xe {
                let mut lx = sx - x0;
                if mos && omh > 1 {
                    lx = ((sx - (sx % omh as i32)) - x0).max(0);
                }
                let (tx, ty);
                if rot {
                    let dx = lx - bw / 2;
                    let dy = ry - bh / 2;
                    tx = ((pa * dx + pb * dy) >> 8) + w / 2;
                    ty = ((pc * dx + pd * dy) >> 8) + h / 2;
                    if tx < 0 || ty < 0 || tx >= w || ty >= h {
                        continue;
                    }
                } else {
                    tx = if hflip { w - 1 - lx } else { lx };
                    ty = if vflip { h - 1 - ry } else { ry };
                }
                let (tx, ty) = (tx as u32, ty as u32);
                let mut color: u16;
                let mut flags = 0u32;
                if mode == 3 {
                    let addr = if dc & 0x40 != 0 {
                        // 1D bitmap mapping
                        let unit = if dc & (1 << 22) != 0 { 256 } else { 128 };
                        tile_idx * unit + (ty * w as u32 + tx) * 2
                    } else {
                        let (xbits, wpx) = if dc & 0x20 != 0 { (5, 256) } else { (4, 128) };
                        let bx = (tile_idx & ((1 << xbits) - 1)) * 8 + tx;
                        let by = (tile_idx >> xbits) * 8 + ty;
                        (by * wpx + bx) * 2
                    };
                    let p = v.obj16(addr & vmask);
                    if p & 0x8000 == 0 {
                        continue;
                    }
                    color = p & 0x7FFF;
                    let a = (a2 >> 12) & 15;
                    if a < 15 {
                        flags = F_OBJ_BMP_ALPHA | a << 26;
                    }
                } else {
                    let (tcx, tcy, fx, fy) = (tx >> 3, ty >> 3, tx & 7, ty & 7);
                    let bpt = if bpp8 { 64 } else { 32 };
                    let base = if one_d {
                        tile_idx * (32 << shift) + (tcy * (w as u32 >> 3) + tcx) * bpt
                    } else {
                        tile_idx * 32 + tcy * 1024 + tcx * bpt
                    };
                    let idx;
                    if bpp8 {
                        idx = obj8(v, (base + fy * 8 + fx) & vmask) as u32;
                    } else {
                        let b = obj8(v, (base + fy * 4 + (fx >> 1)) & vmask) as u32;
                        idx = if fx & 1 != 0 { b >> 4 } else { b & 15 };
                    }
                    if idx == 0 {
                        continue;
                    }
                    color = if bpp8 {
                        if ext {
                            v.obj_ext_pal16((a2 >> 12) * 512 + idx * 2)
                        } else {
                            pal16(env.pal, 0x200 + (idx * 2) as usize)
                        }
                    } else {
                        pal16(env.pal, 0x200 + (((a2 >> 12) * 16 + idx) * 2) as usize)
                    };
                    color &= 0x7FFF;
                    if mode == 1 {
                        flags = F_OBJ_SEMI;
                    }
                }
                if mode == 2 {
                    ln.obj_win[sx as usize] = true;
                    continue;
                }
                let cur = ln.obj[sx as usize];
                if cur == 0 || prio < (cur >> 16) & 3 {
                    ln.obj[sx as usize] = VALID | color as u32 | prio << 16 | flags;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tv {
        bg: Vec<u8>,
        obj: Vec<u8>,
        lcdc: Vec<u8>,
    }
    impl Tv {
        fn new() -> Self {
            Tv {
                bg: vec![0; 0x80000],
                obj: vec![0; 0x40000],
                lcdc: vec![0; 0xA4000],
            }
        }
    }
    fn rd(v: &[u8], o: u32) -> u16 {
        let o = o as usize;
        if o + 1 < v.len() {
            v[o] as u16 | (v[o + 1] as u16) << 8
        } else {
            0
        }
    }
    impl Vram2d for Tv {
        fn bg16(&self, off: u32) -> u16 {
            rd(&self.bg, off)
        }
        fn obj16(&self, off: u32) -> u16 {
            rd(&self.obj, off)
        }
        fn bg_ext_pal16(&self, _: u32) -> u16 {
            0
        }
        fn obj_ext_pal16(&self, _: u32) -> u16 {
            0
        }
        fn lcdc16(&self, off: u32) -> u16 {
            rd(&self.lcdc, off)
        }
        fn lcdc_write16(&mut self, off: u32, val: u16) {
            let o = off as usize;
            self.lcdc[o] = val as u8;
            self.lcdc[o + 1] = (val >> 8) as u8;
        }
    }

    fn setpal(p: &mut [u8], i: usize, c: u16) {
        p[i * 2] = c as u8;
        p[i * 2 + 1] = (c >> 8) as u8;
    }

    fn run(g: &mut Gpu2d, tv: &mut Tv, pal: &[u8], oam: &[u8], line: u32) -> [u32; 256] {
        let mut f = || 0u32;
        let mut env = Env2d {
            vram: tv,
            pal,
            oam,
            layer3d: None,
            main_ram_fifo: &mut f,
        };
        let mut out = [0u32; 256];
        g.render_line(line, &mut env, &mut out);
        out
    }

    const RED: u32 = 0xFF0000;
    const GREEN: u32 = 0x00FF00;

    /// BG0 text, tile 1 (4bpp colour 1 solid) at map (0,0); palette 1 = red.
    fn text_scene() -> (Gpu2d, Tv, Vec<u8>, Vec<u8>) {
        let mut g = Gpu2d::new(false);
        let mut tv = Tv::new();
        let mut pal = vec![0u8; 0x400];
        let oam = vec![0u8; 0x400];
        setpal(&mut pal, 0, 0x7C00); // blue backdrop
        setpal(&mut pal, 1, 0x001F);
        g.write_reg(0, 4, 0x0001_0100); // mode 0, BG0 on, display mode 1
        g.write_reg(8, 2, 0x0100); // screen base 1 (0x800), char base 0
        for i in 0..32 {
            tv.bg[32 + i] = 0x11;
        }
        tv.bg[0x800] = 1;
        (g, tv, pal, oam)
    }

    #[test]
    fn text_bg_tile() {
        let (mut g, mut tv, pal, oam) = text_scene();
        let o = run(&mut g, &mut tv, &pal, &oam, 3);
        for x in 0..8 {
            assert_eq!(o[x], RED);
        }
        assert_eq!(o[8], 0x0000FF);
        let o = run(&mut g, &mut tv, &pal, &oam, 8);
        assert_eq!(o[0], 0x0000FF);
    }

    #[test]
    fn text_bg_hflip_scroll() {
        let (mut g, mut tv, pal, oam) = text_scene();
        g.write_reg(0x10, 2, 4); // hofs 4
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[3], RED);
        assert_eq!(o[4], 0x0000FF);
    }

    fn sprite_scene(tv: &mut Tv, oam: &mut [u8], pal: &mut [u8]) {
        // 8x8 sprite, 4bpp, tile 0, colour index 2 -> green; at x=10,y=5, prio 0.
        for i in 0..32 {
            tv.obj[i] = 0x22;
        }
        setpal(pal, 0x100 + 2, 0x03E0);
        oam[0] = 5;
        oam[2] = 10;
        oam[4] = 0;
    }

    #[test]
    fn sprite_over_bg() {
        let (mut g, mut tv, mut pal, mut oam) = text_scene();
        sprite_scene(&mut tv, &mut oam, &mut pal);
        g.write_reg(0, 4, 0x0001_1110); // BG0 + OBJ, 1D mapping
        let o = run(&mut g, &mut tv, &pal, &oam, 5);
        assert_eq!(o[9], 0x0000FF);
        assert_eq!(o[10], GREEN);
        assert_eq!(o[17], GREEN);
        assert_eq!(o[18], 0x0000FF);
        let o = run(&mut g, &mut tv, &pal, &oam, 13);
        assert_eq!(o[10], 0x0000FF);
    }

    #[test]
    fn window_hides_bg() {
        let (mut g, mut tv, pal, oam) = text_scene();
        g.write_reg(0, 4, 0x0001_2100); // + window 0
        g.write_reg(0x40, 2, 4); // x1=0,x2=4
        g.write_reg(0x44, 2, 0x00C0); // y 0..192
        g.write_reg(0x48, 2, 0x0020); // inside: no BG0, effects only
        g.write_reg(0x4A, 2, 0x003F);
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[3], 0x0000FF);
        assert_eq!(o[4], RED);
    }

    #[test]
    fn alpha_blend_bg0_over_backdrop() {
        let (mut g, mut tv, pal, oam) = text_scene();
        g.write_reg(0x50, 2, 0x2041); // alpha, BG0 first, backdrop second
        g.write_reg(0x52, 2, 0x0808); // 8/16 + 8/16
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        // r = 31*8/16 = 15, b = 15
        assert_eq!(o[0], expand(15 | 15 << 10));
    }

    #[test]
    fn opaque_3d_over_a_second_target_ignores_eva_evb() {
        let (mut g, mut tv, pal, oam) = text_scene();
        g.write_reg(0, 4, 0x0001_0108); // BG0 = 3D
        g.write_reg(0x50, 2, 0x2041); // alpha, BG0 first, backdrop second
        g.write_reg(0x52, 2, 0); // EVA = EVB = 0 (Tales of Hearts after a menu)
        let mut layer = [0u32; 256];
        layer[0] = 0xFF00_FF00; // opaque green; x = 1 stays transparent
        let mut f = || 0u32;
        let mut env = Env2d {
            vram: &mut tv,
            pal: &pal,
            oam: &oam,
            layer3d: Some(&layer),
            main_ram_fifo: &mut f,
        };
        let mut out = [0u32; 256];
        g.render_line(0, &mut env, &mut out);
        assert_eq!(out[0], expand(31 << 5));
        assert_eq!(out[1], expand(0x7C00));
    }

    #[test]
    fn brightness_and_forced_blank() {
        let (mut g, mut tv, pal, oam) = text_scene();
        g.write_reg(0x6C, 2, 0x4000 | 16);
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[0], 0xFFFFFF);
        g.write_reg(0x6C, 2, 0);
        g.write_reg(0, 4, 0x0001_0180);
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[0], 0xFFFFFF);
    }

    #[test]
    fn direct_color_bitmap_and_vram_mode() {
        let mut g = Gpu2d::new(false);
        let mut tv = Tv::new();
        let pal = vec![0u8; 0x400];
        let oam = vec![0u8; 0x400];
        // mode 5, BG2 on; ext bitmap direct 256x256 at screen base 0
        g.write_reg(0, 4, 0x0001_0405);
        g.write_reg(0xC, 2, 0x4084); // size 256x256, bit7, bit2 -> direct
        g.write_reg(0x20, 2, 0x100); // PA = 1.0
        g.write_reg(0x26, 2, 0x100); // PD = 1.0
        tv.bg[2] = 0x1F;
        tv.bg[3] = 0x80;
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[1], RED);
        assert_eq!(o[0], 0);
        // VRAM display mode
        g.write_reg(0, 4, 0x0002_0000);
        tv.lcdc[0] = 0xE0;
        tv.lcdc[1] = 0x03;
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[0], GREEN);
    }

    #[test]
    fn capture_writes_vram() {
        let (mut g, mut tv, pal, oam) = text_scene();
        // capture 128x128 source A into bank 1
        g.write_reg(0x64, 4, 0x8000_0000 | 1 << 16);
        let _ = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(rd(&tv.lcdc, 0x20000), 0x801F);
        assert_eq!(rd(&tv.lcdc, 0x20000 + 16), 0xFC00);
        let first = rd(&tv.lcdc, 0x20000);
        run(&mut g, &mut tv, &pal, &oam, 1);
        // second captured line lands one 256-pixel row below, not right after the 128 pixels of line 0
        assert_eq!(rd(&tv.lcdc, 0x20000 + 512), first);
        for l in 2..128 {
            run(&mut g, &mut tv, &pal, &oam, l);
        }
        assert_eq!(g.read_reg(0x64, 4) >> 31, 0);
    }

    #[test]
    fn bitmap_obj_2d_mapping_steps_8_pixels_per_tile_number() {
        let (mut g, mut tv, pal, mut oam) = text_scene();
        // engine A: OBJ on, bitmap OBJ 2D with 256-pixel wide matrix (bit 5), no 1D mapping
        let dc = g.read_reg(0, 4) | 1 << 12 | 1 << 5;
        g.write_reg(0, 4, dc & !0x10);
        // 8x8 bitmap sprite (shape 0 size 0) at (0,0), bitmap mode (attr0 bits 10-11 = 3), tile number 3 => x offset 24 px
        let a0 = 3 << 10;
        oam[0..2].copy_from_slice(&(a0 as u16).to_le_bytes());
        oam[2..4].copy_from_slice(&0u16.to_le_bytes());
        oam[4..6].copy_from_slice(&(3u16 | 15 << 12).to_le_bytes());
        // pixel (24,0) of the matrix: opaque green; the 16-pixel-per-tile reading would look at (48,0)
        tv.obj[24 * 2..24 * 2 + 2].copy_from_slice(&0x83E0u16.to_le_bytes());
        let o = run(&mut g, &mut tv, &pal, &oam, 0);
        assert_eq!(o[0], GREEN);
    }
}
