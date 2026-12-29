use super::*;

struct Mem {
    vram: Vec<u8>,
    pal: Vec<u8>,
    oam: Vec<u8>,
}

impl Mem {
    fn new() -> Self {
        let mut m = Mem {
            vram: vec![0; 0x18000],
            pal: vec![0; 0x400],
            oam: vec![0; 0x400],
        };
        for i in 0..128 {
            m.oam[i * 8 + 1] = 0x02; // attr0 bit 9: disabled
        }
        m
    }
    fn pal(&mut self, i: usize, c: u16) {
        self.pal[i * 2] = c as u8;
        self.pal[i * 2 + 1] = (c >> 8) as u8;
    }
    fn v16(&mut self, a: usize, v: u16) {
        self.vram[a] = v as u8;
        self.vram[a + 1] = (v >> 8) as u8;
    }
    fn oam_set(&mut self, n: usize, a0: u16, a1: u16, a2: u16) {
        for (k, v) in [a0, a1, a2].iter().enumerate() {
            self.oam[n * 8 + k * 2] = *v as u8;
            self.oam[n * 8 + k * 2 + 1] = (*v >> 8) as u8;
        }
    }
    fn oam_param(&mut self, g: usize, p: [i16; 4]) {
        for (k, v) in p.iter().enumerate() {
            let a = g * 32 + 6 + k * 8;
            self.oam[a] = *v as u8;
            self.oam[a + 1] = (*v >> 8) as u8;
        }
    }
    /// 4bpp tile filled with a solid index.
    fn tile4(&mut self, base: usize, tile: usize, idx: u8) {
        for i in 0..32 {
            self.vram[base + tile * 32 + i] = idx | (idx << 4);
        }
    }
}

fn line(p: &mut Ppu, m: &Mem, y: usize) -> Vec<u32> {
    p.render_line(y, &m.vram, &m.pal, &m.oam);
    p.frame[y * W..(y + 1) * W].to_vec()
}

const RED: u16 = 0x001F;
const GREEN: u16 = 0x03E0;
const BLUE: u16 = 0x7C00;

fn rgb(c: u16) -> u32 {
    expand(c)
}

#[test]
fn expansion_and_forced_blank() {
    assert_eq!(expand(0x7FFF), 0xFFFFFF);
    assert_eq!(expand(0x0001), 0x080000);
    let mut p = Ppu::new();
    p.write_reg(0, 0x80);
    let m = Mem::new();
    assert!(line(&mut p, &m, 0).iter().all(|&c| c == 0xFFFFFF));
}

#[test]
fn text_bg_flips_scroll_wrap_and_backdrop() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.pal(1, RED);
    m.pal(2, GREEN);
    // tile 1: row 0 = idx1 on left pixel, idx2 on right pixel (low nibble = left)
    m.vram[0x4000 + 32] = 0x21; // px0 = 1, px1 = 2
                                // map at block 0: entry (0,0) = tile 1; entry (1,0) = tile 1 hflip
    m.v16(0, 1);
    m.v16(2, 1 | 0x400);
    // entry (0,1) = tile 1 vflip, row 7 of that tile when y=8..: tile row 7 -> vflipped row 0
    m.v16(64, 1 | 0x800);
    let mut p = Ppu::new();
    p.write_reg(0, 0x0100); // mode 0, BG0
    p.write_reg(0x08, 1 << 2); // charbase 1 (0x4000), screenbase 0
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(RED));
    assert_eq!(l[1], rgb(GREEN));
    assert_eq!(l[2], rgb(BLUE)); // transparent -> backdrop
                                 // vflip: line 15 is row 7 -> source row 0
    let l15 = line(&mut p, &m, 15);
    assert_eq!(l15[0], rgb(RED));
    assert_eq!(l15[1], rgb(GREEN));
    // scroll by 1 pixel horizontally: px0 shows tile px1
    p.write_reg(0x10, 1);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(GREEN));
    // wrap: hofs = 255 -> x=0 shows map column 31 (empty), x=1 shows column 0 px0
    p.write_reg(0x10, 255);
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(BLUE));
    assert_eq!(l[1], rgb(RED));
}

#[test]
fn text_bg_512_wide_uses_second_screen_block() {
    let mut m = Mem::new();
    m.pal(1, RED);
    m.pal(0, BLUE);
    m.tile4(0x4000, 1, 1);
    m.v16(0x800 + 2 * 0, 1); // block 1, entry (0,0): map x 256..263
    let mut p = Ppu::new();
    p.write_reg(0, 0x0100);
    p.write_reg(0x08, (1 << 2) | (0x4000));
    p.write_reg(0x10, 256);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(RED));
    p.write_reg(0x10, 0);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(BLUE));
}

#[test]
fn bpp8_and_palette_banks() {
    let mut m = Mem::new();
    m.pal(0x21, GREEN); // 8bpp index 0x21
    m.pal(16 * 3 + 5, RED); // 4bpp bank 3 idx 5
    for i in 0..64 {
        m.vram[0x4000 + 2 * 64 + i] = 0x21; // tile 2 8bpp
    }
    m.tile4(0x8000, 3, 5);
    m.v16(0, 2);
    m.v16(2, 3 | (3 << 12));
    let mut p = Ppu::new();
    p.write_reg(0, 0x0100);
    p.write_reg(0x08, 1 << 2 | 0x80);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(GREEN));
    // 4bpp: charbase 2 (0x8000); map entry (0,0)=tile 2 is empty, (1,0) = tile 3 bank 3
    p.write_reg(0x08, 2 << 2);
    let l = line(&mut p, &m, 0);
    assert_eq!(l[8], rgb(RED));
}

#[test]
fn bg_priority_and_tiebreak() {
    let mut m = Mem::new();
    m.pal(1, RED);
    m.pal(2, GREEN);
    m.tile4(0x4000, 1, 1);
    m.tile4(0x4000, 2, 2);
    m.v16(0, 1); // block 0 -> BG0 or BG1 using screenbase 0
    m.v16(0x800, 2); // block 1
    let mut p = Ppu::new();
    p.write_reg(0, 0x0300); // BG0 + BG1
    p.write_reg(0x08, 1 << 2); // BG0: pri 0, block 0
    p.write_reg(0x0A, 1 << 2 | 1 << 8); // BG1: pri 0, block 1
    assert_eq!(line(&mut p, &m, 0)[0], rgb(RED)); // tie: lower index first
    p.write_reg(0x0A, 1 << 2 | 1 << 8); // same
    p.write_reg(0x08, 1 << 2 | 2); // BG0 pri 2
    assert_eq!(line(&mut p, &m, 0)[0], rgb(GREEN)); // BG1 pri 0 wins
}

#[test]
fn affine_bg_identity_wrap_and_rotation() {
    let mut m = Mem::new();
    m.pal(1, RED);
    m.pal(2, GREEN);
    m.pal(0, BLUE);
    // 128x128 map (16x16 tiles) at block 1 (0x800). tile 1 = idx 1 solid, tile 2 = idx 2 solid.
    for i in 0..64 {
        m.vram[0x4000 + 64 + i] = 1;
        m.vram[0x4000 + 128 + i] = 2;
    }
    m.vram[0x800] = 1; // (0,0)
    m.vram[0x800 + 1] = 2; // (1,0)
    m.vram[0x800 + 16] = 2; // (0,1)
    let mut p = Ppu::new();
    p.write_reg(0, 0x0401 | 0x0 | 0x2); // mode 2? use mode 1 below
    p.write_reg(0, 0x0401); // mode 1, BG2
    p.write_reg(0x0C, 1 << 2 | 1 << 8); // charbase 1, screen block 1, size 128, no wrap
    p.write_reg(0x20, 0x100); // PA = 1.0
    p.write_reg(0x26, 0x100); // PD = 1.0
    p.start_frame();
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(RED));
    assert_eq!(l[7], rgb(RED));
    assert_eq!(l[8], rgb(GREEN));
    assert_eq!(l[128], rgb(BLUE)); // beyond, no wrap
                                   // line 8 -> map row 1 (reference advanced by PD each line)
    for y in 0..8 {
        line(&mut p, &m, y);
    }
    // second pass wasn't restarted: ry advanced 9 lines total; restart frame for clarity
    p.start_frame();
    for y in 0..8 {
        line(&mut p, &m, y);
    }
    assert_eq!(line(&mut p, &m, 8)[0], rgb(GREEN));
    // wrap enabled: x=128 repeats map x=0
    p.write_reg(0x0C, 1 << 2 | 1 << 8 | 0x2000);
    p.start_frame();
    assert_eq!(line(&mut p, &m, 0)[128], rgb(RED));
    assert_eq!(line(&mut p, &m, 0)[136], rgb(GREEN));
    // rotation by 90 degrees: PA=0, PC=1.0 (y' = x), PB=-1.0.. use x' = -y? choose PA=0,PB=0x100?
    // texel(x,y_line): X = pa*x + pb*line, Y = pc*x + pd*line. pa=0,pc=1,pb=1,pd=0 => transpose.
    p.write_reg(0x20, 0);
    p.write_reg(0x22, 0x100);
    p.write_reg(0x24, 0x100);
    p.write_reg(0x26, 0);
    p.write_reg(0x0C, 1 << 2 | 1 << 8);
    p.start_frame();
    // screen (x=0,line 0) -> tex (0,0) red; screen (x=8, line 0) -> tex (0,8) = map (0,1) = green
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(RED));
    assert_eq!(l[8], rgb(GREEN));
    // screen (x=0, line 8) -> tex (8,0) = map (1,0) = green
    for y in 1..8 {
        line(&mut p, &m, y);
    }
    assert_eq!(line(&mut p, &m, 8)[0], rgb(GREEN));
}

#[test]
fn affine_reference_point_write_reloads() {
    let mut p = Ppu::new();
    p.write_reg(0x28, 0x0100);
    p.write_reg(0x2A, 0x0000);
    assert_eq!(p.rx[0], 0x100);
    p.write_reg(0x2A, 0x0800); // bit 27 set -> negative
    assert_eq!(p.bgx[0], sext28(0x0800_0100));
    assert!(p.bgx[0] < 0);
}

#[test]
fn bitmap_modes() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.v16(0, RED); // mode 3 pixel (0,0)
    m.v16(240 * 2, GREEN); // (0,1)
    let mut p = Ppu::new();
    p.write_reg(0, 0x0403);
    p.write_reg(0x20, 0x100);
    p.write_reg(0x26, 0x100);
    p.start_frame();
    assert_eq!(line(&mut p, &m, 0)[0], rgb(RED));
    assert_eq!(line(&mut p, &m, 1)[0], rgb(GREEN));
    // mode 4, frame select
    m.pal(7, GREEN);
    m.pal(9, RED);
    m.vram[0] = 7;
    m.vram[0xA000] = 9;
    p.write_reg(0, 0x0404);
    p.start_frame();
    assert_eq!(line(&mut p, &m, 0)[0], rgb(GREEN));
    p.write_reg(0, 0x0414);
    p.start_frame();
    assert_eq!(line(&mut p, &m, 0)[0], rgb(RED));
    // mode 5: 160x128, frame 1 base 0xA000; outside shows backdrop
    m.v16(0xA000, GREEN);
    m.v16(0xA000 + 159 * 2, RED);
    p.write_reg(0, 0x0415);
    p.start_frame();
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(GREEN));
    assert_eq!(l[159], rgb(RED));
    assert_eq!(l[160], rgb(BLUE));
    p.start_frame();
    for y in 0..128 {
        line(&mut p, &m, y);
    }
    assert_eq!(line(&mut p, &m, 128)[0], rgb(BLUE));
}

#[test]
fn sprite_2d_vs_1d_mapping() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.pal(0x100 + 1, RED);
    m.pal(0x100 + 2, GREEN);
    // 16x16 sprite at tile 0. Its 4 tiles differ per mapping.
    // 1D: tiles 0,1 (top), 2,3 (bottom). 2D: tiles 0,1, 32,33.
    m.tile4(0x10000, 0, 1);
    m.tile4(0x10000, 1, 1);
    m.tile4(0x10000, 2, 2); // 1D bottom-left
    m.tile4(0x10000, 3, 2);
    m.tile4(0x10000, 32, 1); // 2D bottom-left is red
    m.tile4(0x10000, 33, 1);
    m.oam_set(0, 0x0000, 0x4000, 0);
    let mut p = Ppu::new();
    p.write_reg(0, 0x1040); // OBJ on, 1D
    assert_eq!(line(&mut p, &m, 0)[0], rgb(RED));
    assert_eq!(line(&mut p, &m, 8)[0], rgb(GREEN));
    p.write_reg(0, 0x1000); // 2D
    assert_eq!(line(&mut p, &m, 8)[0], rgb(RED));
    assert_eq!(line(&mut p, &m, 8)[16], rgb(BLUE));
}

#[test]
fn sprite_flip_8bpp_and_priority() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.pal(0x100 + 0x31, GREEN);
    m.pal(0x100 + 1, RED);
    // 8bpp 8x8 sprite, tile 0 (occupies units 0,1): left px idx 0x31, others 0
    m.vram[0x10000] = 0x31;
    m.oam_set(0, 0x2000 | 10, 20, 0); // y=10, x=20, 8bpp
    let mut p = Ppu::new();
    p.write_reg(0, 0x1040);
    assert_eq!(line(&mut p, &m, 10)[20], rgb(GREEN));
    assert_eq!(line(&mut p, &m, 10)[21], rgb(BLUE));
    // hflip
    m.oam_set(0, 0x2000 | 10, 20 | 0x1000, 0);
    assert_eq!(line(&mut p, &m, 10)[27], rgb(GREEN));
    assert_eq!(line(&mut p, &m, 10)[20], rgb(BLUE));
    // sprite vs BG at equal priority: sprite wins; BG priority 0 vs sprite 1: BG wins
    m.tile4(0x4000, 1, 1);
    m.v16(0, 1);
    m.pal(1, RED);
    m.oam_set(0, 0x2000, 0x1000, 0); // at (0,0), hflip -> opaque at x=7
    p.write_reg(0, 0x1140);
    p.write_reg(0x08, 1 << 2);
    assert_eq!(line(&mut p, &m, 0)[7], rgb(GREEN));
    m.oam_set(0, 0x2000, 0x1000, 1 << 10);
    assert_eq!(line(&mut p, &m, 0)[7], rgb(RED));
    // lower OAM index wins at equal priority
    m.oam_set(0, 0x2000, 0x1000, 0);
    m.oam_set(1, 0x0000, 0x0000, 4 | 0x1000);
    m.pal(0x100 + 17, BLUE);
    m.tile4(0x10000, 4, 1);
    assert_eq!(line(&mut p, &m, 0)[7], rgb(GREEN));
}

#[test]
fn sprite_affine_and_double_size() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.pal(0x100 + 1, RED);
    m.tile4(0x10000, 0, 1);
    let mut p = Ppu::new();
    p.write_reg(0, 0x1040);
    // affine 8x8, identity (0x100), not double: covers 8 px
    m.oam_param(0, [0x100, 0, 0, 0x100]);
    m.oam_set(0, 0x0100, 0, 0);
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(RED));
    assert_eq!(l[7], rgb(RED));
    assert_eq!(l[8], rgb(BLUE));
    // double size: bounding box 16x16, sprite centered: x 4..12
    m.oam_set(0, 0x0300, 0, 0);
    let l = line(&mut p, &m, 4);
    assert_eq!(l[3], rgb(BLUE));
    assert_eq!(l[4], rgb(RED));
    assert_eq!(l[11], rgb(RED));
    assert_eq!(l[12], rgb(BLUE));
    assert_eq!(line(&mut p, &m, 3)[8], rgb(BLUE));
    // scale 2x (pa=pd=0x80): 8x8 sprite covers 16 px when double-size
    m.oam_param(0, [0x80, 0, 0, 0x80]);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(RED));
    assert_eq!(line(&mut p, &m, 0)[15], rgb(RED));
}

#[test]
fn sprites_not_drawn_in_bitmap_modes_low_tiles() {
    let mut m = Mem::new();
    m.pal(0x100 + 1, RED);
    m.tile4(0x10000, 0, 1);
    m.tile4(0x10000, 512, 1);
    m.oam_set(0, 0, 0, 0);
    m.oam_set(1, 0, 16, 512);
    let mut p = Ppu::new();
    p.write_reg(0, 0x1403);
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], 0);
    assert_eq!(l[16], rgb(RED));
}

#[test]
fn windows() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.pal(1, RED);
    m.pal(2, GREEN);
    m.tile4(0x4000, 1, 1); // BG0
    m.tile4(0x4000, 2, 2); // BG1 uses block 1
    for i in 0..32 {
        m.v16(i * 2, 1);
        m.v16(0x800 + i * 2, 2);
    }
    let mut p = Ppu::new();
    p.write_reg(0x08, 1 << 2 | 1); // BG0 pri 1
    p.write_reg(0x0A, 1 << 2 | 1 << 8); // BG1 pri 1 behind
                                        // WIN0 x 10..20, y 0..5: show BG1 only inside; outside shows BG0 only.
    p.write_reg(0, 0x0300 | 0x2000);
    p.write_reg(0x40, 10 << 8 | 20);
    p.write_reg(0x44, 0 << 8 | 5);
    p.write_reg(0x48, 0x0002); // win0: BG1
    p.write_reg(0x4A, 0x0001); // outside: BG0
    let l = line(&mut p, &m, 0);
    assert_eq!(l[9], rgb(RED));
    assert_eq!(l[10], rgb(GREEN));
    assert_eq!(l[19], rgb(GREEN));
    assert_eq!(l[20], rgb(RED));
    // below window rows: all outside
    assert_eq!(line(&mut p, &m, 5)[10], rgb(RED));
    // WIN1 is checked after WIN0; win1 covers x 0..10 with nothing enabled -> backdrop
    p.write_reg(0, 0x0300 | 0x2000 | 0x4000);
    p.write_reg(0x42, 0 << 8 | 10);
    p.write_reg(0x46, 0 << 8 | 5);
    p.write_reg(0x48, 0x0002);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(BLUE));
    // OBJ window: sprite sets the window, inside it show BG1
    m.pal(0x100 + 1, 0x7FFF);
    m.tile4(0x10000, 0, 1);
    m.oam_set(0, 0x0800, 100, 0); // mode 2 (obj window) at x=100, y=0
    p.write_reg(0, 0x0300 | 0x8000 | 0x1000);
    p.write_reg(0x4A, 0x0201); // outside BG0; obj window BG1 (bits 8..)
    let l = line(&mut p, &m, 0);
    assert_eq!(l[99], rgb(RED));
    assert_eq!(l[100], rgb(GREEN));
    assert_eq!(l[107], rgb(GREEN));
    assert_eq!(l[108], rgb(RED));
}

#[test]
fn alpha_blend_arithmetic() {
    let mut m = Mem::new();
    m.pal(0, 0x0000);
    m.pal(1, 0x0000 | 20 | (10 << 5) | (30 << 10)); // top (BG0)
    m.pal(2, 8 | (20 << 5) | (4 << 10)); // below (BG1)
    m.tile4(0x4000, 1, 1);
    m.tile4(0x4000, 2, 2);
    m.v16(0, 1);
    m.v16(0x800, 2);
    let mut p = Ppu::new();
    p.write_reg(0, 0x0300);
    p.write_reg(0x08, 1 << 2);
    p.write_reg(0x0A, 1 << 2 | 1 << 8 | 1);
    p.write_reg(0x50, 0x0001 | 0x0040 | 0x0200); // BG0 first, alpha, BG1 second
    p.write_reg(0x52, 10 | 12 << 8);
    let c = line(&mut p, &m, 0)[0];
    let e = |a: u32, b: u32| ((a * 10 + b * 12) >> 4).min(31) as u16;
    let exp = e(20, 8) | e(10, 20) << 5 | e(30, 4) << 10;
    assert_eq!(c, rgb(exp));
}

#[test]
fn brighten_and_darken() {
    let mut m = Mem::new();
    m.pal(0, 0);
    m.pal(1, 10 | (20 << 5) | (0 << 10));
    m.tile4(0x4000, 1, 1);
    m.v16(0, 1);
    let mut p = Ppu::new();
    p.write_reg(0, 0x0100);
    p.write_reg(0x08, 1 << 2);
    p.write_reg(0x54, 8);
    p.write_reg(0x50, 0x0001 | 0x0080); // brighten BG0
    let c = line(&mut p, &m, 0)[0];
    let b = |v: u16| v + (((31 - v) * 8) >> 4);
    assert_eq!(c, rgb(b(10) | b(20) << 5 | b(0) << 10));
    p.write_reg(0x50, 0x0001 | 0x00C0); // darken
    let c = line(&mut p, &m, 0)[0];
    let d = |v: u16| v - ((v * 8) >> 4);
    assert_eq!(c, rgb(d(10) | d(20) << 5 | d(0) << 10));
    // effect not applied to a non-target layer
    p.write_reg(0x50, 0x0002 | 0x0080);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(10 | 20 << 5));
    // evy > 16 clamps to 16 -> white
    p.write_reg(0x54, 31);
    p.write_reg(0x50, 0x0001 | 0x0080);
    assert_eq!(line(&mut p, &m, 0)[0], 0xFFFFFF);
}

#[test]
fn semi_transparent_sprite_forces_alpha() {
    let mut m = Mem::new();
    m.pal(0, 16 << 10 | 16 << 5 | 16); // backdrop (gray 16)
    m.pal(0x100 + 1, 31);
    m.tile4(0x10000, 0, 1);
    m.oam_set(0, 0x0400, 0, 0); // semi-transparent mode
    let mut p = Ppu::new();
    p.write_reg(0, 0x1040);
    p.write_reg(0x50, 0x2000); // backdrop second target; no mode set
    p.write_reg(0x52, 8 | 8 << 8);
    let c = line(&mut p, &m, 0)[0];
    let r = ((31 * 8 + 16 * 8) >> 4) as u16;
    let g = ((0 * 8 + 16 * 8) >> 4) as u16;
    assert_eq!(c, rgb(r | g << 5 | g << 10));
    // second layer not a target: opaque sprite color
    p.write_reg(0x50, 0);
    assert_eq!(line(&mut p, &m, 0)[0], rgb(31));
}

#[test]
fn bg_mosaic() {
    let mut m = Mem::new();
    m.pal(1, RED);
    m.pal(2, GREEN);
    m.pal(0, BLUE);
    // tile 1 row 0: pixels 1,2,1,2,... ; row 1: all 2
    for i in 0..4 {
        m.vram[0x4000 + 32 + i] = 0x21;
        m.vram[0x4000 + 32 + 4 + i] = 0x22;
    }
    m.v16(0, 1);
    let mut p = Ppu::new();
    p.write_reg(0, 0x0100);
    p.write_reg(0x08, 1 << 2 | 0x40);
    p.write_reg(0x4C, 3 | 3 << 4); // BG 4x4
    let l = line(&mut p, &m, 1);
    // line 1 uses source line 0; px 0..3 = px0 (red), 4..7 = px4 (red)
    for x in 0..8 {
        assert_eq!(l[x], rgb(RED), "x={x}");
    }
    p.write_reg(0x4C, 1 | 1 << 4); // 2x2
    let l = line(&mut p, &m, 0);
    assert_eq!(l[0], rgb(RED));
    assert_eq!(l[1], rgb(RED)); // px1 would be green without mosaic
    assert_eq!(l[2], rgb(RED));
}

#[test]
fn sprite_mosaic() {
    let mut m = Mem::new();
    m.pal(0, BLUE);
    m.pal(0x100 + 1, RED);
    m.pal(0x100 + 2, GREEN);
    // 8x8 sprite: row 0 = 1,2,1,2..; row 1 = 2s
    for i in 0..4 {
        m.vram[0x10000 + i] = 0x21;
        m.vram[0x10000 + 4 + i] = 0x22;
    }
    m.oam_set(0, 0x1000, 0, 0);
    let mut p = Ppu::new();
    p.write_reg(0, 0x1040);
    p.write_reg(0x4C, (1 << 8) | (1 << 12)); // OBJ 2x2
    let l = line(&mut p, &m, 1); // vertical group 0..1 -> row 0
    assert_eq!(l[0], rgb(RED));
    assert_eq!(l[1], rgb(RED));
    assert_eq!(l[2], rgb(RED));
    assert_eq!(l[3], rgb(RED));
    // without mosaic flag on the sprite, row 1 is green
    m.oam_set(0, 0, 0, 0);
    assert_eq!(line(&mut p, &m, 1)[0], rgb(GREEN));
}

/// A wrapping 1024x1024 affine plane of a few distinct tiles, turned and zoomed by a matrix; also the text layer BG0 off.
fn affine_scene() -> (Ppu, Mem) {
    let mut m = Mem::new();
    for i in 1..=6usize {
        m.pal(i, (i as u16 * 5) | ((i as u16 * 3) << 5));
        for p in 0..64 {
            m.vram[0x4000 + i * 64 + p] = if (p / 8 + p % 8) % 2 == 0 {
                i as u8
            } else {
                (i % 6 + 1) as u8
            };
        }
    }
    for t in 0..128 * 128 {
        m.vram[0x800 + t] = (t % 6 + 1) as u8;
    }
    let mut p = Ppu::new();
    p.write_reg(0, 0x0401); // mode 1, BG2
    p.write_reg(0x0C, 1 << 2 | 1 << 8 | 0x2000 | 3 << 14); // 1024 x 1024, wrap
    for (reg, v) in [
        (0x20, 0x00E0u16),
        (0x22, 0xFF70),
        (0x24, 0x0090),
        (0x26, 0x00E0),
    ] {
        p.write_reg(reg, v);
    }
    p.start_frame();
    (p, m)
}

fn hq_line(
    p: &mut Ppu,
    m: &Mem,
    y: usize,
    scale: usize,
    wide: bool,
) -> (Vec<u32>, Vec<u32>, usize) {
    p.set_quality(scale, wide);
    let native = line(p, m, y);
    let (px, w, _) = p.hq_frame().unwrap();
    (native, px[y * scale * w..(y * scale + 1) * w].to_vec(), w)
}

#[test]
fn hq_wide_keeps_the_console_columns_in_the_middle_and_adds_the_plane_around_them() {
    let (mut p, m) = affine_scene();
    let (native, hq, w) = hq_line(&mut p, &m, 0, 1, true);
    assert_eq!(w, W + 2 * WIDE_EXTRA);
    assert_eq!(&hq[WIDE_EXTRA..WIDE_EXTRA + W], &native[..]);
    // The wrapping plane goes on past the edges: not the backdrop (black).
    assert!(hq[..WIDE_EXTRA]
        .iter()
        .chain(&hq[WIDE_EXTRA + W..])
        .all(|&c| c != 0));
}

#[test]
fn hq_samples_the_affine_plane_finer_and_repeats_a_tile_scene() {
    let (mut p, m) = affine_scene();
    let (native, hq, _) = hq_line(&mut p, &m, 4, 3, false);
    // Sub-pixel (0, 0) of every screen pixel is the console's own sample.
    for x in 0..W {
        assert_eq!(hq[x * 3], native[x], "x={x}");
    }
    // The tile plane is not drawn again, only repeated: a text background scene is the same pixels three times over.
    let mut m = Mem::new();
    m.pal(1, RED);
    m.tile4(0, 1, 1);
    m.v16(0x800, 1);
    let mut p = Ppu::new();
    p.write_reg(0, 0x0100); // mode 0, BG0
    p.write_reg(8, 1 << 8);
    p.start_frame();
    let (native, hq, w) = hq_line(&mut p, &m, 0, 2, true);
    assert_eq!(w, (W + 2 * WIDE_EXTRA) * 2);
    let margin = WIDE_EXTRA * 2;
    assert!(hq[..margin].iter().all(|&c| c == 0) && hq[w - margin..].iter().all(|&c| c == 0));
    for x in 0..W {
        assert_eq!(
            (hq[margin + 2 * x], hq[margin + 2 * x + 1]),
            (native[x], native[x])
        );
    }
}
