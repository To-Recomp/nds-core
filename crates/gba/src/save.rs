//! Cartridge backup memory: SRAM (32 KiB) and serial EEPROM (512 B / 8 KiB, accessed through DMA3).
//! The chip type is read from the library marker string the GBA SDK links into the ROM
//! (`SRAM_V`, `EEPROM_V`, `FLASH_V`...). Flash chips are not implemented (no consumer yet); they fall back to SRAM.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveType {
    None,
    Sram,
    Eeprom,
}

pub fn detect(rom: &[u8]) -> SaveType {
    let has = |needle: &[u8]| rom.windows(needle.len()).any(|w| w == needle);
    if has(b"EEPROM_V") {
        SaveType::Eeprom
    } else if has(b"SRAM_V")
        || has(b"SRAM_F_V")
        || has(b"FLASH_V")
        || has(b"FLASH512_V")
        || has(b"FLASH1M_V")
    {
        SaveType::Sram
    } else {
        SaveType::None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Collecting the request: 2 command bits (`11` read, `10` write), then the address.
    Request,
    /// Write request: collecting 64 data bits.
    WriteData,
    /// Write request: waiting for the stop bit.
    WriteStop,
    /// Read request: waiting for the stop bit.
    ReadStop,
    /// Read: 4 dummy bits then 64 data bits.
    Reading,
}

#[derive(Clone)]
pub struct Eeprom {
    pub data: Vec<u8>,
    /// Address width in bits: 6 (512 B) or 14 (8 KiB); 0 until the first DMA tells.
    addr_bits: u32,
    phase: Phase,
    bits: u64,
    nbits: u32,
    write: bool,
    addr: usize,
    out: u64,
    out_pos: u32,
    pub dirty: bool,
}

impl Phase {
    fn code(self) -> u8 {
        match self {
            Phase::Request => 0,
            Phase::WriteData => 1,
            Phase::WriteStop => 2,
            Phase::ReadStop => 3,
            Phase::Reading => 4,
        }
    }
    fn from_code(c: u8) -> Phase {
        match c {
            1 => Phase::WriteData,
            2 => Phase::WriteStop,
            3 => Phase::ReadStop,
            4 => Phase::Reading,
            _ => Phase::Request,
        }
    }
}

impl Eeprom {
    /// Every field, in order, for save states (see `nds_state`).
    pub fn state(&mut self, s: &mut dyn nds_state::Stream) {
        let Eeprom {
            data,
            addr_bits,
            phase,
            bits,
            nbits,
            write,
            addr,
            out,
            out_pos,
            dirty,
        } = self;
        s.u8_vec(data);
        s.u32(addr_bits);
        let mut p = phase.code();
        s.u8(&mut p);
        *phase = Phase::from_code(p);
        s.u64(bits);
        s.u32(nbits);
        s.bool(write);
        s.usize(addr);
        s.u64(out);
        s.u32(out_pos);
        s.bool(dirty);
    }

    pub fn new(save: Option<Vec<u8>>) -> Self {
        let (data, bits) = match save {
            Some(s) if s.len() == 512 => (s, 6),
            Some(s) if s.len() == 8192 => (s, 14),
            _ => (vec![0xFF; 8192], 0),
        };
        Eeprom {
            data,
            addr_bits: bits,
            phase: Phase::Request,
            bits: 0,
            nbits: 0,
            write: false,
            addr: 0,
            out: 0,
            out_pos: 0,
            dirty: false,
        }
    }

    /// DMA3 told us how many halfwords it moves to/from the chip: 9/73 and 3+... request lengths fix the address width.
    pub fn dma_hint(&mut self, count: u32) {
        if self.addr_bits == 0 {
            match count {
                9 | 73 => self.addr_bits = 6,
                17 | 81 => self.addr_bits = 14,
                _ => {}
            }
            if self.addr_bits == 6 {
                self.data.truncate(512);
            }
        }
    }

    /// Size of the save in bytes once known (else the larger default).
    pub fn size(&self) -> usize {
        if self.addr_bits == 6 {
            512
        } else {
            8192
        }
    }

    pub fn write_bit(&mut self, bit: u32) {
        let bit = (bit & 1) as u64;
        match self.phase {
            Phase::Request => {
                self.bits = (self.bits << 1) | bit;
                self.nbits += 1;
                if self.nbits == 2 {
                    self.write = self.bits == 0b10;
                    if !self.write && self.bits != 0b11 {
                        self.reset();
                    }
                } else if self.nbits > 2 && self.addr_bits != 0 && self.nbits == 2 + self.addr_bits
                {
                    self.addr = ((self.bits & ((1 << self.addr_bits) - 1)) as usize) * 8;
                    self.bits = 0;
                    self.nbits = 0;
                    self.phase = if self.write {
                        Phase::WriteData
                    } else {
                        Phase::ReadStop
                    };
                }
            }
            Phase::WriteData => {
                self.bits = (self.bits << 1) | bit;
                self.nbits += 1;
                if self.nbits == 64 {
                    let v = self.bits.to_be_bytes();
                    if self.addr + 8 <= self.data.len() {
                        self.data[self.addr..self.addr + 8].copy_from_slice(&v);
                        self.dirty = true;
                    }
                    self.phase = Phase::WriteStop;
                }
            }
            Phase::WriteStop => self.reset(),
            Phase::ReadStop => {
                self.out = if self.addr + 8 <= self.data.len() {
                    u64::from_be_bytes(self.data[self.addr..self.addr + 8].try_into().unwrap())
                } else {
                    !0
                };
                self.out_pos = 0;
                self.phase = Phase::Reading;
            }
            Phase::Reading => {}
        }
    }

    pub fn read_bit(&mut self) -> u32 {
        match self.phase {
            Phase::Reading => {
                let p = self.out_pos;
                self.out_pos += 1;
                let b = if p < 4 {
                    0
                } else {
                    ((self.out >> (63 - (p - 4))) & 1) as u32
                };
                if self.out_pos == 68 {
                    self.reset();
                }
                b
            }
            // Ready flag after a write.
            _ => 1,
        }
    }

    fn reset(&mut self) {
        self.phase = Phase::Request;
        self.bits = 0;
        self.nbits = 0;
    }
}

/// The 14-bit address (8 KiB chip) must be known before the address bits can be split; while unknown the
/// request length of the DMA that carries it decides (`dma_hint`), which always runs before the first bit is written.
#[cfg(test)]
mod tests {
    use super::*;

    fn send(e: &mut Eeprom, bits: &[u32]) {
        for &b in bits {
            e.write_bit(b);
        }
    }
    fn addr_bits(a: u32, n: u32) -> Vec<u32> {
        (0..n).rev().map(|i| (a >> i) & 1).collect()
    }

    #[test]
    fn write_then_read_8k() {
        let mut e = Eeprom::new(None);
        e.dma_hint(81);
        let mut w = vec![1, 0];
        w.extend(addr_bits(5, 14));
        w.extend((0..64).map(|i| ((0x0123456789ABCDEFu64 >> (63 - i)) & 1) as u32));
        w.push(0);
        send(&mut e, &w);
        assert_eq!(
            &e.data[40..48],
            &[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]
        );
        assert_eq!(e.read_bit(), 1, "ready after write");

        e.dma_hint(17);
        let mut r = vec![1, 1];
        r.extend(addr_bits(5, 14));
        r.push(0);
        send(&mut e, &r);
        let bits: Vec<u32> = (0..68).map(|_| e.read_bit()).collect();
        assert!(bits[..4].iter().all(|&b| b == 0));
        let v = bits[4..].iter().fold(0u64, |a, &b| (a << 1) | b as u64);
        assert_eq!(v, 0x0123456789ABCDEF);
    }

    #[test]
    fn six_bit_chip_is_512_bytes() {
        let mut e = Eeprom::new(None);
        e.dma_hint(9);
        assert_eq!(e.size(), 512);
        let mut w = vec![1, 0];
        w.extend(addr_bits(63, 6));
        w.extend([0u32; 64]);
        w.push(0);
        send(&mut e, &w);
        assert_eq!(&e.data[504..512], &[0; 8]);
        assert!(e.dirty);
    }

    /// Hardware: read request = `11`, write request = `10`. A read must never modify the chip.
    #[test]
    fn read_request_prefix_is_11_and_leaves_the_data_alone() {
        let mut e = Eeprom::new(None);
        e.dma_hint(17);
        let mut r = vec![1, 1];
        r.extend(addr_bits(0, 14));
        r.push(0);
        send(&mut e, &r);
        assert!(!e.dirty);
        let bits: Vec<u32> = (0..68).map(|_| e.read_bit()).collect();
        assert!(
            bits[4..].iter().all(|&b| b == 1),
            "an erased chip reads back all ones"
        );
    }

    /// The first DMA that carries a request fixes the address width for good (4 Kbit: 9/73, 64 Kbit: 17/81).
    #[test]
    fn first_request_length_fixes_the_chip_size() {
        let mut e = Eeprom::new(None);
        assert_eq!(e.size(), 8192);
        e.dma_hint(68);
        e.dma_hint(9);
        e.dma_hint(81);
        assert_eq!(e.size(), 512);
        let mut big = Eeprom::new(None);
        big.dma_hint(81);
        big.dma_hint(9);
        assert_eq!(big.size(), 8192);
    }
}
