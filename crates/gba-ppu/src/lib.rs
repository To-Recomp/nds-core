//! GBA PPU. See crates/gba-ppu API in docs/GBA.md.

pub const W: usize = 240;
pub const H: usize = 160;

const TRANSP: u16 = 0x8000;

#[derive(Clone)]
pub struct Ppu {
    pub frame: Vec<u32>,
    regs: [u16; 0x2C],
    /// Latched BGxX / BGxY registers (28-bit signed), index 0 = BG2, 1 = BG3.
    bgx: [i32; 2],
    bgy: [i32; 2],
    /// Internal reference points.
    rx: [i32; 2],
    ry: [i32; 2],
    /// The finer / wider picture, when one is asked for (not machine state).
    hq: Option<HqOut>,
}

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

fn sext28(v: u32) -> i32 {
    (((v & 0x0FFF_FFFF) << 4) as i32) >> 4
}

fn rd16(buf: &[u8], addr: usize) -> u16 {
    if addr + 1 < buf.len() {
        buf[addr] as u16 | (buf[addr + 1] as u16) << 8
    } else {
        0
    }
}

fn rd8(buf: &[u8], addr: usize) -> u8 {
    buf.get(addr).copied().unwrap_or(0)
}

fn expand(c: u16) -> u32 {
    let e = |v: u32| (v << 3) | (v >> 2);
    let r = e((c & 31) as u32);
    let g = e(((c >> 5) & 31) as u32);
    let b = e(((c >> 10) & 31) as u32);
    (r << 16) | (g << 8) | b
}

fn chan(c: u16, s: u32) -> u32 {
    ((c >> s) & 31) as u32
}

fn blend_alpha(a: u16, b: u16, eva: u32, evb: u32) -> u16 {
    let mut out = 0u16;
    for s in [0, 5, 10] {
        let v = ((chan(a, s) * eva + chan(b, s) * evb) >> 4).min(31);
        out |= (v as u16) << s;
    }
    out
}

fn brighten(c: u16, evy: u32) -> u16 {
    let mut out = 0u16;
    for s in [0, 5, 10] {
        let v = chan(c, s);
        out |= ((v + (((31 - v) * evy) >> 4)) as u16) << s;
    }
    out
}

fn darken(c: u16, evy: u32) -> u16 {
    let mut out = 0u16;
    for s in [0, 5, 10] {
        let v = chan(c, s);
        out |= ((v - ((v * evy) >> 4)) as u16) << s;
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    None,
    Text,
    Affine,
    Bitmap,
}

struct ObjLine {
    col: [u16; W],
    pri: [u8; W],
    semi: [bool; W],
    win: [bool; W],
}

const SPRITE_SIZES: [[(i32, i32); 4]; 3] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
];

impl Ppu {
    /// Every field, in order, for save states (see `nds_state`).
    pub fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Ppu {
            frame,
            regs,
            bgx,
            bgy,
            rx,
            ry,
            hq: _,
        } = self;
        s.u32_vec(frame);
        s.u16s(regs);
        s.i32s(bgx);
        s.i32s(bgy);
        s.i32s(rx);
        s.i32s(ry);
    }

    pub fn new() -> Self {
        Ppu {
            frame: vec![0; W * H],
            regs: [0; 0x2C],
            bgx: [0; 2],
            bgy: [0; 2],
            rx: [0; 2],
            ry: [0; 2],
            hq: None,
        }
    }

    pub fn read_reg(&self, off: u32) -> u16 {
        let off = off & !1;
        match off {
            0x00 | 0x02 | 0x08..=0x0E | 0x48 | 0x4A | 0x50 | 0x52 => self.regs[(off / 2) as usize],
            _ => 0,
        }
    }

    pub fn write_reg(&mut self, off: u32, v: u16) {
        let off = off & !1;
        if off > 0x56 {
            return;
        }
        self.regs[(off / 2) as usize] = v;
        if (0x28..=0x2E).contains(&off) || (0x38..=0x3E).contains(&off) {
            let i = if off >= 0x30 { 1 } else { 0 };
            let base = 0x14 + i * 8;
            self.bgx[i] = sext28(self.regs[base] as u32 | (self.regs[base + 1] as u32) << 16);
            self.bgy[i] = sext28(self.regs[base + 2] as u32 | (self.regs[base + 3] as u32) << 16);
            // Only the written reference point reloads.
            if off & 4 == 0 {
                self.rx[i] = self.bgx[i];
            } else {
                self.ry[i] = self.bgy[i];
            }
        }
    }

    /// Draw a finer and/or wider picture next to `frame` from the next line on (see [`HqOut`]); (1, false) turns it off.
    pub fn set_quality(&mut self, scale: usize, wide: bool) {
        let scale = scale.clamp(1, 4);
        self.hq = match (scale, wide, self.hq.as_ref()) {
            (1, false, _) => None,
            (_, _, Some(h)) if h.scale == scale && h.wide == wide => return,
            _ => Some(HqOut::new(scale, wide)),
        };
    }

    /// The picture of [`Ppu::set_quality`] with its width and height in pixels.
    pub fn hq_frame(&self) -> Option<(&[u32], usize, usize)> {
        let h = self.hq.as_ref()?;
        Some((h.pixels(), h.width(), H * h.scale))
    }

    pub fn start_frame(&mut self) {
        self.rx = self.bgx;
        self.ry = self.bgy;
    }

    fn reg(&self, off: usize) -> u16 {
        self.regs[off / 2]
    }

    fn kind(mode: u16, bg: usize) -> Kind {
        match (mode, bg) {
            (0, _) => Kind::Text,
            (1, 0) | (1, 1) => Kind::Text,
            (1, 2) => Kind::Affine,
            (2, 2) | (2, 3) => Kind::Affine,
            (3..=5, 2) => Kind::Bitmap,
            _ => Kind::None,
        }
    }

    /// The whole tile plane of text background `bg` (0-3) as its registers describe it now (debugging aid): (width, height,
    /// XRGB8888 pixels, scroll x, scroll y) of the 256x256 to 512x512 plane, no sprites, no priority, no mosaic. Shows how much
    /// of the plane beyond the 240x160 screen a game keeps filled, i.e. what a wider picture could show. None when `bg` is not
    /// a text background in the current mode.
    pub fn debug_plane(
        &self,
        bg: usize,
        vram: &[u8],
        pal: &[u8],
    ) -> Option<(usize, usize, Vec<u32>, usize, usize)> {
        if Self::kind(self.reg(0) & 7, bg) as u8 != Kind::Text as u8 {
            return None;
        }
        let cnt = self.reg(0x08 + bg * 2) as usize;
        let (hofs, vofs) = (
            (self.reg(0x10 + bg * 4) & 0x1FF) as usize,
            (self.reg(0x12 + bg * 4) & 0x1FF) as usize,
        );
        let (cbase, sbase, bpp8, size) = (
            ((cnt >> 2) & 3) * 0x4000,
            ((cnt >> 8) & 31) * 0x800,
            cnt & 0x80 != 0,
            cnt >> 14,
        );
        let (w, h) = (
            if size & 1 != 0 { 512 } else { 256 },
            if size & 2 != 0 { 512 } else { 256 },
        );
        let mut px = vec![0u32; w * h];
        for py in 0..h {
            for x in 0..w {
                let mut sb = sbase;
                if x >= 256 {
                    sb += 0x800;
                }
                if py >= 256 {
                    sb += if size == 3 { 0x1000 } else { 0x800 };
                }
                let e = rd16(vram, sb + (((py & 255) / 8) * 32 + ((x & 255) / 8)) * 2) as usize;
                let (mut tx, mut ty) = (x & 7, py & 7);
                if e & 0x400 != 0 {
                    tx = 7 - tx;
                }
                if e & 0x800 != 0 {
                    ty = 7 - ty;
                }
                let tile = e & 0x3FF;
                let c = if bpp8 {
                    let idx = rd8(vram, cbase + tile * 64 + ty * 8 + tx) as usize;
                    (idx != 0).then(|| rd16(pal, idx * 2))
                } else {
                    let b = rd8(vram, cbase + tile * 32 + ty * 4 + tx / 2);
                    let idx = if tx & 1 != 0 { b >> 4 } else { b & 15 } as usize;
                    (idx != 0).then(|| rd16(pal, (((e >> 12) & 15) * 16 + idx) * 2))
                };
                px[py * w + x] = c.map_or(0x00202020, |c| expand(c & 0x7FFF));
            }
        }
        Some((w, h, px, hofs, vofs))
    }

    pub fn render_line(&mut self, y: usize, vram: &[u8], pal: &[u8], oam: &[u8]) {
        if y >= H {
            return;
        }
        let dispcnt = self.reg(0);
        let mode = dispcnt & 7;
        let row = &mut [0u32; W];

        if dispcnt & 0x80 != 0 {
            row.fill(0x00FF_FFFF);
        } else {
            let mosaic = self.reg(0x4C);
            let bgmh = (mosaic & 15) as usize + 1;
            let bgmv = ((mosaic >> 4) & 15) as usize + 1;

            // Background lines.
            let mut bgl = [[TRANSP; W]; 4];
            let mut active = [false; 4];
            for bg in 0..4 {
                if dispcnt & (0x100 << bg) == 0 {
                    continue;
                }
                let k = Self::kind(mode, bg);
                if k == Kind::None {
                    continue;
                }
                active[bg] = true;
                let cnt = self.reg(0x08 + bg * 2);
                let mos = cnt & 0x40 != 0;
                let mut line = [TRANSP; W];
                let (ly, rem) = if mos {
                    (y - y % bgmv, y % bgmv)
                } else {
                    (y, 0)
                };
                match k {
                    Kind::Text => self.text_line(bg, ly, vram, pal, &mut line),
                    _ => self.affine_line(bg, k, rem as i32, vram, pal, &mut line),
                }
                if mos && bgmh > 1 {
                    for x in 0..W {
                        bgl[bg][x] = line[x - x % bgmh];
                    }
                } else {
                    bgl[bg] = line;
                }
            }

            // Sprites.
            let mut obj = ObjLine {
                col: [TRANSP; W],
                pri: [4; W],
                semi: [false; W],
                win: [false; W],
            };
            if dispcnt & 0x1000 != 0 {
                self.sprite_line(y, mode, dispcnt, vram, pal, oam, &mut obj);
            }

            self.compose(y, dispcnt, &bgl, &active, &obj, pal, row);
            // Affine backgrounds (not mosaic ones) are what a finer or wider picture can show more of.
            let affine: [bool; 4] = std::array::from_fn(|b| {
                active[b]
                    && Self::kind(mode, b) == Kind::Affine
                    && (self.reg(0x08 + b * 2) & 0x40 == 0 || (bgmh == 1 && bgmv == 1))
            });
            if let Some(mut h) = self.hq.take() {
                if affine.iter().any(|&a| a) {
                    self.render_hq_affine(
                        y, &mut h, dispcnt, &bgl, &active, affine, &obj, vram, pal,
                    );
                } else {
                    h.replicate(y, row);
                }
                self.hq = Some(h);
            }
        }
        if dispcnt & 0x80 != 0 {
            if let Some(h) = self.hq.as_mut() {
                h.replicate(y, row);
            }
        }
        self.frame[y * W..(y + 1) * W].copy_from_slice(row);

        // Advance affine reference points.
        for i in 0..2 {
            let bg = i + 2;
            if Self::kind(mode, bg) == Kind::Affine
                || (i == 0 && Self::kind(mode, 2) == Kind::Bitmap)
            {
                let base = 0x20 + i * 0x10;
                self.rx[i] = self.rx[i].wrapping_add(self.reg(base + 2) as i16 as i32);
                self.ry[i] = self.ry[i].wrapping_add(self.reg(base + 6) as i16 as i32);
            }
        }
    }

    fn text_line(&self, bg: usize, y: usize, vram: &[u8], pal: &[u8], out: &mut [u16; W]) {
        let cnt = self.reg(0x08 + bg * 2) as usize;
        let hofs = (self.reg(0x10 + bg * 4) & 0x1FF) as usize;
        let vofs = (self.reg(0x12 + bg * 4) & 0x1FF) as usize;
        let cbase = ((cnt >> 2) & 3) * 0x4000;
        let sbase = ((cnt >> 8) & 31) * 0x800;
        let bpp8 = cnt & 0x80 != 0;
        let size = cnt >> 14;
        let wmask = if size & 1 != 0 { 511 } else { 255 };
        let hmask = if size & 2 != 0 { 511 } else { 255 };
        let py = (y + vofs) & hmask;
        for x in 0..W {
            let px = (x + hofs) & wmask;
            let mut sb = sbase;
            if px >= 256 {
                sb += 0x800;
            }
            if py >= 256 {
                sb += if size == 3 { 0x1000 } else { 0x800 };
            }
            let e = rd16(vram, sb + (((py & 255) / 8) * 32 + ((px & 255) / 8)) * 2) as usize;
            let tile = e & 0x3FF;
            let mut tx = px & 7;
            let mut ty = py & 7;
            if e & 0x400 != 0 {
                tx = 7 - tx;
            }
            if e & 0x800 != 0 {
                ty = 7 - ty;
            }
            if bpp8 {
                let idx = rd8(vram, cbase + tile * 64 + ty * 8 + tx) as usize;
                if idx != 0 {
                    out[x] = rd16(pal, idx * 2) & 0x7FFF;
                }
            } else {
                let b = rd8(vram, cbase + tile * 32 + ty * 4 + tx / 2);
                let idx = if tx & 1 != 0 { b >> 4 } else { b & 15 } as usize;
                if idx != 0 {
                    out[x] = rd16(pal, (((e >> 12) & 15) * 16 + idx) * 2) & 0x7FFF;
                }
            }
        }
    }

    /// `rem` = lines since the mosaic group start (reference point is rewound by that many lines).
    fn affine_line(
        &self,
        bg: usize,
        kind: Kind,
        rem: i32,
        vram: &[u8],
        pal: &[u8],
        out: &mut [u16; W],
    ) {
        let i = bg - 2;
        let base = 0x20 + i * 0x10;
        let pa = self.reg(base) as i16 as i32;
        let pb = self.reg(base + 2) as i16 as i32;
        let pc = self.reg(base + 4) as i16 as i32;
        let pd = self.reg(base + 6) as i16 as i32;
        let x0 = self.rx[i].wrapping_sub(pb.wrapping_mul(rem));
        let y0 = self.ry[i].wrapping_sub(pd.wrapping_mul(rem));
        let cnt = self.reg(0x08 + bg * 2) as usize;
        let dispcnt = self.reg(0);
        let mode = dispcnt & 7;
        let frame_base = if dispcnt & 0x10 != 0 { 0xA000 } else { 0 };
        let size = 128i32 << (cnt >> 14);
        let wrap = cnt & 0x2000 != 0;
        let cbase = ((cnt >> 2) & 3) * 0x4000;
        let sbase = ((cnt >> 8) & 31) * 0x800;
        for x in 0..W {
            let fx = x0.wrapping_add(pa.wrapping_mul(x as i32)) >> 8;
            let fy = y0.wrapping_add(pc.wrapping_mul(x as i32)) >> 8;
            if kind == Kind::Affine {
                let (mut tx, mut ty) = (fx, fy);
                if wrap {
                    tx &= size - 1;
                    ty &= size - 1;
                } else if tx < 0 || ty < 0 || tx >= size || ty >= size {
                    continue;
                }
                let (tx, ty) = (tx as usize, ty as usize);
                let tile = rd8(vram, sbase + (ty / 8) * (size as usize / 8) + tx / 8) as usize;
                let idx = rd8(vram, cbase + tile * 64 + (ty & 7) * 8 + (tx & 7)) as usize;
                if idx != 0 {
                    out[x] = rd16(pal, idx * 2) & 0x7FFF;
                }
            } else {
                let (w, h) = match mode {
                    5 => (160, 128),
                    _ => (240, 160),
                };
                if fx < 0 || fy < 0 || fx >= w || fy >= h {
                    continue;
                }
                let (fx, fy) = (fx as usize, fy as usize);
                match mode {
                    3 => out[x] = rd16(vram, (fy * 240 + fx) * 2) & 0x7FFF,
                    4 => {
                        let idx = rd8(vram, frame_base + fy * 240 + fx) as usize;
                        if idx != 0 {
                            out[x] = rd16(pal, idx * 2) & 0x7FFF;
                        }
                    }
                    _ => out[x] = rd16(vram, frame_base + (fy * 160 + fx) * 2) & 0x7FFF,
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sprite_line(
        &self,
        y: usize,
        mode: u16,
        dispcnt: u16,
        vram: &[u8],
        pal: &[u8],
        oam: &[u8],
        obj: &mut ObjLine,
    ) {
        let one_d = dispcnt & 0x40 != 0;
        let mosaic = self.reg(0x4C);
        let omh = ((mosaic >> 8) & 15) as i32 + 1;
        let omv = ((mosaic >> 12) & 15) as usize + 1;
        let y = y as i32;
        for n in 0..128 {
            let o = n * 8;
            let a0 = rd16(oam, o) as i32;
            let a1 = rd16(oam, o + 2) as i32;
            let a2 = rd16(oam, o + 4) as usize;
            let affine = a0 & 0x100 != 0;
            if !affine && a0 & 0x200 != 0 {
                continue;
            }
            let omode = (a0 >> 10) & 3;
            if omode == 3 {
                continue;
            }
            let tile0 = a2 & 0x3FF;
            if mode >= 3 && tile0 < 512 {
                continue;
            }
            let shape = ((a0 >> 14) & 3) as usize;
            if shape == 3 {
                continue;
            }
            let (w, h) = SPRITE_SIZES[shape][((a1 >> 14) & 3) as usize];
            let dbl = affine && a0 & 0x200 != 0;
            let (bw, bh) = if dbl { (w * 2, h * 2) } else { (w, h) };
            let mos = a0 & 0x1000 != 0;
            let ym = if mos { y - y % omv as i32 } else { y };
            let dy = (ym - (a0 & 255)) & 255;
            if dy >= bh {
                continue;
            }
            let sx = ((a1 & 0x1FF) << 23) >> 23;
            let bpp8 = a0 & 0x2000 != 0;
            let pri = ((a2 >> 10) & 3) as u8;
            let palbank = (a2 >> 12) & 15;
            let (pa, pb, pc, pd) = if affine {
                let g = ((a1 >> 9) & 31) as usize * 32;
                (
                    rd16(oam, g + 6) as i16 as i32,
                    rd16(oam, g + 14) as i16 as i32,
                    rd16(oam, g + 22) as i16 as i32,
                    rd16(oam, g + 30) as i16 as i32,
                )
            } else {
                (0, 0, 0, 0)
            };
            for ix_screen in 0..bw {
                let x = sx + ix_screen;
                if x < 0 || x >= W as i32 {
                    continue;
                }
                let xu = x as usize;
                // Window sprites only matter where not yet in the window; normal sprites need priority.
                if omode != 2 && obj.col[xu] != TRANSP && obj.pri[xu] <= pri {
                    continue;
                }
                if omode == 2 && obj.win[xu] {
                    continue;
                }
                let mut ix = ix_screen;
                if mos {
                    let xm = x - x % omh;
                    let l = xm - sx;
                    if l >= 0 && l < bw {
                        ix = l;
                    }
                }
                let (tx, ty);
                if affine {
                    let cx = ix - bw / 2;
                    let cy = dy - bh / 2;
                    tx = ((pa * cx + pb * cy) >> 8) + w / 2;
                    ty = ((pc * cx + pd * cy) >> 8) + h / 2;
                    if tx < 0 || ty < 0 || tx >= w || ty >= h {
                        continue;
                    }
                } else {
                    tx = if a1 & 0x1000 != 0 { w - 1 - ix } else { ix };
                    ty = if a1 & 0x2000 != 0 { h - 1 - dy } else { dy };
                }
                let (tx, ty) = (tx as usize, ty as usize);
                let unit = if bpp8 { 2 } else { 1 };
                let tnum = if one_d {
                    tile0 + (ty / 8) * (w as usize / 8) * unit + (tx / 8) * unit
                } else {
                    tile0 + (ty / 8) * 32 + (tx / 8) * unit
                } & 0x3FF;
                let tb = 0x10000 + tnum * 32;
                let idx = if bpp8 {
                    rd8(vram, tb + (ty & 7) * 8 + (tx & 7)) as usize
                } else {
                    let b = rd8(vram, tb + (ty & 7) * 4 + (tx & 7) / 2);
                    (if tx & 1 != 0 { b >> 4 } else { b & 15 }) as usize
                };
                if idx == 0 {
                    continue;
                }
                if omode == 2 {
                    obj.win[xu] = true;
                    continue;
                }
                let pi = if bpp8 { idx } else { palbank * 16 + idx };
                obj.col[xu] = rd16(pal, 0x200 + pi * 2) & 0x7FFF;
                obj.pri[xu] = pri;
                obj.semi[xu] = omode == 1;
            }
        }
    }

    /// The per-line constants of [`Ppu::compose`]: backdrop, priorities, windows and blending.
    fn compose_ctx(&self, y: usize, dispcnt: u16, pal: &[u8]) -> Cmp {
        let bldcnt = self.reg(0x50);
        let alpha = self.reg(0x52);
        Cmp {
            y,
            backdrop: rd16(pal, 0) & 0x7FFF,
            bgpri: std::array::from_fn(|i| (self.reg(0x08 + i * 2) & 3) as u8),
            winin: self.reg(0x48),
            winout: self.reg(0x4A),
            win0: dispcnt & 0x2000 != 0,
            win1: dispcnt & 0x4000 != 0,
            winobj: dispcnt & 0x8000 != 0,
            bldcnt,
            bmode: (bldcnt >> 6) & 3,
            eva: ((alpha & 31) as u32).min(16),
            evb: (((alpha >> 8) & 31) as u32).min(16),
            evy: ((self.reg(0x54) & 31) as u32).min(16),
        }
    }

    /// The colour of screen column `x` of the line: `bg` are the four backgrounds' colours there (`TRANSP` = none), `obj` the sprite
    /// layer's (colour, priority, semi-transparent, window) there.
    #[inline]
    fn pixel(
        &self,
        c: &Cmp,
        x: usize,
        active: &[bool; 4],
        bg: [u16; 4],
        obj: (u16, u8, bool, bool),
    ) -> u16 {
        let in_range = |h: u16, v: u16, x: usize| -> bool {
            let (x1, mut x2) = ((h >> 8) as usize, (h & 255) as usize);
            let (y1, mut y2) = ((v >> 8) as usize, (v & 255) as usize);
            if x2 > W || x1 > x2 {
                x2 = W;
            }
            if y2 > H || y1 > y2 {
                y2 = H;
            }
            x >= x1 && x < x2 && c.y >= y1 && c.y < y2
        };
        let any_win = c.win0 || c.win1 || c.winobj;
        let mask: u16 = if !any_win {
            0x3F
        } else if c.win0 && in_range(self.reg(0x40), self.reg(0x44), x) {
            c.winin & 0x3F
        } else if c.win1 && in_range(self.reg(0x42), self.reg(0x46), x) {
            (c.winin >> 8) & 0x3F
        } else if c.winobj && obj.3 {
            (c.winout >> 8) & 0x3F
        } else {
            c.winout & 0x3F
        };

        // Top two layers: (color, layer bit index, semi-transparent).
        let mut found: [(u16, u8, bool); 2] = [(c.backdrop, 5, false); 2];
        let mut n = 0;
        'outer: for p in 0..4u8 {
            if mask & 0x10 != 0 && obj.0 != TRANSP && obj.1 == p {
                found[n] = (obj.0, 4, obj.2);
                n += 1;
                if n == 2 {
                    break 'outer;
                }
            }
            for b in 0..4 {
                if active[b] && mask & (1 << b) != 0 && c.bgpri[b] == p && bg[b] != TRANSP {
                    found[n] = (bg[b], b as u8, false);
                    n += 1;
                    if n == 2 {
                        break 'outer;
                    }
                }
            }
        }
        let (top, tl, semi) = found[0];
        let (second, sl, _) = found[1];
        let mut col = top;
        if mask & 0x20 != 0 {
            let second_ok = c.bldcnt & (0x100 << sl) != 0;
            if tl == 4 && semi && second_ok {
                col = blend_alpha(top, second, c.eva, c.evb);
            } else if c.bldcnt & (1 << tl) != 0 {
                match c.bmode {
                    1 if second_ok => col = blend_alpha(top, second, c.eva, c.evb),
                    2 => col = brighten(top, c.evy),
                    3 => col = darken(top, c.evy),
                    _ => {}
                }
            }
        }
        col
    }

    #[allow(clippy::too_many_arguments)]
    fn compose(
        &self,
        y: usize,
        dispcnt: u16,
        bgl: &[[u16; W]; 4],
        active: &[bool; 4],
        obj: &ObjLine,
        pal: &[u8],
        row: &mut [u32; W],
    ) {
        let c = self.compose_ctx(y, dispcnt, pal);
        for x in 0..W {
            let bg = [bgl[0][x], bgl[1][x], bgl[2][x], bgl[3][x]];
            row[x] = expand(self.pixel(
                &c,
                x,
                active,
                bg,
                (obj.col[x], obj.pri[x], obj.semi[x], obj.win[x]),
            ));
        }
    }

    /// Line `y` at `h.scale` times the resolution and, when wide, beyond both edges of the screen, for a line that has affine
    /// backgrounds (`affine`): those are sampled at the finer grid, every other layer is the console's own, taken at the screen
    /// column the finer column lies in (nothing beyond the screen's edges but the affine plane and the backdrop).
    #[allow(clippy::too_many_arguments)]
    fn render_hq_affine(
        &self,
        y: usize,
        h: &mut HqOut,
        dispcnt: u16,
        bgl: &[[u16; W]; 4],
        active: &[bool; 4],
        affine: [bool; 4],
        obj: &ObjLine,
        vram: &[u8],
        pal: &[u8],
    ) {
        let n = h.scale as i64;
        let e = if h.wide { WIDE_EXTRA as i32 } else { 0 };
        let w_hi = h.width();
        let c = self.compose_ctx(y, dispcnt, pal);
        let shift = (n as u32).trailing_zeros();
        let fdiv = |v: i64| -> i64 {
            if n == 3 {
                v.div_euclid(3)
            } else {
                v >> shift
            }
        };
        let row0 = y * h.scale;
        let mut memo_key = [u64::MAX; W];
        let mut memo_val = [0u32; W];
        let layers: Vec<(usize, i64, i64, i64, i64, i64, i64, i32, bool, usize, usize)> = (0
            ..2usize)
            .filter(|i| affine[i + 2])
            .map(|i| {
                let base = 0x20 + i * 0x10;
                let cnt = self.reg(0x08 + (i + 2) * 2) as usize;
                (
                    i + 2,
                    self.reg(base) as i16 as i64,
                    self.reg(base + 2) as i16 as i64,
                    self.reg(base + 4) as i16 as i64,
                    self.reg(base + 6) as i16 as i64,
                    self.rx[i] as i64,
                    self.ry[i] as i64,
                    128i32 << (cnt >> 14),
                    cnt & 0x2000 != 0,
                    ((cnt >> 2) & 3) * 0x4000,
                    ((cnt >> 8) & 31) * 0x800,
                )
            })
            .collect();
        for s in 0..n {
            let mut col = 0usize;
            for xs in -e..W as i32 + e {
                let xn = xs.clamp(0, W as i32 - 1) as usize;
                let inside = (0..W as i32).contains(&xs);
                for k in 0..n {
                    let mut bg = if inside {
                        [bgl[0][xn], bgl[1][xn], bgl[2][xn], bgl[3][xn]]
                    } else {
                        [TRANSP; 4]
                    };
                    let mut key = inside as u64;
                    for &(b, pa, pb, pc, pd, rx, ry, size, wrap, cbase, sbase) in &layers {
                        let u = xs as i64 * n + k;
                        let fx = fdiv(((rx * n + pa * u + pb * s) >> 8) * 1) as i32;
                        let fy = fdiv(((ry * n + pc * u + pd * s) >> 8) * 1) as i32;
                        let (mut tx, mut ty) = (fx, fy);
                        bg[b] = TRANSP;
                        if wrap {
                            tx &= size - 1;
                            ty &= size - 1;
                        } else if tx < 0 || ty < 0 || tx >= size || ty >= size {
                            key |= (TRANSP as u64) << (16 * (b - 1));
                            continue;
                        }
                        let (tx, ty) = (tx as usize, ty as usize);
                        let tile =
                            rd8(vram, sbase + (ty / 8) * (size as usize / 8) + tx / 8) as usize;
                        let idx = rd8(vram, cbase + tile * 64 + (ty & 7) * 8 + (tx & 7)) as usize;
                        if idx != 0 {
                            bg[b] = rd16(pal, idx * 2) & 0x7FFF;
                        }
                        key |= (bg[b] as u64) << (16 * (b - 1));
                    }
                    let v = if memo_key[xn] == key {
                        memo_val[xn]
                    } else {
                        let o = if inside {
                            (obj.col[xn], obj.pri[xn], obj.semi[xn], obj.win[xn])
                        } else {
                            (TRANSP, 4, false, false)
                        };
                        let v = expand(self.pixel(&c, xn, active, bg, o));
                        memo_key[xn] = key;
                        memo_val[xn] = v;
                        v
                    };
                    h.buf[(row0 + s as usize) * w_hi + col] = v;
                    col += 1;
                }
            }
        }
    }
}

/// See [`Ppu::compose_ctx`].
struct Cmp {
    y: usize,
    backdrop: u16,
    bgpri: [u8; 4],
    winin: u16,
    winout: u16,
    win0: bool,
    win1: bool,
    winobj: bool,
    bldcnt: u16,
    bmode: u16,
    eva: u32,
    evb: u32,
    evy: u32,
}

/// Columns the wide picture adds on each side of the 240 of the console (284 in all: 16:9 at 160 lines).
pub const WIDE_EXTRA: usize = 22;

/// An optional second picture, drawn together with the console's own: `scale` times its size in both directions, and with `wide`
/// 2 x [`WIDE_EXTRA`] more columns (before scaling). Only affine backgrounds (the world map of Tales of Phantasia) are drawn again at
/// the finer grid, and beyond the screen's edges when wide; every other scene is the console's picture repeated `scale` times,
/// centred between black bars when wide: tile backgrounds and sprites hold no data beyond 240 columns and none finer than a pixel.
#[derive(Clone)]
pub struct HqOut {
    pub scale: usize,
    pub wide: bool,
    buf: Vec<u32>,
}

impl HqOut {
    pub fn new(scale: usize, wide: bool) -> HqOut {
        let scale = scale.clamp(1, 4);
        let mut o = HqOut {
            scale,
            wide,
            buf: Vec::new(),
        };
        o.buf = vec![0; o.width() * H * scale];
        o
    }

    /// Columns of a picture row.
    pub fn width(&self) -> usize {
        (W + if self.wide { 2 * WIDE_EXTRA } else { 0 }) * self.scale
    }

    /// The whole picture: `width()` x `H * scale` pixels, XRGB8888.
    pub fn pixels(&self) -> &[u32] {
        &self.buf
    }

    /// The console's own row `y` repeated `scale` times in both directions, black beyond it when wide.
    fn replicate(&mut self, y: usize, src: &[u32; W]) {
        let (n, w) = (self.scale, self.width());
        let margin = if self.wide { WIDE_EXTRA * n } else { 0 };
        let first = y * n * w;
        {
            let dst = &mut self.buf[first..first + w];
            dst[..margin].fill(0);
            dst[w - margin..].fill(0);
            for (x, &p) in src.iter().enumerate() {
                dst[margin + x * n..margin + (x + 1) * n].fill(p);
            }
        }
        for k in 1..n {
            self.buf.copy_within(first..first + w, first + k * w);
        }
    }
}

#[cfg(test)]
mod tests;
