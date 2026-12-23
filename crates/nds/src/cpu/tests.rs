//! Interpreter unit tests against a flat fake memory (no Bus).
use super::*;

struct Fake {
    mem: Vec<u8>,
    cycles: u64,
    itcm: Option<(bool, u32)>,
    dtcm: Option<(bool, u32, u32)>,
}

impl Fake {
    fn new() -> Self {
        Fake {
            mem: vec![0; 0x10_0000],
            cycles: 0,
            itcm: None,
            dtcm: None,
        }
    }
    fn load32(&mut self, addr: u32, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            self.write32(CpuId::Arm9, addr + i as u32 * 4, *w);
        }
    }
    fn load16(&mut self, addr: u32, hw: &[u16]) {
        for (i, w) in hw.iter().enumerate() {
            self.write16(CpuId::Arm9, addr + i as u32 * 2, *w);
        }
    }
    fn bytes(&mut self, addr: u32, b: &[u8]) {
        for (i, v) in b.iter().enumerate() {
            self.write8(CpuId::Arm9, addr + i as u32, *v);
        }
    }
}

impl Mem for Fake {
    fn read8(&mut self, _: CpuId, a: u32) -> u8 {
        self.mem[(a & 0xF_FFFF) as usize]
    }
    fn read16(&mut self, _: CpuId, a: u32) -> u16 {
        let a = (a & 0xF_FFFE) as usize;
        u16::from_le_bytes([self.mem[a], self.mem[a + 1]])
    }
    fn read32(&mut self, _: CpuId, a: u32) -> u32 {
        let a = (a & 0xF_FFFC) as usize;
        u32::from_le_bytes([
            self.mem[a],
            self.mem[a + 1],
            self.mem[a + 2],
            self.mem[a + 3],
        ])
    }
    fn write8(&mut self, _: CpuId, a: u32, v: u8) {
        self.mem[(a & 0xF_FFFF) as usize] = v;
    }
    fn write16(&mut self, _: CpuId, a: u32, v: u16) {
        let a = (a & 0xF_FFFE) as usize;
        self.mem[a..a + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write32(&mut self, _: CpuId, a: u32, v: u32) {
        let a = (a & 0xF_FFFC) as usize;
        self.mem[a..a + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn cost(&self, _: CpuId, _: u32, _: bool) -> u32 {
        0
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    fn set_itcm(&mut self, e: bool, s: u32) {
        self.itcm = Some((e, s));
    }
    fn set_dtcm(&mut self, e: bool, b: u32, s: u32) {
        self.dtcm = Some((e, b, s));
    }
}

const CODE: u32 = 0x1000;

fn arm(id: CpuId, code: &[u32]) -> (Cpu, Fake) {
    let mut f = Fake::new();
    f.load32(CODE, code);
    let mut c = Cpu::new(id);
    c.set_entry(CODE, 0x8000, 0x9000, 0xA000);
    (c, f)
}

fn run(c: &mut Cpu, f: &mut Fake, n: usize) {
    for _ in 0..n {
        c.step(f);
    }
}

#[test]
fn alu_flags() {
    let (mut c, mut f) = arm(
        CpuId::Arm9,
        &[0xE3A0_0005, 0xE250_1005, 0xE3E0_0102, 0xE290_2001],
    );
    run(&mut c, &mut f, 2);
    assert_eq!(c.r[1], 0);
    assert!(c.flag_z() && c.flag_c() && !c.flag_n() && !c.flag_v());
    run(&mut c, &mut f, 2);
    assert_eq!(c.r[0], 0x7FFF_FFFF);
    assert_eq!(c.r[2], 0x8000_0000);
    assert!(c.flag_n() && c.flag_v() && !c.flag_c() && !c.flag_z());
}

#[test]
fn register_shift_reads_pc_plus_12() {
    // mov r1,#1 ; mov r0, pc, lsl r1  (r0 = (A+12)<<1)
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE3A0_1001, 0xE1A0_011F]);
    run(&mut c, &mut f, 2);
    assert_eq!(c.r[0], (CODE + 4 + 12) << 1);
}

#[test]
fn ldm_stm_and_writeback() {
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE92D_0007, 0xE8BD_0038]);
    c.r[0] = 10;
    c.r[1] = 11;
    c.r[2] = 12;
    run(&mut c, &mut f, 2);
    assert_eq!((c.r[3], c.r[4], c.r[5]), (10, 11, 12));
    assert_eq!(c.r[13], 0x8000);
}

#[test]
fn unaligned_ldr_rotates_and_ldr_pc_interworks_on_v5() {
    // ldr r1,[r0] ; ldr pc,[r2]
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE590_1000, 0xE592_F000]);
    f.write32(CpuId::Arm9, 0x2000, 0x4433_2211);
    f.write32(CpuId::Arm9, 0x2100, 0x0000_3001);
    c.r[0] = 0x2001;
    c.r[2] = 0x2100;
    run(&mut c, &mut f, 2);
    assert_eq!(c.r[1], 0x1144_3322);
    assert!(c.is_thumb());
    assert_eq!(c.pc(), 0x3000);
}

#[test]
fn ldr_pc_no_interwork_on_arm7() {
    let (mut c, mut f) = arm(CpuId::Arm7, &[0xE592_F000]);
    f.write32(CpuId::Arm7, 0x2100, 0x0000_3001);
    c.r[2] = 0x2100;
    run(&mut c, &mut f, 1);
    assert!(!c.is_thumb());
    assert_eq!(c.pc(), 0x3000);
}

#[test]
fn v5_dsp_ops() {
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE16F_1F10, 0xE101_2050, 0xE162_0180]);
    c.r[0] = 0x0000_00F0;
    run(&mut c, &mut f, 1);
    assert_eq!(c.r[1], 24);
    c.r[0] = 0x7FFF_FFFF;
    c.r[1] = 1;
    run(&mut c, &mut f, 1);
    assert_eq!(c.r[2], 0x7FFF_FFFF);
    assert!(c.flag_q());
    c.r[0] = 0xFFFF_0003;
    c.r[1] = 0x0001_0004;
    run(&mut c, &mut f, 1);
    assert_eq!(c.r[2], 12);
}

#[test]
fn arm7_rejects_v5_ops() {
    let (mut c, mut f) = arm(CpuId::Arm7, &[0xE16F_1F10]);
    run(&mut c, &mut f, 1);
    assert!(c.crashed);
}

#[test]
fn ldrd_strd() {
    // strd r4,[r0] ; ldrd r6,[r0]
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE1C0_40F0, 0xE1C0_60D0]);
    c.r[0] = 0x2000;
    c.r[4] = 0x1111;
    c.r[5] = 0x2222;
    run(&mut c, &mut f, 2);
    assert_eq!((c.r[6], c.r[7]), (0x1111, 0x2222));
}

#[test]
fn long_multiply() {
    // umull r2,r3,r0,r1 ; smull r4,r5,r0,r1
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE083_2190, 0xE0C5_4190]);
    c.r[0] = 0xFFFF_FFFF;
    c.r[1] = 2;
    run(&mut c, &mut f, 2);
    assert_eq!((c.r[3], c.r[2]), (1, 0xFFFF_FFFE));
    assert_eq!((c.r[5], c.r[4]), (0xFFFF_FFFF, 0xFFFF_FFFE));
}

#[test]
fn bx_blx_and_thumb_bl() {
    // blx r0 (to thumb at 0x2000)
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xE12F_FF30]);
    c.r[0] = 0x2001;
    run(&mut c, &mut f, 1);
    assert!(c.is_thumb());
    assert_eq!(c.r[14], CODE + 4);
    // thumb: bl +0x10 (target = A+4+0x10): F000 F808
    f.load16(0x2000, &[0xF000, 0xF808, 0x4770]);
    run(&mut c, &mut f, 2);
    assert_eq!(c.pc(), 0x2000 + 4 + 0x10);
    assert_eq!(c.r[14], 0x2004 | 1);
}

#[test]
fn thumb_basic() {
    // movs r0,#5 ; adds r0,#3 ; lsls r1,r0,#2 ; push {r0,r1,lr}; pop {r2,r3}
    let (mut c, mut f) = arm(CpuId::Arm9, &[]);
    f.load16(CODE, &[0x2005, 0x3003, 0x0081, 0xB503, 0xBC0C]);
    c.cpsr |= FLAG_T;
    c.r[14] = 0x77;
    run(&mut c, &mut f, 5);
    assert_eq!(c.r[0], 8);
    assert_eq!(c.r[1], 32);
    assert_eq!((c.r[2], c.r[3]), (8, 32));
    assert_eq!(c.r[13], 0x8000 - 12 + 8);
}

#[test]
fn mode_banking() {
    let (mut c, _f) = arm(CpuId::Arm9, &[]);
    c.r[13] = 0x1234;
    c.set_mode(MODE_IRQ);
    assert_eq!(c.r[13], 0x9000);
    c.set_mode(MODE_FIQ);
    c.r[8] = 0xAA;
    c.set_mode(MODE_SYS);
    assert_eq!(c.r[13], 0x1234);
    assert_eq!(c.r[8], 0);
    c.set_mode(MODE_FIQ);
    assert_eq!(c.r[8], 0xAA);
}

#[test]
fn irq_entry_and_return() {
    // handler: bx lr at 0x3000; main: mov r0,#1; mov r1,#2
    let (mut c, mut f) = arm(CpuId::Arm7, &[0xE3A0_0001, 0xE3A0_1002]);
    f.write32(CpuId::Arm7, 0x0380_FFFC, 0x3000);
    f.load32(0x3000, &[0xE3A0_4007, 0xE12F_FF1E]);
    c.cpsr &= !FLAG_I;
    run(&mut c, &mut f, 1);
    c.take_irq(&mut f);
    assert_eq!(c.mode(), MODE_IRQ);
    assert!(c.cpsr & FLAG_I != 0);
    run(&mut c, &mut f, 3); // mov r2,#7 ; bx lr ; return stub
    assert_eq!(c.mode(), MODE_SYS);
    assert_eq!(c.r[4], 7);
    assert_eq!(c.pc(), CODE + 4);
    assert_eq!(c.r[0], 1, "r0 restored from the BIOS stack frame");
    run(&mut c, &mut f, 1);
    assert_eq!(c.r[1], 2);
}

#[test]
fn cp15_tcm_config_reaches_bus() {
    // mov r0,#0x0B00_0000? use: ldr r0,=0x0B000000|0xA ; mcr p15,0,r0,c9,c1,0
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xEE09_0F11]);
    c.r[0] = 0x0B00_000A;
    run(&mut c, &mut f, 1);
    assert_eq!(f.dtcm, Some((true, 0x0B00_0000, 16384)));
    assert_eq!(c.cp15.dtcm_base, 0x0B00_0000);
}

#[test]
fn cp15_wait_for_interrupt_halts() {
    // mcr p15,0,r0,c7,c0,4
    let (mut c, mut f) = arm(CpuId::Arm9, &[0xEE07_0F90]);
    run(&mut c, &mut f, 1);
    assert!(c.halted);
}

#[test]
fn swi_div_and_cpuset() {
    let (mut c, mut f) = arm(CpuId::Arm9, &[]);
    c.r[0] = (-7i32) as u32;
    c.r[1] = 2;
    assert!(c.swi(&mut f, 9));
    assert_eq!((c.r[0] as i32, c.r[1] as i32, c.r[3]), (-3, -1, 3));
    f.load32(0x2000, &[1, 2, 3, 4]);
    c.r[0] = 0x2000;
    c.r[1] = 0x2100;
    c.r[2] = 4 | (1 << 26);
    c.swi(&mut f, 0x0B);
    assert_eq!(f.read32(CpuId::Arm9, 0x210C), 4);
    c.r[0] = 0x2000;
    c.r[1] = 0x2200;
    c.r[2] = 3 | (1 << 24) | (1 << 26);
    c.swi(&mut f, 0x0B);
    assert_eq!(f.read32(CpuId::Arm9, 0x2208), 1);
}

#[test]
fn intr_wait_blocks_then_completes() {
    let (mut c, mut f) = arm(CpuId::Arm7, &[]);
    c.r[0] = 1;
    c.r[1] = 1;
    assert!(!c.swi(&mut f, 4));
    assert!(c.halted);
    // IRQ handler sets the flag word, then the SWI is re-executed
    c.halted = false;
    f.write32(CpuId::Arm7, 0x0380_FFF8, 1);
    assert!(c.swi(&mut f, 4));
    assert_eq!(f.read32(CpuId::Arm7, 0x0380_FFF8), 0);
}

#[test]
fn decompress_lz77_and_rle() {
    let (mut c, mut f) = arm(CpuId::Arm9, &[]);
    f.bytes(
        0x2000,
        &[0x10, 0x04, 0x00, 0x00, 0x20, 0x61, 0x62, 0x00, 0x00],
    );
    c.r[0] = 0x2000;
    c.r[1] = 0x2100;
    c.swi(&mut f, 0x11);
    assert_eq!(&f.mem[0x2100..0x2104], b"abbb");
    f.bytes(0x2200, &[0x30, 0x05, 0x00, 0x00, 0x82, b'x']);
    c.r[0] = 0x2200;
    c.r[1] = 0x2300;
    c.swi(&mut f, 0x14);
    assert_eq!(&f.mem[0x2300..0x2305], b"xxxxx");
    // VRAM variant writes halfwords
    c.r[0] = 0x2000;
    c.r[1] = 0x2400;
    c.swi(&mut f, 0x12);
    assert_eq!(&f.mem[0x2400..0x2404], b"abbb");
}

#[test]
fn bit_unpack_and_diff() {
    let (mut c, mut f) = arm(CpuId::Arm9, &[]);
    // 1bpp -> 4bpp, 1 source byte 0b10110001, offset 0
    f.bytes(0x2000, &[0b1011_0001]);
    f.bytes(0x2010, &[1, 0, 1, 4, 0, 0, 0, 0]);
    c.r[0] = 0x2000;
    c.r[1] = 0x2100;
    c.r[2] = 0x2010;
    c.swi(&mut f, 0x10);
    assert_eq!(f.read32(CpuId::Arm9, 0x2100), 0x1011_0001);
    f.bytes(0x2200, &[0x81, 0x04, 0x00, 0x00, 1, 1, 1, 1]);
    c.r[0] = 0x2200;
    c.r[1] = 0x2300;
    c.swi(&mut f, 0x16);
    assert_eq!(&f.mem[0x2300..0x2304], &[1, 2, 3, 4]);
}
