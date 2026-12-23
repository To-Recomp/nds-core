//! Software rasterizer: perspective-correct scanline fill, depth/stencil logic, blending, fog, edges.
use super::geom::*;
use super::tex::*;

const A_TRANSW: u32 = 1 << 16;
const A_EDGE: u32 = 1 << 17;
const A_FOG: u32 = 1 << 18;
const A_STENCIL: u32 = 1 << 19;
const A_ID: u32 = 0x3F;
const A_TID_SHIFT: u32 = 8;

#[derive(Clone)]
pub struct RenderRegs {
    pub cnt: u16,
    pub alpha_ref: u8,
    pub clear_color: u32,
    pub clear_depth: u16,
    pub edge: [u16; 8],
    pub fog_color: u32,
    pub fog_off: u16,
    pub fog_tbl: [u8; 32],
    pub toon: [u16; 32],
    pub wbuf: bool,
    pub manual: bool,
}

pub struct Raster {
    color: Vec<u32>,
    depth: Vec<u32>,
    attr: Vec<u32>,
    order: Vec<u32>,
    shadow_drawn: bool,
}

struct Ctx<'a> {
    mode: u8,
    id: u32,
    alpha: i32,
    depth_eq: bool,
    trans: bool,
    set_depth: bool,
    fog: bool,
    tex: Option<TexParam>,
    mask: bool,
    shadow: bool,
    highlight: bool,
    alpha_test: bool,
    alpha_ref: i32,
    blend: bool,
    wbuf: bool,
    toon: &'a [u16; 32],
    snap: &'a TexSnap,
}

#[inline]
fn pack(r: i32, g: i32, b: i32, a: i32) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16) | ((a as u32) << 24)
}
#[inline]
fn up6(c: i32) -> i32 {
    if c == 0 {
        0
    } else {
        c * 2 + 1
    }
}
#[inline]
fn mod6(t: i32, v: i32) -> i32 {
    ((t + 1) * (v + 1) - 1) >> 6
}
#[inline]
fn mod5(t: i32, v: i32) -> i32 {
    ((t + 1) * (v + 1) - 1) >> 5
}
#[inline]
fn exp8(c: u32) -> u32 {
    (c << 2) | (c >> 4)
}

impl Raster {
    pub fn new() -> Self {
        Raster {
            color: vec![0; 256 * 192],
            depth: vec![0; 256 * 192],
            attr: vec![0; 256 * 192],
            order: Vec::new(),
            shadow_drawn: false,
        }
    }

    fn clear(&mut self, r: &RenderRegs) {
        let c = r.clear_color;
        let a = ((c >> 16) & 31) as i32;
        let col = pack(
            up6((c & 31) as i32),
            up6(((c >> 5) & 31) as i32),
            up6(((c >> 10) & 31) as i32),
            a,
        );
        let d = r.clear_depth as u32 & 0x7FFF;
        let depth = d * 0x200 + ((d + 1) / 0x8000) * 0x1FF;
        let attr = ((c >> 24) & 0x3F) | if c & 0x8000 != 0 { A_FOG } else { 0 };
        self.color.fill(col);
        self.depth.fill(depth);
        self.attr.fill(attr);
        self.shadow_drawn = false;
    }

    pub fn render(
        &mut self,
        geo: &GeoBuf,
        regs: &RenderRegs,
        snap: &TexSnap,
        out: &mut [[u32; 256]],
    ) {
        self.clear(regs);
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        for (i, p) in geo.polys.iter().enumerate() {
            if !p.trans {
                order.push(i as u32);
            }
        }
        let nopaque = order.len();
        for (i, p) in geo.polys.iter().enumerate() {
            if p.trans {
                order.push(i as u32);
            }
        }
        if !regs.manual {
            order[nopaque..].sort_by_key(|&i| {
                let p = &geo.polys[i as usize];
                (p.ymin, p.ymax)
            });
        }
        for &i in &order {
            let p = &geo.polys[i as usize];
            let cx = self.make_ctx(p, regs, snap);
            self.draw_poly(geo, p, &cx);
        }
        self.order = order;
        self.post(regs, out);
    }

    fn make_ctx<'a>(&self, p: &Poly, regs: &'a RenderRegs, snap: &'a TexSnap) -> Ctx<'a> {
        let attr = p.attr;
        let mode = ((attr >> 4) & 3) as u8;
        let id = (attr >> 24) & 0x3F;
        let alpha = ((attr >> 16) & 31) as i32;
        let tp = TexParam::new(p.tex, p.pltt);
        Ctx {
            mode,
            id,
            alpha: if alpha == 0 { 31 } else { alpha },
            depth_eq: attr & (1 << 14) != 0,
            trans: p.trans,
            set_depth: attr & (1 << 11) != 0,
            fog: attr & (1 << 15) != 0,
            tex: if regs.cnt & 1 != 0 && tp.fmt != 0 {
                Some(tp)
            } else {
                None
            },
            mask: mode == 3 && id == 0,
            shadow: mode == 3 && id != 0,
            highlight: regs.cnt & 2 != 0,
            alpha_test: regs.cnt & 4 != 0,
            alpha_ref: regs.alpha_ref as i32,
            blend: regs.cnt & 8 != 0,
            wbuf: regs.wbuf,
            toon: &regs.toon,
            snap,
        }
    }

    fn draw_poly(&mut self, geo: &GeoBuf, p: &Poly, cx: &Ctx) {
        let n = p.n as usize;
        let vs = &geo.verts[p.first as usize..p.first as usize + n];
        let wire = (p.attr >> 16) & 31 == 0;
        let mut av = [[0f32; 7]; 12];
        for (i, v) in vs.iter().enumerate() {
            av[i] = [
                v.z,
                v.q,
                v.r * v.q,
                v.g * v.q,
                v.b * v.q,
                v.s * v.q,
                v.t * v.q,
            ];
        }
        if cx.mask && self.shadow_drawn {
            for a in self.attr.iter_mut() {
                *a &= !A_STENCIL;
            }
            self.shadow_drawn = false;
        }
        if wire {
            for i in 0..n {
                let j = (i + 1) % n;
                self.line(cx, &vs[i], &vs[j], &av[i], &av[j]);
            }
            return;
        }
        let ymin = p.ymin.max(0);
        let ymax = p.ymax.min(192);
        for y in ymin..ymax {
            let yf = y as f32;
            let mut lx = f32::MAX;
            let mut rx = f32::MIN;
            let mut la = [0f32; 7];
            let mut ra = [0f32; 7];
            for e in 0..n {
                let (a, b) = (e, (e + 1) % n);
                let (mut ia, mut ib) = (a, b);
                if vs[ia].y == vs[ib].y {
                    continue;
                }
                if vs[ia].y > vs[ib].y {
                    std::mem::swap(&mut ia, &mut ib);
                }
                let (pa, pb) = (&vs[ia], &vs[ib]);
                if y < pa.y || y >= pb.y {
                    continue;
                }
                let t = (yf - pa.y as f32) / (pb.y - pa.y) as f32;
                let x = pa.x as f32 + (pb.x - pa.x) as f32 * t;
                if x < lx {
                    lx = x;
                    for k in 0..7 {
                        la[k] = av[ia][k] + (av[ib][k] - av[ia][k]) * t;
                    }
                }
                if x > rx {
                    rx = x;
                    for k in 0..7 {
                        ra[k] = av[ia][k] + (av[ib][k] - av[ia][k]) * t;
                    }
                }
            }
            if lx > rx {
                continue;
            }
            let x0 = (lx + 0.5).floor() as i32;
            let x1 = (rx + 0.5).floor() as i32;
            if x1 <= x0 {
                continue;
            }
            let inv = 1.0 / (rx - lx).max(1e-6);
            let mut d = [0f32; 7];
            for k in 0..7 {
                d[k] = (ra[k] - la[k]) * inv;
            }
            let xs = x0.max(0);
            let xe = x1.min(256);
            let off = (xs as f32 + 0.5 - lx).max(0.0);
            let mut a = [0f32; 7];
            for k in 0..7 {
                a[k] = la[k] + d[k] * off;
            }
            let row_edge = y == ymin || y == ymax - 1;
            for x in xs..xe {
                let edge = row_edge || x == x0 || x == x1 - 1;
                self.frag(cx, x as usize, y as usize, &a, edge);
                for k in 0..7 {
                    a[k] += d[k];
                }
            }
        }
    }

    fn line(&mut self, cx: &Ctx, a: &SVert, b: &SVert, aa: &[f32; 7], ba: &[f32; 7]) {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let steps = dx.abs().max(dy.abs()).max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = a.x + (dx as f32 * t).round() as i32;
            let y = a.y + (dy as f32 * t).round() as i32;
            if !(0..256).contains(&x) || !(0..192).contains(&y) {
                continue;
            }
            let mut at = [0f32; 7];
            for k in 0..7 {
                at[k] = aa[k] + (ba[k] - aa[k]) * t;
            }
            self.frag(cx, x as usize, y as usize, &at, true);
        }
    }

    #[inline]
    fn frag(&mut self, cx: &Ctx, x: usize, y: usize, a: &[f32; 7], edge: bool) {
        let i = y * 256 + x;
        let q = a[1].max(1e-12);
        let w = 1.0 / q;
        let depth = if cx.wbuf {
            (w as u32).min(0xFF_FFFF)
        } else {
            (a[0].max(0.0) as u32).min(0xFF_FFFF)
        };
        let dd = self.depth[i];
        let pass = if cx.depth_eq {
            (depth as i64 - dd as i64).abs() <= 0x200
        } else {
            depth < dd
        };
        if cx.mask {
            if !pass {
                self.attr[i] |= A_STENCIL;
            }
            return;
        }
        if !pass {
            return;
        }
        let at = self.attr[i];
        if cx.shadow && (at & A_STENCIL == 0 || (at & A_ID) == cx.id) {
            return;
        }
        let vr = ((a[2] * w) as i32).clamp(0, 63);
        let vg = ((a[3] * w) as i32).clamp(0, 63);
        let vb = ((a[4] * w) as i32).clamp(0, 63);
        let (mut r, mut g, mut b);
        let mut al = cx.alpha;
        let mut tex: Option<(i32, i32, i32, i32)> = None;
        if let Some(tp) = &cx.tex {
            let s = ((a[5] * w).floor() as i32) >> 4;
            let t = ((a[6] * w).floor() as i32) >> 4;
            let (c, ta) = tp.texel(cx.snap, s, t);
            tex = Some((
                up6((c & 31) as i32),
                up6(((c >> 5) & 31) as i32),
                up6(((c >> 10) & 31) as i32),
                ta as i32,
            ));
        }
        match cx.mode {
            1 => match tex {
                Some((tr, tg, tb, ta)) => {
                    if ta == 31 {
                        (r, g, b) = (tr, tg, tb);
                    } else if ta == 0 {
                        (r, g, b) = (vr, vg, vb);
                    } else {
                        r = (tr * ta + vr * (31 - ta)) >> 5;
                        g = (tg * ta + vg * (31 - ta)) >> 5;
                        b = (tb * ta + vb * (31 - ta)) >> 5;
                    }
                }
                None => (r, g, b) = (vr, vg, vb),
            },
            2 => {
                let tc = cx.toon[(vr >> 1) as usize & 31] as u32;
                let (cr, cg, cb) = (
                    up6((tc & 31) as i32),
                    up6(((tc >> 5) & 31) as i32),
                    up6(((tc >> 10) & 31) as i32),
                );
                if cx.highlight {
                    match tex {
                        Some((tr, tg, tb, ta)) => {
                            r = mod6(tr, vr);
                            g = mod6(tg, vr);
                            b = mod6(tb, vr);
                            al = mod5(ta, al);
                        }
                        None => (r, g, b) = (vr, vr, vr),
                    }
                    r = (r + cr).min(63);
                    g = (g + cg).min(63);
                    b = (b + cb).min(63);
                } else {
                    match tex {
                        Some((tr, tg, tb, ta)) => {
                            r = mod6(tr, cr);
                            g = mod6(tg, cg);
                            b = mod6(tb, cb);
                            al = mod5(ta, al);
                        }
                        None => (r, g, b) = (cr, cg, cb),
                    }
                }
            }
            _ => match tex {
                Some((tr, tg, tb, ta)) => {
                    r = mod6(tr, vr);
                    g = mod6(tg, vg);
                    b = mod6(tb, vb);
                    al = mod5(ta, al);
                }
                None => (r, g, b) = (vr, vg, vb),
            },
        }
        if al == 0 || (cx.alpha_test && al <= cx.alpha_ref) {
            return;
        }
        let fogbit = if cx.fog { A_FOG } else { 0 };
        if al < 31 && cx.blend {
            if cx.trans && at & A_TRANSW != 0 && ((at >> A_TID_SHIFT) & A_ID) == cx.id {
                return;
            }
            let d = self.color[i];
            let da = (d >> 24) as i32;
            let (nr, ng, nb, na);
            if da == 0 {
                (nr, ng, nb, na) = (r, g, b, al);
            } else {
                let dr = (d & 0xFF) as i32;
                let dg = ((d >> 8) & 0xFF) as i32;
                let db = ((d >> 16) & 0xFF) as i32;
                nr = (r * (al + 1) + dr * (31 - al)) >> 5;
                ng = (g * (al + 1) + dg * (31 - al)) >> 5;
                nb = (b * (al + 1) + db * (31 - al)) >> 5;
                na = da.max(al);
            }
            self.color[i] = pack(nr, ng, nb, na);
            self.attr[i] = (at & (A_ID | A_STENCIL))
                | A_TRANSW
                | (cx.id << A_TID_SHIFT)
                | fogbit
                | (at & A_EDGE);
            if cx.set_depth {
                self.depth[i] = depth;
            }
        } else {
            self.color[i] = pack(r, g, b, 31);
            self.depth[i] = depth;
            self.attr[i] = cx.id | (at & A_STENCIL) | fogbit | if edge { A_EDGE } else { 0 };
        }
        if cx.shadow {
            self.shadow_drawn = true;
        }
    }

    fn fog_density(regs: &RenderRegs, z24: u32) -> i32 {
        let shift = ((regs.cnt >> 8) & 15).min(10) as i32;
        let step = 0x400 >> shift;
        let dz = (z24 >> 9) as i32 - (regs.fog_off & 0x7FFF) as i32;
        let t = &regs.fog_tbl;
        let d = if dz < 0 {
            t[0] as i32
        } else {
            let i = (dz / step) as usize;
            if i >= 32 {
                t[31] as i32
            } else if i == 0 {
                t[0] as i32
            } else {
                let f = dz % step;
                let (d0, d1) = (t[i - 1] as i32, t[i] as i32);
                d0 + (d1 - d0) * f / step
            }
        };
        let d = d & 0x7F;
        if d >= 127 {
            128
        } else {
            d
        }
    }

    /// Edge marking applies only where a 4-neighbour belongs to a different polygon ID and lies behind this pixel.
    fn is_boundary(&self, x: usize, y: usize) -> bool {
        let i = y * 256 + x;
        let (id, d) = (self.attr[i] & A_ID, self.depth[i]);
        let chk = |j: usize| (self.attr[j] & A_ID) != id && self.depth[j] >= d;
        (x > 0 && chk(i - 1))
            || (x < 255 && chk(i + 1))
            || (y > 0 && chk(i - 256))
            || (y < 191 && chk(i + 256))
    }

    fn post(&mut self, regs: &RenderRegs, out: &mut [[u32; 256]]) {
        let edge_on = regs.cnt & (1 << 5) != 0;
        let fog_on = regs.cnt & (1 << 7) != 0;
        let fog_alpha_only = regs.cnt & (1 << 6) != 0;
        let fc = regs.fog_color;
        let (fr, fg, fb, fa) = (
            up6((fc & 31) as i32),
            up6(((fc >> 5) & 31) as i32),
            up6(((fc >> 10) & 31) as i32),
            ((fc >> 16) & 31) as i32,
        );
        for y in 0..192 {
            let row = &mut out[y];
            for x in 0..256 {
                let i = y * 256 + x;
                let at = self.attr[i];
                let mut c = self.color[i];
                if edge_on && at & A_EDGE != 0 && self.is_boundary(x, y) {
                    let e = regs.edge[((at & A_ID) >> 3) as usize] as u32;
                    c = pack(
                        up6((e & 31) as i32),
                        up6(((e >> 5) & 31) as i32),
                        up6(((e >> 10) & 31) as i32),
                        31,
                    );
                }
                if fog_on && at & A_FOG != 0 {
                    let d = Self::fog_density(regs, self.depth[i]);
                    let (r, g, b, a) = (
                        (c & 0xFF) as i32,
                        ((c >> 8) & 0xFF) as i32,
                        ((c >> 16) & 0xFF) as i32,
                        (c >> 24) as i32,
                    );
                    let na = (a * (128 - d) + fa * d) >> 7;
                    if fog_alpha_only {
                        c = pack(r, g, b, na);
                    } else {
                        c = pack(
                            (r * (128 - d) + fr * d) >> 7,
                            (g * (128 - d) + fg * d) >> 7,
                            (b * (128 - d) + fb * d) >> 7,
                            na,
                        );
                    }
                }
                let a = c >> 24;
                row[x] = if a == 0 {
                    0
                } else {
                    let a8 = (a << 3) | (a >> 2);
                    (a8 << 24)
                        | (exp8(c & 0xFF) << 16)
                        | (exp8((c >> 8) & 0xFF) << 8)
                        | exp8((c >> 16) & 0xFF)
                };
            }
        }
    }
}
