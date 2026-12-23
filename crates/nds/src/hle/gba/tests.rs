//! GBA BIOS HLE tests on a sparse fake memory (the real map is far larger than a flat buffer).
use super::*;
use crate::iface::CpuId;
use std::collections::HashMap;

#[derive(Default)]
struct Fake {
    mem: HashMap<u32, u8>,
    cycles: u64,
    w8: u32,
    w16: u32,
}

impl Fake {
    fn b(&self, a: u32) -> u8 {
        *self.mem.get(&a).unwrap_or(&0)
    }
    fn put(&mut self, a: u32, bytes: &[u8]) {
        for (i, v) in bytes.iter().enumerate() {
            self.mem.insert(a + i as u32, *v);
        }
    }
    fn get(&self, a: u32, n: u32) -> Vec<u8> {
        (0..n).map(|i| self.b(a + i)).collect()
    }
}

impl Mem for Fake {
    fn read8(&mut self, _: CpuId, a: u32) -> u8 {
        self.b(a)
    }
    fn read16(&mut self, _: CpuId, a: u32) -> u16 {
        u16::from_le_bytes([self.b(a), self.b(a + 1)])
    }
    fn read32(&mut self, _: CpuId, a: u32) -> u32 {
        u32::from_le_bytes([self.b(a), self.b(a + 1), self.b(a + 2), self.b(a + 3)])
    }
    fn write8(&mut self, _: CpuId, a: u32, v: u8) {
        self.w8 += 1;
        self.mem.insert(a, v);
    }
    fn write16(&mut self, _: CpuId, a: u32, v: u16) {
        self.w16 += 1;
        self.put(a, &v.to_le_bytes());
    }
    fn write32(&mut self, _: CpuId, a: u32, v: u32) {
        self.put(a, &v.to_le_bytes());
    }
    fn cost(&self, _: CpuId, _: u32, _: bool) -> u32 {
        0
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    fn set_itcm(&mut self, _: bool, _: u32) {}
    fn set_dtcm(&mut self, _: bool, _: u32, _: u32) {}
}

fn setup() -> (Cpu, Fake) {
    (Cpu::new_gba(), Fake::default())
}

const SRC: u32 = 0x0200_2000;
const DST: u32 = 0x0200_4000;

#[test]
fn div_and_divarm_edge_cases() {
    let (mut c, mut f) = setup();
    c.r[0] = (-7i32) as u32;
    c.r[1] = 2;
    assert!(c.swi(&mut f, 6));
    assert_eq!((c.r[0] as i32, c.r[1] as i32, c.r[3]), (-3, -1, 3));
    // DivArm takes the denominator in r0
    c.r[0] = 2;
    c.r[1] = (-7i32) as u32;
    c.swi(&mut f, 7);
    assert_eq!((c.r[0] as i32, c.r[1] as i32, c.r[3]), (-3, -1, 3));
    c.r[0] = 5;
    c.r[1] = 0;
    c.swi(&mut f, 6);
    assert_eq!((c.r[0], c.r[1], c.r[3]), (1, 5, 1));
    c.r[0] = (-5i32) as u32;
    c.r[1] = 0;
    c.swi(&mut f, 6);
    assert_eq!((c.r[0], c.r[1] as i32, c.r[3]), (u32::MAX, -5, 1));
    c.r[0] = 0x8000_0000;
    c.r[1] = u32::MAX;
    c.swi(&mut f, 6);
    assert_eq!((c.r[0], c.r[1], c.r[3]), (0x8000_0000, 0, 0x8000_0000));
}

#[test]
fn sqrt_and_checksum() {
    let (mut c, mut f) = setup();
    c.r[0] = 0xFFFF_FFFF;
    c.swi(&mut f, 8);
    assert_eq!(c.r[0], 65535);
    c.r[0] = 99;
    c.swi(&mut f, 8);
    assert_eq!(c.r[0], 9);
    c.swi(&mut f, 0x0D);
    assert_eq!(c.r[0], 0xBAAE_187F);
}

#[test]
fn sine_table_quadrants() {
    assert_eq!(bios_sin(0), 0);
    assert_eq!(bios_sin(64), 0x4000);
    assert_eq!(bios_sin(128), 0);
    assert_eq!(bios_sin(192), -0x4000);
    assert_eq!(bios_sin(32), 11585);
    assert_eq!(sin_cos(0x4000), (0x4000, 0));
    assert_eq!(sin_cos(0x8000), (0, -0x4000));
}

#[test]
fn arctan_values() {
    let (mut c, mut f) = setup();
    c.r[0] = 0;
    c.swi(&mut f, 9);
    assert_eq!(c.r[0], 0);
    c.r[0] = 0x4000; // tan = 1 -> 45 degrees = 0x2000
    c.swi(&mut f, 9);
    assert!((c.r[0] as i32 - 0x2000).abs() <= 8, "{:x}", c.r[0]);
    // ArcTan2(x, y): axes exact, diagonals approximate
    for (x, y, want) in [
        (5i32, 0i32, 0u32),
        (-5, 0, 0x8000),
        (0, 5, 0x4000),
        (0, -5, 0xC000),
    ] {
        c.r[0] = x as u32;
        c.r[1] = y as u32;
        c.swi(&mut f, 0x0A);
        assert_eq!(c.r[0], want, "x={x} y={y}");
    }
    for (x, y, want) in [
        (0x100i32, 0x100i32, 0x2000i32),
        (-0x100, 0x100, 0x6000),
        (-0x100, -0x100, 0xA000),
        (0x100, -0x100, 0xE000),
    ] {
        c.r[0] = x as u32;
        c.r[1] = y as u32;
        c.swi(&mut f, 0x0A);
        assert!(
            (c.r[0] as i32 - want).abs() <= 8,
            "x={x} y={y}: {:x}",
            c.r[0]
        );
    }
}

#[test]
fn cpuset_copy_and_fill() {
    let (mut c, mut f) = setup();
    f.put(SRC, &[1, 2, 3, 4, 5, 6, 7, 8]);
    c.r = [
        SRC,
        DST,
        2 | (1 << 26),
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    c.swi(&mut f, 0x0B);
    assert_eq!(f.get(DST, 9), [1, 2, 3, 4, 5, 6, 7, 8, 0]);
    // 16-bit fill from the first halfword
    c.r[0] = SRC;
    c.r[1] = DST + 0x100;
    c.r[2] = 3 | (1 << 24);
    c.swi(&mut f, 0x0B);
    assert_eq!(f.get(DST + 0x100, 7), [1, 2, 1, 2, 1, 2, 0]);
}

#[test]
fn cpufastset_rounds_up_to_eight_words() {
    let (mut c, mut f) = setup();
    f.put(SRC, &0xA5A5_0001u32.to_le_bytes());
    c.r[0] = SRC;
    c.r[1] = DST;
    c.r[2] = 1 | (1 << 24);
    c.swi(&mut f, 0x0C);
    assert_eq!(f.read32(CpuId::Arm7, DST + 28), 0xA5A5_0001);
    assert_eq!(f.read32(CpuId::Arm7, DST + 32), 0);
    for i in 0..8u32 {
        f.put(SRC + i * 4, &(i + 1).to_le_bytes());
    }
    c.r[0] = SRC;
    c.r[1] = DST + 0x100;
    c.r[2] = 9; // copy, rounds to 16 words
    c.swi(&mut f, 0x0C);
    assert_eq!(f.read32(CpuId::Arm7, DST + 0x100 + 28), 8);
    assert_eq!(f.read32(CpuId::Arm7, DST + 0x100 + 15 * 4), 0);
}

fn lz_stream() -> Vec<u8> {
    // "abcabcabc": three literals, then a length-6 copy at displacement 3.
    vec![0x10, 9, 0, 0, 0x10, b'a', b'b', b'c', 0x30, 0x02]
}

#[test]
fn lz77_wram_bytes_and_vram_halfwords() {
    let (mut c, mut f) = setup();
    f.put(SRC, &lz_stream());
    c.r[0] = SRC;
    c.r[1] = DST;
    c.swi(&mut f, 0x11);
    assert_eq!(f.get(DST, 10), *b"abcabcabc\0");
    assert_eq!((f.w8, f.w16), (9, 0));
    let (mut c, mut f) = setup();
    f.put(SRC, &lz_stream());
    c.r[0] = SRC;
    c.r[1] = 0x0600_0000;
    c.swi(&mut f, 0x12);
    assert_eq!(f.get(0x0600_0000, 10), *b"abcabcabc\0");
    assert_eq!(f.w8, 0);
    assert_eq!(f.w16, 5);
}

#[test]
fn rle_wram_and_vram() {
    let (mut c, mut f) = setup();
    f.put(SRC, &[0x30, 7, 0, 0, 0x02, 1, 2, 3, 0x81, 9]);
    c.r[0] = SRC;
    c.r[1] = DST;
    c.swi(&mut f, 0x14);
    assert_eq!(f.get(DST, 8), [1, 2, 3, 9, 9, 9, 9, 0]);
    assert_eq!(f.w16, 0);
    c.r[0] = SRC;
    c.r[1] = 0x0600_0000;
    c.swi(&mut f, 0x15);
    assert_eq!(f.get(0x0600_0000, 8), [1, 2, 3, 9, 9, 9, 9, 0]);
    assert_eq!(f.w16, 4);
}

#[test]
fn huffman_8bit() {
    let (mut c, mut f) = setup();
    // header: 8-bit data, 4 bytes out. tree: root with two data leaves 0x11 (bit 0) / 0x22 (bit 1).
    f.put(SRC, &[0x28, 4, 0, 0, 1, 0xC0, 0x11, 0x22]);
    f.put(SRC + 8, &0x6000_0000u32.to_le_bytes()); // bits 0,1,1,0
    c.r[0] = SRC;
    c.r[1] = DST;
    c.swi(&mut f, 0x13);
    assert_eq!(f.get(DST, 4), [0x11, 0x22, 0x22, 0x11]);
}

#[test]
fn diff_unfilters() {
    let (mut c, mut f) = setup();
    f.put(SRC, &[0x81, 4, 0, 0, 1, 1, 1, 1]);
    c.r[0] = SRC;
    c.r[1] = DST;
    c.swi(&mut f, 0x16);
    assert_eq!(f.get(DST, 5), [1, 2, 3, 4, 0]);
    c.r[0] = SRC;
    c.r[1] = 0x0600_0000;
    let w16 = f.w16;
    c.swi(&mut f, 0x17);
    assert_eq!(f.get(0x0600_0000, 4), [1, 2, 3, 4]);
    assert_eq!(f.w16 - w16, 2);
    // 16-bit: running sum of halfwords
    f.put(SRC, &[0x82, 4, 0, 0, 0xFF, 0x00, 0x02, 0x01]);
    c.r[0] = SRC;
    c.r[1] = DST;
    c.swi(&mut f, 0x18);
    assert_eq!(f.read16(CpuId::Arm7, DST), 0x00FF);
    assert_eq!(f.read16(CpuId::Arm7, DST + 2), 0x0201);
}

#[test]
fn bg_affine_set() {
    let (mut c, mut f) = setup();
    let mut src = Vec::new();
    src.extend(0x1000u32.to_le_bytes()); // ox
    src.extend(0x2000u32.to_le_bytes()); // oy
    src.extend(10i16.to_le_bytes()); // cx
    src.extend(20i16.to_le_bytes()); // cy
    src.extend(0x100i16.to_le_bytes()); // sx
    src.extend(0x100i16.to_le_bytes()); // sy
    src.extend(0u16.to_le_bytes());
    src.extend(0u16.to_le_bytes());
    src.extend(src.clone());
    src[37] = 0x40; // second element: angle 0x4000
    f.put(SRC, &src);
    c.r[0] = SRC;
    c.r[1] = DST;
    c.r[2] = 2;
    c.swi(&mut f, 0x0E);
    let h = |f: &mut Fake, a: u32| f.read16(CpuId::Arm7, a);
    assert_eq!(
        [
            h(&mut f, DST),
            h(&mut f, DST + 2),
            h(&mut f, DST + 4),
            h(&mut f, DST + 6)
        ],
        [0x100, 0, 0, 0x100]
    );
    assert_eq!(f.read32(CpuId::Arm7, DST + 8), 0x600);
    assert_eq!(f.read32(CpuId::Arm7, DST + 12), 0xC00);
    let d = DST + 16;
    assert_eq!(
        [
            h(&mut f, d),
            h(&mut f, d + 2),
            h(&mut f, d + 4),
            h(&mut f, d + 6)
        ],
        [0, 0xFF00, 0x100, 0]
    );
    assert_eq!(f.read32(CpuId::Arm7, d + 8), 0x2400);
    assert_eq!(f.read32(CpuId::Arm7, d + 12), 0x1600);
}

#[test]
fn obj_affine_set_stride() {
    let (mut c, mut f) = setup();
    let mut src = Vec::new();
    src.extend(0x200i16.to_le_bytes()); // sx = 2.0
    src.extend(0x80i16.to_le_bytes()); // sy = 0.5
    src.extend(0x4000u16.to_le_bytes()); // 90 degrees
    src.extend(0u16.to_le_bytes());
    src.extend(0x100i16.to_le_bytes());
    src.extend(0x100i16.to_le_bytes());
    src.extend(0u16.to_le_bytes());
    src.extend(0u16.to_le_bytes());
    f.put(SRC, &src);
    c.r[0] = SRC;
    c.r[1] = DST;
    c.r[2] = 2;
    c.r[3] = 8; // OAM stride
    c.swi(&mut f, 0x0F);
    let h = |f: &mut Fake, a: u32| f.read16(CpuId::Arm7, a);
    // 90 degrees: pa = 0, pb = -sx, pc = sy, pd = 0
    assert_eq!(
        [
            h(&mut f, DST),
            h(&mut f, DST + 8),
            h(&mut f, DST + 16),
            h(&mut f, DST + 24)
        ],
        [0, 0xFE00, 0x80, 0]
    );
    // second element lands after four strides
    assert_eq!(
        [
            h(&mut f, DST + 32),
            h(&mut f, DST + 40),
            h(&mut f, DST + 48),
            h(&mut f, DST + 56)
        ],
        [0x100, 0, 0, 0x100]
    );
}

#[test]
fn halt_and_stop_set_halted() {
    for n in [2, 3] {
        let (mut c, mut f) = setup();
        assert!(c.swi(&mut f, n));
        assert!(c.halted);
    }
}

#[test]
fn intr_wait_blocks_then_completes() {
    let (mut c, mut f) = setup();
    c.r[0] = 1;
    c.r[1] = 1;
    assert!(!c.swi(&mut f, 4));
    assert!(c.halted);
    assert_eq!(f.read32(CpuId::Arm7, 0x0400_0208), 1);
    c.halted = false;
    f.write32(CpuId::Arm7, 0x0380_FFF8, 0x5);
    assert!(c.swi(&mut f, 4));
    assert_eq!(f.read32(CpuId::Arm7, 0x0380_FFF8), 0x4);
}

#[test]
fn vblank_intr_wait_waits_for_bit0_only() {
    let (mut c, mut f) = setup();
    assert!(!c.swi(&mut f, 5));
    c.halted = false;
    f.write32(CpuId::Arm7, 0x0380_FFF8, 0x2);
    assert!(!c.swi(&mut f, 5));
    c.halted = false;
    f.write32(CpuId::Arm7, 0x0380_FFF8, 0x3);
    assert!(c.swi(&mut f, 5));
    assert_eq!(f.read32(CpuId::Arm7, 0x0380_FFF8), 0x2);
}

#[test]
fn soft_reset_picks_entry_from_flag_byte() {
    for (flag, entry) in [(0u8, 0x0800_0000u32), (1, 0x0200_0000)] {
        let (mut c, mut f) = setup();
        f.put(0x0300_7FFA, &[flag]);
        f.put(0x0300_7E00, &[0xAA]);
        c.r[5] = 77;
        c.swi(&mut f, 0);
        assert_eq!(c.pc(), entry);
        assert_eq!(c.r[13], 0x0300_7F00);
        assert_eq!(c.r[5], 0);
        assert_eq!(c.cpsr & 0x1F, 0x1F);
        assert!(!c.is_thumb());
        assert_eq!(f.b(0x0300_7E00), 0);
        assert_eq!(f.b(0x0300_7FFA), 0);
        c.set_mode(0x13);
        assert_eq!(c.r[13], 0x0300_7FE0);
        c.set_mode(0x12);
        assert_eq!(c.r[13], 0x0300_7FA0);
    }
}

#[test]
fn ram_reset_flags() {
    let (mut c, mut f) = setup();
    f.put(0x0500_0000, &[1, 2, 3, 4]);
    f.put(0x0600_0004, &[9]);
    f.put(0x0200_0010, &[7]);
    f.put(0x0300_7DFC, &[5]);
    f.put(0x0300_7E00, &[6]);
    f.put(0x0400_0088, &[0x00, 0x03]);
    c.r[0] = 0x04 | 0x08 | 0x02; // palette + VRAM + IWRAM
    c.swi(&mut f, 1);
    assert_eq!(f.get(0x0500_0000, 4), [0; 4]);
    assert_eq!(f.b(0x0600_0004), 0);
    assert_eq!(f.b(0x0300_7DFC), 0);
    assert_eq!(f.b(0x0300_7E00), 6, "top 0x200 bytes of IWRAM survive");
    assert_eq!(f.b(0x0200_0010), 7, "EWRAM not selected");
    assert_eq!(f.read16(CpuId::Arm7, 0x0400_0000), 0x80);
    c.r[0] = 0x01;
    c.swi(&mut f, 1);
    assert_eq!(f.b(0x0200_0010), 0);
}

#[test]
fn sound_bias_sets_level() {
    let (mut c, mut f) = setup();
    f.write16(CpuId::Arm7, 0x0400_0088, 0xC200);
    c.r[0] = 0;
    c.swi(&mut f, 0x19);
    assert_eq!(f.read16(CpuId::Arm7, 0x0400_0088), 0xC000);
    c.r[0] = 1;
    c.swi(&mut f, 0x19);
    assert_eq!(f.read16(CpuId::Arm7, 0x0400_0088), 0xC200);
}
