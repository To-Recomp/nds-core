//! Direct-boot loader: what the BIOS + firmware boot code would leave behind.

use super::spi::user_settings_block;
use super::*;

pub struct BootInfo {
    pub arm9_entry: u32,
    pub arm7_entry: u32,
}

fn rd32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4)
        .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

impl Bus {
    fn load_ram(&mut self, cpu: CpuId, addr: u32, data: &[u8]) {
        for (i, b) in data.iter().enumerate() {
            self.write_sz(cpu, addr.wrapping_add(i as u32), *b as u32, 1, false);
        }
    }

    fn poke_main(&mut self, addr: u32, bytes: &[u8]) {
        let a = (addr & 0x3F_FFFF) as usize;
        self.main[a..a + bytes.len()].copy_from_slice(bytes);
    }

    /// Copy binaries + header, synthesize BIOS/firmware-provided memory, configure TCMs.
    pub fn direct_boot(&mut self) -> BootInfo {
        let rom = std::mem::take(&mut self.cart.rom);
        let (a9_off, a9_entry, a9_ram, a9_size) = (
            rd32(&rom, 0x20),
            rd32(&rom, 0x24),
            rd32(&rom, 0x28),
            rd32(&rom, 0x2C),
        );
        let (a7_off, a7_entry, a7_ram, a7_size) = (
            rd32(&rom, 0x30),
            rd32(&rom, 0x34),
            rd32(&rom, 0x38),
            rd32(&rom, 0x3C),
        );
        let slice = |off: u32, size: u32| -> &[u8] {
            let s = (off as usize).min(rom.len());
            let e = (off as usize + size as usize).min(rom.len());
            &rom[s..e]
        };
        // The ARM9 secure area (first 0x4000 bytes of the binary) is stored decrypted/ignored: the
        // binary is simply copied to its RAM address.
        let a9 = slice(a9_off, a9_size).to_vec();
        let a7 = slice(a7_off, a7_size).to_vec();
        let header: Vec<u8> = rom[..0x170.min(rom.len())].to_vec();
        self.cart.rom = rom;
        self.load_ram(CpuId::Arm9, a9_ram, &a9);
        self.load_ram(CpuId::Arm7, a7_ram, &a7);

        self.poke_main(0x027F_FE00, &header);
        // chip id, header/secure-area CRCs, boot indicator, user settings
        let id = self.cart.chip_id.to_le_bytes();
        for base in [0x027F_F800u32, 0x027F_F804, 0x027F_FC00, 0x027F_FC04] {
            self.poke_main(base, &id);
        }
        let hcrc = header.get(0x15E..0x160).map_or([0, 0], |s| [s[0], s[1]]);
        let scrc = header.get(0x6C..0x6E).map_or([0, 0], |s| [s[0], s[1]]);
        for base in [0x027F_F808u32, 0x027F_FC08] {
            self.poke_main(base, &hcrc);
            self.poke_main(base + 2, &scrc);
        }
        self.poke_main(0x027F_FC10, &[0x01, 0x00]); // secure-area CRC ok
        self.poke_main(0x027F_FC40, &1u16.to_le_bytes()); // boot indicator: normal boot
        let us = user_settings_block();
        self.poke_main(0x027F_FC80, &us[..0x70]);

        self.wramcnt = 3;
        self.postflg = [1, 1];
        self.set_itcm(true, 0x0200_0000);
        self.set_dtcm(true, 0x0080_0000, 0x4000);
        BootInfo {
            arm9_entry: a9_entry,
            arm7_entry: a7_entry,
        }
    }
}

/// Stack pointers the BIOS leaves behind: (sys, irq, svc).
pub const ARM9_SP: (u32, u32, u32) = (0x0080_3EC0, 0x0080_3FA0, 0x0080_3FC0);
pub const ARM7_SP: (u32, u32, u32) = (0x0380_FF00, 0x0380_FFB0, 0x0380_FFDC);
