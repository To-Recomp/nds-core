//! Bus-level unit tests (no leaf modules are constructed).

use super::io::{obj_cover_px, TOUCH_DIALOGUE_PX, TOUCH_OVERLAY_PX, TOUCH_STABLE_FRAMES};
use super::*;
use crate::BlockFn;
use std::cell::RefCell;
use std::rc::Rc;

const A9: CpuId = CpuId::Arm9;
const A7: CpuId = CpuId::Arm7;

fn bus() -> Bus {
    Bus::new_bare(vec![0; 0x1000], None, SaveType::Flash512K)
}

#[test]
fn shared_wram_split_between_cpus() {
    let mut b = bus();
    // mode 3: ARM7 owns all 32KB, ARM9 sees nothing
    b.write8(A9, 0x0400_0247, 3);
    b.write32(A7, 0x0300_0010, 0x1122_3344);
    assert_eq!(b.read32(A7, 0x0300_8010), 0x1122_3344); // 32KB mirror
    assert_eq!(b.read32(A9, 0x0300_0010), 0);
    // mode 1: ARM9 gets the upper half, ARM7 the lower half
    b.write8(A9, 0x0400_0247, 1);
    b.write32(A9, 0x0300_0000, 0xAABB_CCDD);
    assert_eq!(b.read32(A9, 0x0300_4000), 0xAABB_CCDD);
    assert_eq!(b.read32(A7, 0x0300_0000), 0); // ARM9's write went to the upper half
    b.write32(A7, 0x0300_0000, 0x5555_5555);
    assert_eq!(b.read32(A9, 0x0300_0000), 0xAABB_CCDD);
    // WRAMSTAT visible on ARM7
    assert_eq!((b.read16(A7, 0x0400_0240) >> 8) as u8, 1);
    // mode 0: ARM7 falls back to its own 64KB WRAM mirror
    b.write8(A9, 0x0400_0247, 0);
    b.write32(A7, 0x0380_0000, 0x0BAD_F00D);
    assert_eq!(b.read32(A7, 0x0300_0000), 0x0BAD_F00D);
}

#[test]
fn tcm_routing_and_cost() {
    let mut b = bus();
    b.set_itcm(true, 0x0200_0000);
    b.set_dtcm(true, 0x027C_0000, 0x4000);
    b.write32(A9, 0x0000_1000, 0xCAFE_BABE);
    assert_eq!(b.read32(A9, 0x0100_1000), 0xCAFE_BABE); // ITCM mirrored through its 32MB window
    b.write16(A9, 0x027C_0100, 0x1234);
    assert_eq!(b.read16(A9, 0x027C_0100), 0x1234);
    assert_eq!(b.read16(A9, 0x027C_4100), 0); // outside DTCM window -> main RAM
    assert!(b.access_cost(A9, 0x0200_0000, true) > b.access_cost(A9, 0x027C_0100, true));
    b.set_dtcm(false, 0, 0);
    assert_eq!(b.read16(A9, 0x027C_0100), 0); // now main RAM
}

#[test]
fn irq_registers() {
    let mut b = bus();
    b.write32(A9, 0x0400_0210, 1 << 3);
    b.write32(A9, 0x0400_0208, 1);
    assert!(!b.irq_line(A9));
    b.raise_irq(0, 3);
    assert!(b.irq_line(A9) && b.irq_wake(A9));
    assert!(!b.irq_line(A7));
    b.write32(A9, 0x0400_0214, 1 << 3); // write-1-to-clear
    assert!(!b.irq_wake(A9));
    b.write16(A9, 0x0400_0208, 0);
    b.raise_irq(0, 3);
    assert!(b.irq_wake(A9) && !b.irq_line(A9));
}

#[test]
fn dma_immediate_modes() {
    let mut b = bus();
    for i in 0..16u32 {
        b.write32(A9, 0x0200_0000 + i * 4, 0x100 + i);
    }
    // 8 words, src++ dst++ , IRQ
    b.write32(A9, 0x0400_00B0, 0x0200_0000);
    b.write32(A9, 0x0400_00B4, 0x0200_1000);
    b.write32(A9, 0x0400_00B8, 0x8000_0000 | 0x4000_0000 | 0x0400_0000 | 8);
    assert_eq!(b.read32(A9, 0x0200_1000 + 7 * 4), 0x107);
    assert_eq!(b.read32(A9, 0x0200_1000 + 8 * 4), 0);
    assert_eq!(b.read32(A9, 0x0400_00B8) >> 31, 0); // enable cleared
    assert!(b.iflag[0] & (1 << 8) != 0);
    // 16-bit, dest fixed, src decrementing
    b.write32(A9, 0x0400_00BC, 0x0200_0008);
    b.write32(A9, 0x0400_00C0, 0x0200_2000);
    b.write32(A9, 0x0400_00C4, 0x8000_0000 | (2 << 21) | (1 << 23) | 3);
    // reads 0x108,0x108->0x0200_0008 (halfword 0x0108), then 0x0200_0006, 0x0200_0004
    assert_eq!(b.read16(A9, 0x0200_2000), 0x0100 + 1); // last halfword written = [0x0200_0004]
                                                       // ARM7 channel with 14-bit count where 0 = 0x4000
    assert_eq!(Bus::dma_count(1, 0, 0), 0x4000);
    assert_eq!(Bus::dma_count(1, 3, 0), 0x10000);
    assert_eq!(Bus::dma_count(0, 2, 0), 0x20_0000);
}

#[test]
fn dma_hblank_repeat_and_reload() {
    let mut b = bus();
    for i in 0..8u32 {
        b.write16(A9, 0x0200_0000 + i * 2, 0x10 + i as u16);
    }
    // 2 halfwords per hblank, repeat, dest increment+reload (mode 3), timing hblank
    let sad = 0x0400_00D4;
    b.write32(A9, sad, 0x0200_0000);
    b.write32(A9, sad + 4, 0x0200_3000);
    b.write32(
        A9,
        sad + 8,
        0x8000_0000 | (2 << 27) | (1 << 25) | (3 << 21) | 2,
    );
    b.dma_trigger(0, 2);
    assert_eq!(b.read16(A9, 0x0200_3000), 0x10);
    assert_eq!(b.read16(A9, 0x0200_3002), 0x11);
    b.dma_trigger(0, 2);
    // second trigger continues reading the source, destination reloaded
    assert_eq!(b.read16(A9, 0x0200_3000), 0x12);
    assert_eq!(b.read32(A9, sad + 8) >> 31, 1);
    // vblank-timed ones are not started by hblank
    b.dma_trigger(0, 1);
    assert_eq!(b.read16(A9, 0x0200_3000), 0x12);
}

#[test]
fn timers_overflow_cascade_and_irq() {
    let mut b = bus();
    // timer0: reload 0xFFF0, prescaler 1, IRQ ; timer1: cascade, reload 0xFFFE, IRQ
    b.write32(A9, 0x0400_0100, 0xFFF0 | ((0x80 | 0x40) << 16));
    b.write32(A9, 0x0400_0104, 0xFFFE | ((0x80 | 0x40 | 0x04) << 16));
    b.cycles = 20 * 2; // 20 timer ticks
    assert_eq!(b.read16(A9, 0x0400_0100), 0xFFF4);
    assert!(b.iflag[0] & (1 << 3) != 0);
    assert_eq!(b.read16(A9, 0x0400_0104), 0xFFFF); // incremented once by cascade
    assert_eq!(b.iflag[0] & (1 << 4), 0);
    b.cycles += 16 * 2 * 2; // two more overflows -> timer1 overflows once and reloads
    let _ = b.read16(A9, 0x0400_0100);
    assert!(b.iflag[0] & (1 << 4) != 0);
    // next event is predicted
    let t = b.next_event_time();
    assert!(t > b.cycles);
}

#[test]
fn timer_prescaler_64() {
    let mut b = bus();
    b.write32(A7, 0x0400_0108, 0x0000 | ((0x80 | 0x01) << 16)); // timer2, F/64
    b.cycles = 2 * 64 * 100 + 5;
    assert_eq!(b.read16(A7, 0x0400_0108), 100);
    b.write16(A7, 0x0400_010A, 0); // stop
    b.cycles += 100000;
    assert_eq!(b.read16(A7, 0x0400_0108), 100);
}

#[test]
fn ipc_fifo_semantics() {
    let mut b = bus();
    // ARM9 and ARM7 enable their FIFOs; ARM7 wants "recv not empty" IRQ, ARM9 "send empty" IRQ
    b.write16(A9, 0x0400_0184, 0x8000 | 0x0004);
    b.write16(A7, 0x0400_0184, 0x8000 | 0x0400);
    assert!(
        b.iflag[0] & (1 << 17) != 0,
        "send-empty irq when enabling on empty fifo"
    );
    b.iflag[0] = 0;
    b.write32(A9, 0x0400_0188, 0xDEAD_0001);
    b.write32(A9, 0x0400_0188, 0xDEAD_0002);
    assert!(b.iflag[1] & (1 << 18) != 0);
    assert_eq!(b.read16(A9, 0x0400_0184) & 3, 0); // neither empty nor full
    assert_eq!(b.read16(A7, 0x0400_0184) & 0x300, 0);
    assert_eq!(b.read32(A7, 0x0410_0000), 0xDEAD_0001);
    assert_eq!(b.iflag[0] & (1 << 17), 0);
    assert_eq!(b.read32(A7, 0x0410_0000), 0xDEAD_0002);
    assert!(b.iflag[0] & (1 << 17) != 0, "sender notified when drained");
    // empty read sets error and repeats the last value
    assert_eq!(b.read32(A7, 0x0410_0000), 0xDEAD_0002);
    assert!(b.read16(A7, 0x0400_0184) & 0x4000 != 0);
    b.write16(A7, 0x0400_0184, 0x8000 | 0x0400 | 0x4000);
    assert!(b.read16(A7, 0x0400_0184) & 0x4000 == 0);
    // overflow: 16 entries then error
    for i in 0..17 {
        b.write32(A9, 0x0400_0188, i);
    }
    assert!(b.read16(A9, 0x0400_0184) & 0x4002 == 0x4002);
    // send-clear empties it
    b.write16(A9, 0x0400_0184, 0x8000 | 0x0008 | 0x4000);
    assert!(b.read16(A9, 0x0400_0184) & 1 != 0);
}

#[test]
fn ipcsync() {
    let mut b = bus();
    b.write16(A7, 0x0400_0180, 0x4000); // ARM7 enables sync irq
    b.write16(A9, 0x0400_0180, 0x0500 | 0x2000);
    assert_eq!(b.read16(A7, 0x0400_0180) & 0xF, 5);
    assert_eq!((b.read16(A9, 0x0400_0180) >> 8) & 0xF, 5);
    assert!(b.iflag[1] & (1 << 16) != 0);
    assert_eq!(b.iflag[0] & (1 << 16), 0);
}

#[test]
fn hardware_divider_and_sqrt() {
    let mut b = bus();
    b.write32(A9, 0x0400_0280, 0); // 32/32
    b.write32(A9, 0x0400_0290, (-100i32) as u32);
    b.write32(A9, 0x0400_0298, 7);
    assert_eq!(b.read32(A9, 0x0400_02A0) as i32, -14);
    assert_eq!(b.read32(A9, 0x0400_02A8) as i32, -2);
    assert_eq!(b.read16(A9, 0x0400_0280) & 0x4000, 0);
    // 64/32
    b.write32(A9, 0x0400_0280, 1);
    b.write32(A9, 0x0400_0290, 0);
    b.write32(A9, 0x0400_0294, 1); // 2^32
    b.write32(A9, 0x0400_0298, 3);
    assert_eq!(b.read32(A9, 0x0400_02A0), 0x5555_5555);
    assert_eq!(b.read32(A9, 0x0400_02A4), 0);
    assert_eq!(b.read32(A9, 0x0400_02A8), 1);
    // div by zero flag
    b.write32(A9, 0x0400_0298, 0);
    assert!(b.read16(A9, 0x0400_0280) & 0x4000 != 0);
    // sqrt
    b.write32(A9, 0x0400_02B0, 1);
    b.write32(A9, 0x0400_02B8, 0xFFFF_FFFF);
    b.write32(A9, 0x0400_02BC, 0xFFFF_FFFF);
    assert_eq!(b.read32(A9, 0x0400_02B4), 0xFFFF_FFFF);
    b.write32(A9, 0x0400_02B0, 0);
    b.write32(A9, 0x0400_02B8, 1_000_000);
    assert_eq!(b.read32(A9, 0x0400_02B4), 1000);
}

#[test]
fn keys_and_extkeys() {
    let mut b = bus();
    b.set_input(0x305 | 0x800, Some((10, 20)));
    let k = b.read16(A9, 0x0400_0130);
    assert_eq!(k & 0x3FF, !0x305u16 & 0x3FF);
    let e = b.read16(A7, 0x0400_0136);
    assert_eq!(e & 1, 1); // X not pressed
    assert_eq!(e & 2, 0); // Y pressed
    assert_eq!(e & 0x40, 0); // pen down
    b.set_input(0, None);
    assert_eq!(b.read16(A7, 0x0400_0136) & 0x4B, 0x4B);
}

#[test]
fn dispstat_and_vcount_compare() {
    let mut b = bus();
    b.write16(A9, 0x0400_0004, 0x38 | (100 << 8));
    assert_eq!((b.read16(A9, 0x0400_0004) >> 8) & 0xFF, 100);
    assert_eq!(b.read16(A9, 0x0400_0004) & 0x38, 0x38);
    b.write16(A9, 0x0400_0004, 0x38 | 0x80 | (3 << 8)); // compare = 0x103
    assert_eq!(b.vc_cmp[0], 0x103);
    assert_eq!(b.vc_cmp[1], 0);
    // run the scanline machine from line 262 up to line 192
    b.write16(A9, 0x0400_0004, 0x28 | (5 << 8));
    let mut flagged_vcount = false;
    let mut vblank_seen = false;
    for _ in 0..1000 {
        let t = b.next_event_time();
        b.process_events(t);
        if b.vcount == 5 && b.iflag[0] & 4 != 0 {
            flagged_vcount = true;
        }
        if b.vcount == 192 {
            vblank_seen = b.iflag[0] & 1 != 0 && b.frame_done;
            break;
        }
    }
    assert!(flagged_vcount && vblank_seen);
    assert_eq!(b.read16(A9, 0x0400_0006), 192);
    assert!(b.read16(A9, 0x0400_0004) & 1 != 0); // vblank flag
}

#[test]
fn save_chip_through_auxspi() {
    let mut b = bus();
    b.write16(A9, 0x0400_01A0, 0xE000 | 0x40); // enable, SPI mode, irq, hold
    b.write8(A9, 0x0400_01A2, 0x9F);
    b.write8(A9, 0x0400_01A2, 0);
    assert_eq!(b.read8(A9, 0x0400_01A2), 0x20);
    b.write16(A9, 0x0400_01A0, 0xE000); // no hold: last byte
    b.write8(A9, 0x0400_01A2, 0);
    assert_eq!(b.read8(A9, 0x0400_01A2), 0x40);
    // write enable + page write, then verify take_save
    let tx = |b: &mut Bus, bytes: &[u8]| {
        for (i, x) in bytes.iter().enumerate() {
            b.write16(
                A9,
                0x0400_01A0,
                0xA000 | if i + 1 < bytes.len() { 0x40 } else { 0 },
            );
            b.write8(A9, 0x0400_01A2, *x);
        }
    };
    tx(&mut b, &[0x06]);
    tx(&mut b, &[0x0A, 0, 0, 0, 0x42]);
    let s = b.take_save().expect("dirty");
    assert_eq!(s[0], 0x42);
    assert!(b.take_save().is_none());
}

#[test]
fn rom_read_via_registers_and_cart_dma() {
    let mut rom = vec![0u8; 0x20000];
    for (i, x) in rom.iter_mut().enumerate() {
        *x = (i * 7 + 3) as u8;
    }
    let mut b = Bus::new_bare(rom.clone(), None, SaveType::Flash512K);
    b.write16(A9, 0x0400_01A0, 0x8000);
    // command B7 at 0x9000
    for (i, x) in [0xB7u8, 0, 0, 0x90, 0, 0, 0, 0].iter().enumerate() {
        b.write8(A9, 0x0400_01A8 + i as u32, *x);
    }
    // DMA3: ROMDATA -> main RAM, 0x80 words, cart timing, src fixed
    b.write32(A9, 0x0400_00D4, 0x0410_0010);
    b.write32(A9, 0x0400_00D8, 0x0200_8000);
    b.write32(
        A9,
        0x0400_00DC,
        0x8000_0000 | (5 << 27) | (1 << 26) | (2 << 23) | 0x80,
    );
    // start: 0x200 byte block
    b.write32(A9, 0x0400_01A4, 0x8000_0000 | (1 << 24));
    for i in 0..0x80u32 {
        assert_eq!(
            b.read32(A9, 0x0200_8000 + i * 4),
            u32::from_le_bytes([
                rom[0x9000 + i as usize * 4],
                rom[0x9001 + i as usize * 4],
                rom[0x9002 + i as usize * 4],
                rom[0x9003 + i as usize * 4]
            ]),
            "word {i}"
        );
    }
    assert_eq!(b.read32(A9, 0x0400_01A4) >> 31, 0);
    // chip id command with CPU polling of ROMDATA
    for (i, x) in [0x90u8, 0, 0, 0, 0, 0, 0, 0].iter().enumerate() {
        b.write8(A9, 0x0400_01A8 + i as u32, *x);
    }
    b.write32(A9, 0x0400_01A4, 0x8000_0000 | (7 << 24));
    assert!(b.read32(A9, 0x0400_01A4) & (1 << 23) != 0);
    assert_eq!(b.read32(A9, 0x0410_0010), 0x0000_00C2);
    assert_eq!(b.read32(A9, 0x0400_01A4) & (1 << 31), 0);
}

struct Recorder(Rc<RefCell<Vec<(u32, u64)>>>);
impl CodeProvider for Recorder {
    fn find(&self, _cpu: CpuId, pc: u32, page_hash: u64) -> Option<BlockFn> {
        self.0.borrow_mut().push((pc, page_hash));
        None
    }
}

#[test]
fn page_hash_tracks_writes_by_any_master() {
    let mut b = bus();
    let log = Rc::new(RefCell::new(vec![]));
    b.set_provider(Some(Box::new(Recorder(log.clone()))));
    b.write32(A9, 0x0200_1000, 0x1234_5678);
    b.provider_find(A9, 0x0200_1004);
    b.provider_find(A9, 0x0200_1abc);
    b.write32(A7, 0x0200_1ff0, 1); // other master, same page
    b.provider_find(A9, 0x0200_1004);
    // DMA write into the same page
    b.write32(A9, 0x0200_0000, 0x77);
    b.write32(A9, 0x0400_00B0, 0x0200_0000);
    b.write32(A9, 0x0400_00B4, 0x0200_1100);
    b.write32(A9, 0x0400_00B8, 0x8400_0001);
    b.provider_find(A9, 0x0200_1004);
    b.provider_find(A9, 0x0200_2004); // different page: other hash
    let l = log.borrow();
    assert_eq!(l[0].1, l[1].1);
    assert_ne!(l[1].1, l[2].1);
    assert_ne!(l[2].1, l[3].1);
    assert_ne!(l[3].1, l[4].1);
    assert_eq!(
        l[0].1,
        page_hash(&{
            let mut p = vec![0u8; 4096];
            p[..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            p
        })
    );
    drop(l);
    // pcs in TCM / VRAM are never offered to the provider
    b.set_itcm(true, 0x0200_0000);
    let n = log.borrow().len();
    assert!(b.provider_find(A9, 0x0000_0100).is_none());
    assert!(b.provider_find(A9, 0x0600_0000).is_none());
    assert_eq!(log.borrow().len(), n);
}

#[test]
fn direct_boot_layout() {
    let mut rom = vec![0u8; 0x8000];
    rom[0x0C..0x10].copy_from_slice(b"TEST");
    let put = |rom: &mut Vec<u8>, o: usize, v: u32| rom[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut rom, 0x20, 0x4000);
    put(&mut rom, 0x24, 0x0200_0000);
    put(&mut rom, 0x28, 0x0200_0000);
    put(&mut rom, 0x2C, 0x100);
    put(&mut rom, 0x30, 0x5000);
    put(&mut rom, 0x34, 0x0238_0000);
    put(&mut rom, 0x38, 0x0238_0000);
    put(&mut rom, 0x3C, 0x80);
    rom[0x4000] = 0xAA;
    rom[0x40FF] = 0xBB;
    rom[0x5000] = 0xCC;
    let mut b = Bus::new_bare(rom, None, SaveType::Flash512K);
    let info = b.direct_boot();
    assert_eq!(
        (info.arm9_entry, info.arm7_entry),
        (0x0200_0000, 0x0238_0000)
    );
    assert_eq!(b.read8(A9, 0x0200_0000), 0xAA);
    assert_eq!(b.read8(A9, 0x0200_00FF), 0xBB);
    assert_eq!(b.read8(A7, 0x0238_0000), 0xCC);
    assert_eq!(&b.debug_peek_bytes(A9, 0x027F_FE0C, 4), b"TEST");
    assert_eq!(b.read32(A9, 0x027F_F800), b.cart.chip_id);
    // touch calibration made it to the user-settings copy
    let adc1 = b.read16(A9, 0x027F_FC80 + 0x58);
    assert_eq!(adc1, spi::CAL_ADC1.0);
    assert_eq!(b.read16(A9, 0x027F_FC40), 1);
}

/// Boots a real ROM for a number of frames and dumps the framebuffer (PPM) to /tmp.
/// `NDS_ROM=path NDS_FRAMES=n cargo test -p nds boot_real_rom -- --ignored --nocapture`
#[test]
#[ignore]
fn boot_real_rom() {
    let path = std::env::var("NDS_ROM").unwrap_or_else(|_| {
        "/mnt/library/games/The Legend of Zelda/Phantom Hourglass/DS/USA/The_Legend_of_Zelda_Phantom_Hourglass_USA_NDS-iND.nds".into()
    });
    let Ok(rom) = std::fs::read(&path) else {
        eprintln!("rom missing, skipping");
        return;
    };
    let frames: usize = std::env::var("NDS_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120);
    let mut nds = crate::Nds::new(rom, None);
    for f in 0..frames {
        nds.run_frame();
        if let Some(n) = std::env::var("NDS_DUMP_EVERY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
        {
            if f % n == 0 {
                let mut ppm = format!("P6\n256 384\n255\n").into_bytes();
                for p in nds.framebuffer() {
                    ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
                }
                std::fs::write(format!("/tmp/f_{f:05}.ppm"), ppm).unwrap();
            }
        }
        if f % 30 == 0 {
            eprintln!(
                "frame {f}: pc9={:08x} pc7={:08x} irq9={:x?} irq7={:x?}",
                nds.debug_pc(A9),
                nds.debug_pc(A7),
                nds.debug_irq(A9),
                nds.debug_irq(A7)
            );
        }
    }
    let mut audio = Vec::new();
    nds.drain_audio(&mut audio);
    eprintln!(
        "audio: {} samples, peak {}",
        audio.len(),
        audio.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0)
    );
    let fb = nds.framebuffer();
    let mut ppm = format!("P6\n256 384\n255\n").into_bytes();
    for p in fb {
        ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::write("/tmp/nds_frame.ppm", ppm).unwrap();
}

#[test]
#[ignore]
fn debug_state() {
    let path = std::env::var("NDS_ROM").unwrap_or("/mnt/library/games/The Legend of Zelda/Phantom Hourglass/DS/USA/The_Legend_of_Zelda_Phantom_Hourglass_USA_NDS-iND.nds".into());
    let Ok(rom) = std::fs::read(path) else { return };
    let mut nds = crate::Nds::new(rom, None);
    for _ in 0..std::env::var("NDS_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(600)
    {
        nds.run_frame();
    }
    let b = &mut nds.bus;
    for i in 0..4 {
        let d = b.dma[0][i];
        eprintln!(
            "dma{i} sad={:08x} dad={:08x} cnt={:08x} icnt={:x}",
            d.sad, d.dad, d.cnt, d.icnt
        );
    }
    eprintln!("ie={:x} if={:x} ime={:x}", b.ie[0], b.iflag[0], b.ime[0]);
    let g = b.gpu3d.as_mut().unwrap();
    eprintln!(
        "gxstat={:08x} {:?} busy={}",
        g.read_reg(0x0400_0600, 4),
        g.fifo_state(),
        g.busy()
    );
    eprintln!(
        "flag={:x} ptr={:x} pc={:x} halted={}",
        nds.debug_peek32(A9, 0x27e0374),
        nds.debug_peek32(A9, 0x27e0378),
        nds.arm9.pc(),
        nds.arm9.halted
    );
}

#[test]
#[ignore]
fn debug_slices() {
    let path = std::env::var("NDS_ROM").unwrap_or("/mnt/library/games/The Legend of Zelda/Phantom Hourglass/DS/USA/The_Legend_of_Zelda_Phantom_Hourglass_USA_NDS-iND.nds".into());
    let Ok(rom) = std::fs::read(path) else { return };
    let mut nds = crate::Nds::new(rom, None);
    let lo: u64 = std::env::var("T_LO")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(442_205_000);
    let hi: u64 = std::env::var("T_HI")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(442_209_000);
    while nds.debug_cycles().0 < lo {
        nds.run_slice();
    }
    let log = Rc::new(RefCell::new(Vec::<(u32, u32)>::new()));
    let l2 = log.clone();
    nds.bus.trace = Some(Box::new(move |c, pc, _r, _| {
        l2.borrow_mut().push((c as u32, pc));
    }));
    while nds.debug_cycles().0 < hi {
        log.borrow_mut().clear();
        nds.run_slice();
        let l = log.borrow();
        let s: Vec<String> = l
            .iter()
            .filter(|x| x.0 == 0)
            .map(|x| format!("{:x}", x.1))
            .collect();
        eprintln!(
            "T{} irq9={:x?} | {}",
            nds.debug_cycles().0,
            nds.debug_irq(A9),
            s.join(" ")
        );
    }
}

#[test]
fn extkeyin_pen_down_is_bit6() {
    let mut b = bus();
    assert_eq!(b.read16(A7, 0x0400_0136) & 0x40, 0x40, "pen up");
    b.set_input(0, Some((10, 10)));
    assert_eq!(b.read16(A7, 0x0400_0136) & 0x40, 0, "pen down");
    assert_eq!(
        b.read16(A7, 0x0400_0136) & 0x08,
        0x08,
        "bit 3 is not the pen"
    );
}

#[test]
fn provider_block_fallthrough_charges_like_the_interpreter() {
    use crate::cpu::Cpu;
    use crate::CodeProvider;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SECOND_BLOCK_FETCH: AtomicU64 = AtomicU64::new(u64::MAX);
    fn blk1(c: &mut Cpu, m: &mut Bus) -> u32 {
        c.fetch_cost(m, 0x0200_0000, 4);
        0x0200_0004
    }
    fn blk2(c: &mut Cpu, m: &mut Bus) -> u32 {
        let before = m.cycles;
        c.fetch_cost(m, 0x0200_0004, 4);
        SECOND_BLOCK_FETCH.store(m.cycles - before, Ordering::SeqCst);
        0x0200_0008
    }
    struct P;
    impl CodeProvider for P {
        fn find(&self, _: CpuId, pc: u32, _: u64) -> Option<BlockFn> {
            match pc {
                0x0200_0000 => Some(blk1),
                0x0200_0004 => Some(blk2),
                _ => None,
            }
        }
    }
    let mut b = bus();
    b.set_provider(Some(Box::new(P)));
    let mut cpu = Cpu::new(A9);
    cpu.set_pc_state(0x0200_0000);
    cpu.run(&mut b, 200);
    // The interpreter fetches the instruction after a fall-through sequentially (no extra cost).
    assert_eq!(SECOND_BLOCK_FETCH.load(Ordering::SeqCst), 0);
}

#[test]
fn arm9_caches_charge_hits_cheaply_once_enabled_through_cp15() {
    use crate::cpu::Cpu;
    let mut b = bus();
    let mut cpu = Cpu::new(A9);
    let flat = b.access_cost(A9, 0x0200_1000, true);
    // Region 0 = 4 MiB of main RAM (size field 21 => 2^22), enabled; cacheable for data and code, bufferable.
    cpu.cp15_write(&mut b, 0, 6, 0, 0, 0x0200_0000 | (21 << 1) | 1);
    cpu.cp15_write(&mut b, 0, 2, 0, 0, 1);
    cpu.cp15_write(&mut b, 0, 2, 0, 1, 1);
    cpu.cp15_write(&mut b, 0, 3, 0, 0, 1);
    assert_eq!(
        b.access_cost(A9, 0x0200_1000, true),
        flat,
        "caches still off"
    );
    cpu.cp15_write(&mut b, 0, 1, 0, 0, 0x0000_1005); // PU + D-cache + I-cache
    let miss = b.access_cost(A9, 0x0200_1000, true);
    let hit = b.access_cost(A9, 0x0200_1004, true); // same 32-byte line
    assert!(
        hit < flat && hit < miss,
        "hit {hit} miss {miss} flat {flat}"
    );
    assert_eq!(b.fetch_cost(A9, 0x0200_2000, true), miss);
    assert_eq!(b.fetch_cost(A9, 0x0200_2010, true), hit);
    assert!(
        b.store_cost(A9, 0x0200_3000, true) < flat,
        "bufferable store"
    );
    // Outside the region nothing changes; invalidating forgets the lines.
    assert_eq!(b.access_cost(A9, 0x0280_0000 & 0x02FF_FFFF, true), flat);
    cpu.cp15_write(&mut b, 0, 7, 6, 0, 0);
    assert_eq!(b.access_cost(A9, 0x0200_1000, true), miss);
    assert_eq!(
        b.fetch_cost(A9, 0x0200_2000, true),
        hit,
        "I-cache survives a D-cache invalidate"
    );
}

const POWCNT1: u32 = 0x0400_0304;
const DISPCNT_A: u32 = 0x0400_0000;
const OAM_A: u32 = 0x0700_0000;

/// Bus with engine A on the lower screen showing BG0 as 3D (a gameplay frame).
fn bus_3d_on_touch_screen() -> Bus {
    let mut b = Bus::new(vec![0; 0x1000], None);
    b.write16(A9, POWCNT1, 0x020F);
    b.write32(A9, DISPCNT_A, 0x0001_1108); // BG0 on + 3D, OBJ on
                                           // every OBJ off (attr0 bit 9 = disable) so only the ones a test enables count
    for i in 0..128 {
        b.write16(A9, OAM_A + i * 8, 0x0200);
    }
    b
}

fn set_obj(b: &mut Bus, i: u32, a0: u16, a1: u16) {
    b.write16(A9, OAM_A + i * 8, a0);
    b.write16(A9, OAM_A + i * 8 + 2, a1);
}

fn vblanks(b: &mut Bus, n: usize) {
    for _ in 0..n {
        b.sample_touch_context();
    }
}

#[test]
fn obj_cover_counts_clipped_enabled_sprites_once() {
    let mut oam = vec![0u8; 0x400];
    fn put(oam: &mut [u8], i: usize, a0: u16, a1: u16) {
        oam[i * 8..i * 8 + 2].copy_from_slice(&a0.to_le_bytes());
        oam[i * 8 + 2..i * 8 + 4].copy_from_slice(&a1.to_le_bytes());
    }
    for i in 0..128 {
        put(&mut oam, i, 0x0200, 0); // disabled
    }
    assert_eq!(obj_cover_px(&oam), 0);
    put(&mut oam, 0, 100, 0xC000 | 10); // 64x64 square at (10,100): fully on screen
    put(&mut oam, 1, 0x4000 | 180, 0x4000 | 250); // 32x8 at (250,180): clipped to 6x8
    put(&mut oam, 2, 0, 0x1F8); // 8x8 at x=-8: fully off screen
    put(&mut oam, 3, 40, 0x8000 | 60); // 32x32 at (60,40)
    assert_eq!(obj_cover_px(&oam), 64 * 64 + 6 * 8 + 32 * 32);
    // a rotation/scaling sprite with the double-size flag covers twice its size in each axis
    put(&mut oam, 4, 0x0300 | 20, 100); // 8x8 double -> 16x16 at (100,20)
    assert_eq!(obj_cover_px(&oam), 64 * 64 + 6 * 8 + 32 * 32 + 16 * 16);
}

#[test]
fn touch_screen_3d_needs_stable_3d_on_the_lower_screen() {
    let mut b = bus_3d_on_touch_screen();
    assert!(!b.touch_screen_is_3d(), "nothing sampled yet");
    vblanks(&mut b, 1 + TOUCH_STABLE_FRAMES as usize);
    assert!(b.touch_screen_is_3d());
    // engine A back on the upper screen: the touch screen no longer shows the 3D world
    b.write16(A9, POWCNT1, 0x820F);
    vblanks(&mut b, 1);
    assert!(!b.touch_screen_is_3d());
    // BG0 is a plain 2D layer
    b.write16(A9, POWCNT1, 0x020F);
    b.write32(A9, DISPCNT_A, 0x0001_1100);
    vblanks(&mut b, 10);
    assert!(!b.touch_screen_is_3d());
}

#[test]
fn touch_screen_3d_ignores_screens_flipped_every_frame() {
    // Cinematics and title screens show the 3D picture on both screens by swapping them each frame.
    let mut b = bus_3d_on_touch_screen();
    for i in 0..40 {
        b.write16(A9, POWCNT1, if i % 2 == 0 { 0x020F } else { 0x820F });
        vblanks(&mut b, 1);
        assert!(!b.touch_screen_is_3d());
    }
    b.write16(A9, POWCNT1, 0x020F);
    vblanks(&mut b, 1 + TOUCH_STABLE_FRAMES as usize);
    assert!(b.touch_screen_is_3d());
}

#[test]
fn touch_screen_3d_ends_under_a_big_sprite_overlay() {
    let mut b = bus_3d_on_touch_screen();
    // gameplay HUD: a few small sprites (Menu button, hearts)
    set_obj(&mut b, 0, 0x4000 | 168, 0x8000); // shape 1 size 2 = 32x16 at (0,168)
    set_obj(&mut b, 1, 4, 0x4000 | 4); // 16x16
    vblanks(&mut b, 10);
    assert!(b.touch_obj_cover_px() < TOUCH_OVERLAY_PX);
    assert!(b.touch_screen_is_3d());
    // a menu bar / dialogue box: wide 64x32 sprites across the screen's lower half
    for i in 0..8u16 {
        set_obj(&mut b, 2 + i as u32, 0x4000 | 120, 0xC000 | (i * 32));
    }
    assert!(b.touch_obj_cover_px() >= TOUCH_OVERLAY_PX);
    assert!(
        !b.touch_screen_is_3d(),
        "no vblank needed: the overlay is read live"
    );
    // closing it restores the walk context
    for i in 0..8u32 {
        set_obj(&mut b, 2 + i, 0x0200, 0);
    }
    assert!(b.touch_screen_is_3d());
}

#[test]
fn a_banner_sized_overlay_is_told_apart_from_a_dialogue_box() {
    let mut b = bus_3d_on_touch_screen();
    vblanks(&mut b, 10);
    assert!(!b.touch_screen_is_banner(), "plain world");
    // 8 x (64x32) = 16384 px: a banner
    for i in 0..4u16 {
        set_obj(&mut b, i as u32, 0x4000 | 120, 0xC000 | (i * 64));
        set_obj(&mut b, 4 + i as u32, 0x4000 | 40, 0xC000 | (i * 64));
    }
    let px = b.touch_obj_cover_px();
    assert!((TOUCH_OVERLAY_PX..TOUCH_DIALOGUE_PX).contains(&px), "{px}");
    assert!(!b.touch_screen_is_3d() && b.touch_screen_is_banner());
    // growing to a dialogue box is no banner any more
    for i in 8..16u16 {
        set_obj(&mut b, i as u32, 0x0000 | 100, 0xC000 | ((i - 8) * 32));
    }
    assert!(b.touch_obj_cover_px() >= TOUCH_DIALOGUE_PX);
    assert!(!b.touch_screen_is_banner());
}

#[test]
fn entry_writes_fire_once_at_the_matching_entry_and_expire() {
    let regs = |r0| {
        let mut r = [0u32; 16];
        r[0] = r0;
        r
    };
    let mut b = bus();
    let e = |pc, r0, addr, until| EntryWrite {
        cpu: A9,
        pc,
        r0: Some(r0),
        addr_reg: None,
        half: false,
        addr,
        value: 0xabcd,
        until,
    };
    b.cycles = 100;
    b.entry_writes = vec![
        e(0x0200_1000, 7, 0x0200_0100, 1000),
        e(0x0200_1000, 8, 0x0200_0104, 50),
    ];
    b.run_entry_writes(A9, 0x0200_2000, &regs(7));
    assert_eq!(b.read32(A9, 0x0200_0100), 0, "other pc");
    b.run_entry_writes(A9, 0x0200_1000, &regs(9));
    assert_eq!(b.read32(A9, 0x0200_0100), 0, "other r0");
    b.run_entry_writes(A9, 0x0200_1000, &regs(7));
    assert_eq!(b.read32(A9, 0x0200_0100), 0xabcd);
    b.run_entry_writes(A9, 0x0200_1000, &regs(8));
    assert_eq!(b.read32(A9, 0x0200_0104), 0, "expired entries never fire");
    assert!(b.entry_writes.is_empty());
}

#[test]
fn queued_entry_writes_fire_oldest_first_so_the_newest_value_wins() {
    // The pad's pen queues a sample (x, y, touching, flags) per frame; the game polls every other frame, so two samples wait for
    // one entry. The newer sample must win on every field (a scrambled order mixed the old y with the new x).
    let mut r = [0u32; 16];
    r[0] = 1;
    let mut b = bus();
    b.cycles = 10;
    for frame in 0..3u32 {
        for field in 0..4u32 {
            b.entry_writes.push(EntryWrite {
                cpu: A9,
                pc: 0x0200_3000,
                r0: None,
                addr_reg: None,
                half: false,
                addr: 0x0200_0200 + 4 * field,
                value: 100 * (frame + 1) + field,
                until: 1000,
            });
        }
    }
    b.run_entry_writes(A9, 0x0200_3000, &r);
    for field in 0..4u32 {
        assert_eq!(
            b.read32(A9, 0x0200_0200 + 4 * field),
            300 + field,
            "field {field}"
        );
    }
    assert!(b.entry_writes.is_empty());
}
