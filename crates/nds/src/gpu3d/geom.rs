//! Geometry engine: matrices, vertex pipeline, lighting, clipping, polygon assembly, commands.
use super::Gpu3d;

/// 4x4 matrix, column-major (`m[col*4+row]`), 20.12 fixed point.
pub type Mat = [i32; 16];
pub const IDENT: Mat = [
    0x1000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000,
];

/// `a * b` (column-vector convention: applies `b` first), 64-bit accumulate then >>12.
pub fn mat_mul(a: &Mat, b: &Mat) -> Mat {
    let mut o = [0; 16];
    for c in 0..4 {
        for r in 0..4 {
            let mut s: i64 = 0;
            for k in 0..4 {
                s += a[k * 4 + r] as i64 * b[c * 4 + k] as i64;
            }
            o[c * 4 + r] = (s >> 12) as i32;
        }
    }
    o
}

pub fn mat_vec(m: &Mat, v: [i32; 4]) -> [i32; 4] {
    let mut o = [0; 4];
    for r in 0..4 {
        let mut s: i64 = 0;
        for c in 0..4 {
            s += m[c * 4 + r] as i64 * v[c] as i64;
        }
        o[r] = (s >> 12) as i32;
    }
    o
}

/// Clip-space vertex with attributes (colors are 6-bit per channel).
#[derive(Clone, Copy, Default, Debug)]
pub struct Vtx {
    pub p: [i32; 4],
    pub r: i32,
    pub g: i32,
    pub b: i32,
    pub s: i32,
    pub t: i32,
}

#[inline]
fn dist(v: &Vtx, plane: usize) -> i64 {
    let (x, y, z, w) = (v.p[0] as i64, v.p[1] as i64, v.p[2] as i64, v.p[3] as i64);
    match plane {
        0 => w + x,
        1 => w - x,
        2 => w + y,
        3 => w - y,
        4 => w + z,
        _ => w - z,
    }
}

pub fn needs_clip(vs: &[Vtx]) -> bool {
    vs.iter().any(|v| (0..6).any(|p| dist(v, p) < 0))
}

fn lerp_i(a: i32, b: i32, t: f64) -> i32 {
    (a as f64 + (b as f64 - a as f64) * t).round() as i32
}

fn lerp_vtx(a: &Vtx, b: &Vtx, t: f64) -> Vtx {
    Vtx {
        p: [
            lerp_i(a.p[0], b.p[0], t),
            lerp_i(a.p[1], b.p[1], t),
            lerp_i(a.p[2], b.p[2], t),
            lerp_i(a.p[3], b.p[3], t),
        ],
        r: lerp_i(a.r, b.r, t),
        g: lerp_i(a.g, b.g, t),
        b: lerp_i(a.b, b.b, t),
        s: lerp_i(a.s, b.s, t),
        t: lerp_i(a.t, b.t, t),
    }
}

/// Sutherland-Hodgman against the 6 frustum planes (-w<=x,y,z<=w).
pub fn clip_polygon(vs: &[Vtx]) -> Vec<Vtx> {
    let mut cur = vs.to_vec();
    for pl in 0..6 {
        if cur.is_empty() {
            break;
        }
        let mut nxt = Vec::with_capacity(cur.len() + 2);
        let n = cur.len();
        for i in 0..n {
            let a = cur[i];
            let b = cur[(i + 1) % n];
            let da = dist(&a, pl);
            let db = dist(&b, pl);
            if da >= 0 {
                nxt.push(a);
            }
            if (da >= 0) != (db >= 0) {
                let t = da as f64 / (da - db) as f64;
                nxt.push(lerp_vtx(&a, &b, t));
            }
        }
        cur = nxt;
    }
    cur
}

/// Screen-space vertex consumed by the rasterizer.
#[derive(Clone, Copy, Default, Debug)]
pub struct SVert {
    pub x: i32,
    pub y: i32,
    /// Linear depth 0..0xFFFFFF (z-buffer).
    pub z: f32,
    /// 1/w.
    pub q: f32,
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub s: f32,
    pub t: f32,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Poly {
    pub first: u32,
    pub n: u8,
    pub attr: u32,
    pub tex: u32,
    pub pltt: u32,
    pub ymin: i32,
    pub ymax: i32,
    pub trans: bool,
}

#[derive(Default)]
pub struct GeoBuf {
    pub polys: Vec<Poly>,
    pub verts: Vec<SVert>,
    pub w_buffer: bool,
    pub manual_sort: bool,
    /// Debug: polygons dropped per frame by reason [submitted, overflow, far-plane, clipped away, culled].
    pub drops: [u32; 5],
}

impl GeoBuf {
    pub fn clear(&mut self) {
        self.polys.clear();
        self.verts.clear();
        self.drops = [0; 5];
    }
}

pub const MAX_POLYS: usize = 2048;
pub const MAX_VERTS: usize = 6144;

/// Parameter count of each GX command.
pub fn param_count(cmd: u8) -> usize {
    match cmd {
        0x10 | 0x12 | 0x13 | 0x14 => 1,
        0x16 | 0x18 => 16,
        0x17 | 0x19 => 12,
        0x1A => 9,
        0x1B | 0x1C => 3,
        0x20..=0x22 => 1,
        0x23 => 2,
        0x24..=0x2B => 1,
        0x30..=0x33 => 1,
        0x34 => 32,
        0x40 => 1,
        0x50 => 1,
        0x60 => 1,
        0x70 => 3,
        0x71 => 2,
        0x72 => 1,
        _ => 0,
    }
}

/// Approximate geometry engine cycle cost per command (GPU clock = 33.5 MHz).
pub fn cmd_cycles(cmd: u8) -> i64 {
    match cmd {
        0x10 => 1,
        0x11 => 17,
        0x12 => 36,
        0x13 => 17,
        0x14 => 36,
        0x15 => 19,
        0x16 => 34,
        0x17 => 30,
        0x18 => 35,
        0x19 => 31,
        0x1A => 28,
        0x1B => 22,
        0x1C => 22,
        0x20 => 1,
        0x21 => 9,
        0x22 => 1,
        0x23 => 9,
        0x24 => 8,
        0x25..=0x28 => 8,
        0x29..=0x2B => 1,
        0x30 | 0x31 => 4,
        0x32 => 6,
        0x33 => 1,
        0x34 => 32,
        0x40 | 0x41 => 1,
        0x50 => 392,
        0x60 => 1,
        0x70 => 103,
        0x71 => 9,
        0x72 => 5,
        _ => 1,
    }
}

#[inline]
fn sext10(v: u32) -> i32 {
    ((v << 22) as i32) >> 22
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
fn rgb5(c: u32) -> [i32; 3] {
    [
        (c & 31) as i32,
        ((c >> 5) & 31) as i32,
        ((c >> 10) & 31) as i32,
    ]
}

fn load_4x4(p: &[u32]) -> Mat {
    let mut m = [0; 16];
    for i in 0..16 {
        m[i] = p[i] as i32;
    }
    m
}
fn load_4x3(p: &[u32]) -> Mat {
    let mut m = IDENT;
    for c in 0..4 {
        for r in 0..3 {
            m[c * 4 + r] = p[c * 3 + r] as i32;
        }
        m[c * 4 + 3] = if c == 3 { 0x1000 } else { 0 };
    }
    m
}
fn load_3x3(p: &[u32]) -> Mat {
    let mut m = IDENT;
    for c in 0..3 {
        for r in 0..3 {
            m[c * 4 + r] = p[c * 3 + r] as i32;
        }
    }
    m
}

impl Gpu3d {
    pub(super) fn clipmtx(&mut self) -> Mat {
        if self.clip_dirty {
            self.clip = mat_mul(&self.proj, &self.pos);
            self.clip_dirty = false;
        }
        self.clip
    }

    fn mtx_apply(&mut self, vec: bool, f: impl Fn(&Mat) -> Mat) {
        match self.mode {
            0 => {
                self.proj = f(&self.proj);
                self.clip_dirty = true;
            }
            1 => {
                self.pos = f(&self.pos);
                self.clip_dirty = true;
            }
            2 => {
                self.pos = f(&self.pos);
                if vec {
                    self.vecm = f(&self.vecm);
                }
                self.clip_dirty = true;
            }
            _ => self.texm = f(&self.texm),
        }
    }

    fn push_mtx(&mut self) {
        match self.mode {
            0 => {
                if self.proj_sp >= 1 {
                    self.mtx_err = true;
                } else {
                    self.proj_stack = self.proj;
                    self.proj_sp = 1;
                }
            }
            3 => {
                if self.tex_sp >= 1 {
                    self.mtx_err = true;
                } else {
                    self.tex_stack = self.texm;
                    self.tex_sp = 1;
                }
            }
            _ => {
                let sp = self.sp as usize;
                if sp >= 31 {
                    self.mtx_err = true;
                } else {
                    self.stack_pos[sp] = self.pos;
                    self.stack_vec[sp] = self.vecm;
                    self.sp += 1;
                }
            }
        }
    }

    fn pop_mtx(&mut self, n: i32) {
        match self.mode {
            0 => {
                if self.proj_sp == 0 {
                    self.mtx_err = true;
                } else {
                    self.proj = self.proj_stack;
                    self.proj_sp = 0;
                    self.clip_dirty = true;
                }
            }
            3 => {
                if self.tex_sp == 0 {
                    self.mtx_err = true;
                } else {
                    self.texm = self.tex_stack;
                    self.tex_sp = 0;
                }
            }
            _ => {
                let ns = self.sp as i32 - n;
                if !(0..=30).contains(&ns) {
                    self.mtx_err = true;
                } else {
                    self.sp = ns as u8;
                    self.pos = self.stack_pos[ns as usize];
                    self.vecm = self.stack_vec[ns as usize];
                    self.clip_dirty = true;
                }
            }
        }
    }

    fn exec_light_vector(&mut self, p: u32) {
        let idx = (p >> 30) as usize;
        let (x, y, z) = (sext10(p), sext10(p >> 10), sext10(p >> 20));
        let m = &self.vecm;
        let t = |a: usize| -> i32 {
            (((x as i64 * m[a] as i64 + y as i64 * m[a + 4] as i64 + z as i64 * m[a + 8] as i64)
                >> 12) as i32)
                .clamp(-512, 511)
        };
        self.light_vec[idx] = [t(0), t(1), t(2)];
    }

    fn exec_normal(&mut self, p: u32) {
        let n = [
            sext10(p) as i64,
            sext10(p >> 10) as i64,
            sext10(p >> 20) as i64,
        ];
        let m = &self.vecm;
        let t = |a: usize| -> i32 {
            (((n[0] * m[a] as i64 + n[1] * m[a + 4] as i64 + n[2] * m[a + 8] as i64) >> 12) as i32)
                .clamp(-512, 511)
        };
        let nv = [t(0), t(1), t(2)];
        // TexGen mode 2 transforms the untransformed (model-space) normal.
        self.normal_t = [n[0] as i32, n[1] as i32, n[2] as i32];
        let mut acc = [0i32; 3];
        let mut amb_acc = [0i32; 3];
        for l in 0..4 {
            if self.pend_attr & (1 << l) == 0 {
                continue;
            }
            let lv = self.light_vec[l];
            let lc = self.light_col[l];
            let d = -(lv[0] * nv[0] + lv[1] * nv[1] + lv[2] * nv[2]);
            let dl = (d >> 9).clamp(0, 511);
            let hx = lv[0] >> 1;
            let hy = lv[1] >> 1;
            let hz = (lv[2] - 512) >> 1;
            let sd = -(hx * nv[0] + hy * nv[1] + hz * nv[2]);
            let mut sl = (sd >> 9).clamp(0, 511);
            if d < 0 {
                sl = 0;
            }
            let sl = if self.shin_en {
                (self.shin[(sl >> 2) as usize] as i32) * 2
            } else {
                (sl * sl) >> 9
            };
            for c in 0..3 {
                acc[c] += lc[c] * self.diffuse[c] * dl + lc[c] * self.spec[c] * sl;
                amb_acc[c] += lc[c] * self.ambient[c];
            }
        }
        for c in 0..3 {
            self.color[c] = (self.emis[c] + acc[c] / (31 * 512) + amb_acc[c] / 31).clamp(0, 31);
        }
    }

    /// TEXIMAGE_PARAM bits 30-31 texgen. Mode 1: `S*m0 + T*m4 + m8 + m12` (S/T in 12.4, matrix 20.12) >> 12; the
    /// translation terms m8/m12 are added unscaled. Modes 2 and 3 add `(normal|vertex) * matrix` (>> 21 for the model-space
    /// 1.9 normal, >> 24 for the 1.3.12 vertex) to the raw S/T.
    fn texcoord_for_vertex(&self, v: [i32; 3]) -> (i32, i32) {
        let (s, t) = (self.tex_s as i64, self.tex_t as i64);
        let m = &self.texm;
        match self.teximg >> 30 {
            1 => {
                let f = |a: usize| -> i32 {
                    ((s * m[a] as i64 + t * m[a + 4] as i64 + m[a + 8] as i64 + m[a + 12] as i64)
                        >> 12) as i32
                };
                (f(0), f(1))
            }
            2 => {
                let n = self.normal_t;
                let f = |a: usize| -> i32 {
                    ((n[0] as i64 * m[a] as i64
                        + n[1] as i64 * m[a + 4] as i64
                        + n[2] as i64 * m[a + 8] as i64)
                        >> 21) as i32
                };
                (f(0) + self.tex_s, f(1) + self.tex_t)
            }
            3 => {
                let f = |a: usize| -> i32 {
                    ((v[0] as i64 * m[a] as i64
                        + v[1] as i64 * m[a + 4] as i64
                        + v[2] as i64 * m[a + 8] as i64)
                        >> 24) as i32
                };
                (f(0) + self.tex_s, f(1) + self.tex_t)
            }
            _ => (self.tex_s, self.tex_t),
        }
    }

    fn vertex(&mut self) {
        let clip = self.clipmtx();
        let c = mat_vec(&clip, [self.vx, self.vy, self.vz, 0x1000]);
        let (s, t) = self.texcoord_for_vertex([self.vx, self.vy, self.vz]);
        let v = Vtx {
            p: c,
            r: up6(self.color[0]),
            g: up6(self.color[1]),
            b: up6(self.color[2]),
            s,
            t,
        };
        self.push_vertex(v);
    }

    fn push_vertex(&mut self, v: Vtx) {
        if !self.begun {
            return;
        }
        let k = self.vcount;
        self.vcount += 1;
        match self.ptype {
            0 => {
                self.vbuf[(k % 3) as usize] = v;
                if k % 3 == 2 {
                    let t = [self.vbuf[0], self.vbuf[1], self.vbuf[2]];
                    self.emit_poly(&t);
                }
            }
            1 => {
                self.vbuf[(k % 4) as usize] = v;
                if k % 4 == 3 {
                    let q = self.vbuf;
                    self.emit_poly(&q);
                }
            }
            2 => {
                if k < 2 {
                    self.vbuf[k as usize] = v;
                } else {
                    let (a, b) = (self.vbuf[0], self.vbuf[1]);
                    let tri = if k & 1 == 0 { [a, b, v] } else { [b, a, v] };
                    self.vbuf[0] = b;
                    self.vbuf[1] = v;
                    self.emit_poly(&tri);
                }
            }
            _ => {
                if k < 2 {
                    self.vbuf[k as usize] = v;
                } else {
                    self.vbuf[2 + (k & 1) as usize] = v;
                    if k & 1 == 1 {
                        let b = self.vbuf;
                        self.vbuf[0] = b[2];
                        self.vbuf[1] = b[3];
                        self.emit_poly(&[b[0], b[1], b[3], b[2]]);
                    }
                }
            }
        }
    }

    fn emit_poly(&mut self, vs: &[Vtx]) {
        let attr = self.cur_attr;
        self.geo.drops[0] += 1;
        if self.geo.polys.len() >= MAX_POLYS || self.geo.verts.len() + vs.len() > MAX_VERTS {
            self.io[0x61] |= 0x20;
            self.geo.drops[1] += 1;
            return;
        }
        let tmp: Vec<Vtx>;
        let vs2: &[Vtx] = if needs_clip(vs) {
            if attr & (1 << 12) == 0 && vs.iter().any(|v| dist(v, 5) < 0) {
                self.geo.drops[2] += 1;
                return;
            }
            tmp = clip_polygon(vs);
            &tmp
        } else {
            vs
        };
        if vs2.len() < 3 {
            self.geo.drops[3] += 1;
            return;
        }
        let (x1, y1, x2, y2) = (
            self.vp[0] as f32,
            self.vp[1] as f32,
            self.vp[2] as f32,
            self.vp[3] as f32,
        );
        let vw = x2 - x1 + 1.0;
        let vh = y2 - y1 + 1.0;
        let top = 191.0 - y2;
        let mut sv = [SVert::default(); 12];
        let n = vs2.len().min(12);
        for i in 0..n {
            let v = &vs2[i];
            let w = (v.p[3] as f32).max(1.0);
            let ndx = v.p[0] as f32 / w;
            let ndy = v.p[1] as f32 / w;
            let ndz = v.p[2] as f32 / w;
            sv[i] = SVert {
                x: (x1 + (ndx + 1.0) * vw * 0.5).round() as i32,
                y: (top + (1.0 - ndy) * vh * 0.5).round() as i32,
                z: ((ndz + 1.0) * 0.5 * 16777215.0).clamp(0.0, 16777215.0),
                q: 1.0 / w,
                r: v.r as f32,
                g: v.g as f32,
                b: v.b as f32,
                s: v.s as f32,
                t: v.t as f32,
            };
        }
        // Face determination (screen-space signed area; GL-style CCW = front).
        let mut area: i64 = 0;
        for i in 0..n {
            let a = &sv[i];
            let b = &sv[(i + 1) % n];
            area += a.x as i64 * b.y as i64 - b.x as i64 * a.y as i64;
        }
        let front = area < 0;
        if (front && attr & (1 << 7) == 0) || (!front && attr & (1 << 6) == 0) {
            self.geo.drops[4] += 1;
            return;
        }
        let alpha = (attr >> 16) & 31;
        // Alpha textures (A3I5, A5I3) make a polygon translucent whatever its own alpha, except in decal mode,
        // which keeps the polygon alpha.
        let alpha_texture = matches!((self.teximg >> 26) & 7, 1 | 6) && (attr >> 4) & 1 == 0;
        let ymin = sv[..n].iter().map(|v| v.y).min().unwrap();
        let ymax = sv[..n].iter().map(|v| v.y).max().unwrap();
        let first = self.geo.verts.len() as u32;
        self.geo.verts.extend_from_slice(&sv[..n]);
        self.geo.polys.push(Poly {
            first,
            n: n as u8,
            attr,
            tex: self.teximg,
            pltt: self.pltt,
            ymin,
            ymax,
            trans: (1..=30).contains(&alpha) || (alpha == 31 && alpha_texture),
        });
    }

    /// Execute a command whose parameters are in `self.params`. Returns cycles.
    pub(super) fn exec(&mut self, cmd: u8) -> i64 {
        let p = self.params;
        match cmd {
            0x10 => self.mode = (p[0] & 3) as u8,
            0x11 => self.push_mtx(),
            0x12 => self.pop_mtx(((p[0] << 26) as i32) >> 26),
            0x13 => {
                let n = (p[0] & 31) as usize;
                if self.mode >= 1 && self.mode <= 2 {
                    if n >= 31 {
                        self.mtx_err = true;
                    } else {
                        self.stack_pos[n] = self.pos;
                        self.stack_vec[n] = self.vecm;
                    }
                }
            }
            0x14 => {
                let n = (p[0] & 31) as usize;
                if self.mode >= 1 && self.mode <= 2 {
                    if n >= 31 {
                        self.mtx_err = true;
                    } else {
                        self.pos = self.stack_pos[n];
                        self.vecm = self.stack_vec[n];
                        self.clip_dirty = true;
                    }
                }
            }
            0x15 => self.mtx_apply(true, |_| IDENT),
            0x16 => {
                let m = load_4x4(&p);
                self.mtx_apply(true, |_| m)
            }
            0x17 => {
                let m = load_4x3(&p);
                self.mtx_apply(true, |_| m)
            }
            0x18 => {
                let m = load_4x4(&p);
                self.mtx_apply(true, |c| mat_mul(c, &m))
            }
            0x19 => {
                let m = load_4x3(&p);
                self.mtx_apply(true, |c| mat_mul(c, &m))
            }
            0x1A => {
                let m = load_3x3(&p);
                self.mtx_apply(true, |c| mat_mul(c, &m))
            }
            0x1B => {
                let mut m = IDENT;
                m[0] = p[0] as i32;
                m[5] = p[1] as i32;
                m[10] = p[2] as i32;
                self.mtx_apply(false, |c| mat_mul(c, &m))
            }
            0x1C => {
                let mut m = IDENT;
                m[12] = p[0] as i32;
                m[13] = p[1] as i32;
                m[14] = p[2] as i32;
                self.mtx_apply(true, |c| mat_mul(c, &m))
            }
            0x20 => self.color = rgb5(p[0]),
            0x21 => {
                self.exec_normal(p[0]);
                return 9 + 2 * (self.pend_attr & 15).count_ones() as i64;
            }
            0x22 => {
                self.tex_s = p[0] as i16 as i32;
                self.tex_t = (p[0] >> 16) as i16 as i32;
            }
            0x23 => {
                self.vx = p[0] as i16 as i32;
                self.vy = (p[0] >> 16) as i16 as i32;
                self.vz = p[1] as i16 as i32;
                self.vertex();
            }
            0x24 => {
                self.vx = sext10(p[0]) << 6;
                self.vy = sext10(p[0] >> 10) << 6;
                self.vz = sext10(p[0] >> 20) << 6;
                self.vertex();
            }
            0x25 => {
                self.vx = p[0] as i16 as i32;
                self.vy = (p[0] >> 16) as i16 as i32;
                self.vertex();
            }
            0x26 => {
                self.vx = p[0] as i16 as i32;
                self.vz = (p[0] >> 16) as i16 as i32;
                self.vertex();
            }
            0x27 => {
                self.vy = p[0] as i16 as i32;
                self.vz = (p[0] >> 16) as i16 as i32;
                self.vertex();
            }
            0x28 => {
                self.vx = self.vx.wrapping_add(sext10(p[0]));
                self.vy = self.vy.wrapping_add(sext10(p[0] >> 10));
                self.vz = self.vz.wrapping_add(sext10(p[0] >> 20));
                self.vertex();
            }
            0x29 => self.pend_attr = p[0],
            0x2A => self.teximg = p[0],
            0x2B => self.pltt = p[0] & 0x1FFF,
            0x30 => {
                self.diffuse = rgb5(p[0]);
                self.ambient = rgb5(p[0] >> 16);
                if p[0] & 0x8000 != 0 {
                    self.color = self.diffuse;
                }
            }
            0x31 => {
                self.spec = rgb5(p[0]);
                self.shin_en = p[0] & 0x8000 != 0;
                self.emis = rgb5(p[0] >> 16);
            }
            0x32 => self.exec_light_vector(p[0]),
            0x33 => self.light_col[(p[0] >> 30) as usize] = rgb5(p[0]),
            0x34 => {
                for i in 0..32 {
                    for j in 0..4 {
                        self.shin[i * 4 + j] = (p[i] >> (8 * j)) as u8;
                    }
                }
            }
            0x40 => {
                self.cur_attr = self.pend_attr;
                self.ptype = (p[0] & 3) as u8;
                self.vcount = 0;
                self.begun = true;
            }
            0x41 => self.begun = false,
            0x50 => {
                self.swap_wait = true;
                self.swap_param = p[0];
                self.geo.manual_sort = p[0] & 1 != 0;
                self.geo.w_buffer = p[0] & 2 != 0;
            }
            0x60 => {
                self.vp = [
                    p[0] & 0xFF,
                    (p[0] >> 8) & 0xFF,
                    (p[0] >> 16) & 0xFF,
                    (p[0] >> 24) & 0xFF,
                ];
            }
            0x70 => self.box_test(&p),
            0x71 => {
                let clip = self.clipmtx();
                self.pos_result = mat_vec(
                    &clip,
                    [
                        p[0] as i16 as i32,
                        (p[0] >> 16) as i16 as i32,
                        p[1] as i16 as i32,
                        0x1000,
                    ],
                );
            }
            0x72 => {
                let n = [
                    (sext10(p[0]) << 3) as i64,
                    (sext10(p[0] >> 10) << 3) as i64,
                    (sext10(p[0] >> 20) << 3) as i64,
                ];
                let m = &self.vecm;
                let f = |a: usize| -> i16 {
                    ((n[0] * m[a] as i64 + n[1] * m[a + 4] as i64 + n[2] * m[a + 8] as i64) >> 12)
                        as i16
                };
                self.vec_result = [f(0), f(1), f(2)];
            }
            _ => {}
        }
        cmd_cycles(cmd)
    }

    fn box_test(&mut self, p: &[u32; 32]) {
        let clip = self.clipmtx();
        let x = p[0] as i16 as i32;
        let y = (p[0] >> 16) as i16 as i32;
        let z = p[1] as i16 as i32;
        let w = (p[1] >> 16) as i16 as i32;
        let h = p[2] as i16 as i32;
        let d = (p[2] >> 16) as i16 as i32;
        let mut c = [Vtx::default(); 8];
        for i in 0..8 {
            let cx = x + if i & 1 != 0 { w } else { 0 };
            let cy = y + if i & 2 != 0 { h } else { 0 };
            let cz = z + if i & 4 != 0 { d } else { 0 };
            c[i].p = mat_vec(&clip, [cx, cy, cz, 0x1000]);
        }
        const FACES: [[usize; 4]; 6] = [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ];
        let mut vis = false;
        for f in FACES.iter() {
            let q = [c[f[0]], c[f[1]], c[f[2]], c[f[3]]];
            if !needs_clip(&q) || !clip_polygon(&q).is_empty() {
                vis = true;
                break;
            }
        }
        self.box_result = vis;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mul_identity_and_translate() {
        let mut t = IDENT;
        t[12] = 0x2000;
        t[13] = -0x1000;
        let r = mat_mul(&IDENT, &t);
        assert_eq!(r, t);
        let v = mat_vec(&t, [0x1000, 0x1000, 0, 0x1000]);
        assert_eq!(v, [0x3000, 0, 0, 0x1000]);
    }

    #[test]
    fn mul_fixed_point_rounding() {
        // 1.5 * 1.5 = 2.25 in 20.12
        let mut a = IDENT;
        a[0] = 0x1800;
        let r = mat_mul(&a, &a);
        assert_eq!(r[0], 0x2400);
        // negative values shift arithmetically (floor)
        let mut b = IDENT;
        b[0] = -1;
        let mut c = IDENT;
        c[0] = 1;
        assert_eq!(mat_mul(&b, &c)[0], -1);
    }

    #[test]
    fn clip_near_plane() {
        let mk = |x: i32, y: i32, z: i32, w: i32| Vtx {
            p: [x, y, z, w],
            ..Default::default()
        };
        // triangle with one vertex behind the near plane (z < -w)
        let tri = [
            mk(0, 0, 0, 0x1000),
            mk(0x800, 0, 0, 0x1000),
            mk(0, 0x800, -0x3000, 0x1000),
        ];
        assert!(needs_clip(&tri));
        let out = clip_polygon(&tri);
        assert_eq!(out.len(), 4);
        for v in &out {
            assert!(v.p[2] + v.p[3] >= -1, "z within near plane: {:?}", v.p);
        }
        // fully outside -> empty
        let off = [
            mk(0x5000, 0, 0, 0x1000),
            mk(0x6000, 0, 0, 0x1000),
            mk(0x5000, 0x800, 0, 0x1000),
        ];
        assert!(clip_polygon(&off).is_empty());
        // fully inside -> no clip
        let inside = [
            mk(0, 0, 0, 0x1000),
            mk(0x800, 0, 0, 0x1000),
            mk(0, 0x800, 0, 0x1000),
        ];
        assert!(!needs_clip(&inside));
    }
}
