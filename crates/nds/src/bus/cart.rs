//! Game card: ROM command interface (ROMCTRL/ROMCMD/ROMDATA, normal mode only) and the backup
//! chip behind AUXSPI (EEPROM / FRAM / FLASH).
//!
//! Save chip selection (`Nds::new(rom, save)`): when `save` is provided its length picks the type
//! (512 B EEPROM, 8 KB EEPROM, 32 KB FRAM, 64 KB EEPROM, 256 KB/512 KB/1 MB FLASH; other lengths
//! use the smallest chip that holds them). Without a save the default is FLASH 512 KB
//! (callers may force a type with `Nds::with_save_type`).

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveType {
    Eeprom512,
    Eeprom8K,
    Eeprom64K,
    Fram32K,
    Flash256K,
    Flash512K,
    Flash1M,
}

impl SaveType {
    pub fn size(self) -> usize {
        match self {
            SaveType::Eeprom512 => 512,
            SaveType::Eeprom8K => 8 * 1024,
            SaveType::Eeprom64K => 64 * 1024,
            SaveType::Fram32K => 32 * 1024,
            SaveType::Flash256K => 256 * 1024,
            SaveType::Flash512K => 512 * 1024,
            SaveType::Flash1M => 1024 * 1024,
        }
    }
    pub fn is_flash(self) -> bool {
        matches!(
            self,
            SaveType::Flash256K | SaveType::Flash512K | SaveType::Flash1M
        )
    }
    /// Pick a type that matches the length of an existing save file.
    pub fn from_len(len: usize) -> SaveType {
        match len {
            0 => SaveType::Flash512K,
            1..=512 => SaveType::Eeprom512,
            513..=8192 => SaveType::Eeprom8K,
            8193..=32768 => SaveType::Fram32K,
            32769..=65536 => SaveType::Eeprom64K,
            65537..=262144 => SaveType::Flash256K,
            262145..=524288 => SaveType::Flash512K,
            _ => SaveType::Flash1M,
        }
    }
    fn page_size(self) -> usize {
        match self {
            SaveType::Eeprom512 => 16,
            SaveType::Eeprom8K => 32,
            SaveType::Eeprom64K => 128,
            SaveType::Fram32K => 32 * 1024,
            _ => 256,
        }
    }
}

pub struct SaveChip {
    pub ty: SaveType,
    pub data: Vec<u8>,
    pub dirty: bool,
    wel: bool,
    in_frame: bool,
    cmd: u8,
    step: u32,
    addr: u32,
}

impl SaveChip {
    pub fn new(ty: SaveType, init: Option<&[u8]>) -> Self {
        let mut data = vec![0xFF; ty.size()];
        if let Some(s) = init {
            let n = s.len().min(data.len());
            data[..n].copy_from_slice(&s[..n]);
        }
        SaveChip {
            ty,
            data,
            dirty: false,
            wel: false,
            in_frame: false,
            cmd: 0,
            step: 0,
            addr: 0,
        }
    }

    fn addr_bytes(&self) -> u32 {
        match self.ty {
            SaveType::Eeprom512 => 1,
            SaveType::Eeprom8K | SaveType::Eeprom64K | SaveType::Fram32K => 2,
            _ => 3,
        }
    }

    /// One SPI byte. `hold` = chip select held after this byte.
    pub fn transfer(&mut self, inb: u8, hold: bool) -> u8 {
        let out;
        if !self.in_frame {
            self.in_frame = true;
            self.cmd = inb;
            self.step = 0;
            self.addr = 0;
            out = 0xFF;
            match inb {
                0x06 => self.wel = true,
                0x04 => self.wel = false,
                _ => {}
            }
        } else {
            out = self.data_byte(inb);
        }
        if !hold {
            self.in_frame = false;
            // writes complete at chip-select release
            if matches!(self.cmd, 0x02 | 0x0A | 0xD8 | 0xDB | 0xC7) {
                self.wel = false;
            }
        }
        out
    }

    fn data_byte(&mut self, inb: u8) -> u8 {
        let cmd = self.cmd;
        let ab = self.addr_bytes();
        let eeprom = !self.ty.is_flash();
        let size = self.data.len() as u32;
        match cmd {
            0x05 => {
                let wel = (self.wel as u8) << 1;
                return if self.ty == SaveType::Eeprom512 {
                    wel | 0xF0
                } else {
                    wel
                };
            }
            0x9F if !eeprom => {
                let id = [
                    0x20,
                    0x40,
                    match self.ty {
                        SaveType::Flash256K => 0x12,
                        SaveType::Flash512K => 0x13,
                        _ => 0x14,
                    },
                ];
                let i = self.step as usize;
                self.step += 1;
                return id.get(i).copied().unwrap_or(0);
            }
            0x03 | 0x0B | 0x02 | 0x0A | 0xD8 | 0xDB => {}
            _ => return 0xFF,
        }
        // address phase
        if self.step < ab {
            self.addr = (self.addr << 8) | inb as u32;
            self.step += 1;
            if self.step == ab {
                if self.ty == SaveType::Eeprom512 && cmd & 0x08 != 0 {
                    self.addr |= 0x100;
                }
                self.addr %= size;
                if self.wel {
                    match cmd {
                        0xD8 => {
                            let a = (self.addr & !0xFFFF) as usize;
                            let e = (a + 0x10000).min(self.data.len());
                            self.data[a..e].fill(0xFF);
                            self.dirty = true;
                        }
                        0xDB => {
                            let a = (self.addr & !0xFF) as usize;
                            self.data[a..a + 256].fill(0xFF);
                            self.dirty = true;
                        }
                        0x0A if self.ty.is_flash() => {
                            let a = (self.addr & !0xFF) as usize;
                            self.data[a..a + 256].fill(0xFF);
                            self.dirty = true;
                        }
                        _ => {}
                    }
                }
            }
            return 0;
        }
        if cmd == 0x0B && self.ty.is_flash() && self.step == ab {
            self.step += 1; // dummy byte
            return 0;
        }
        match cmd {
            0x03 | 0x0B => {
                let v = self.data[self.addr as usize];
                self.addr = (self.addr + 1) % size;
                v
            }
            0x02 | 0x0A if self.wel => {
                let a = self.addr as usize;
                if self.ty.is_flash() && cmd == 0x02 {
                    self.data[a] &= inb;
                } else {
                    self.data[a] = inb;
                }
                self.dirty = true;
                let ps = self.ty.page_size() as u32;
                self.addr = (self.addr & !(ps - 1)) | ((self.addr + 1) & (ps - 1));
                0
            }
            _ => 0,
        }
    }

    pub fn take_dirty(&mut self) -> Option<Vec<u8>> {
        if self.dirty {
            self.dirty = false;
            Some(self.data.clone())
        } else {
            None
        }
    }
}

pub struct Cart {
    /// Debug: log every ROM command to stderr (`cartlog 1` harness command).
    pub trace: bool,
    pub rom: Vec<u8>,
    pub auxspicnt: u16,
    pub auxspidata: u8,
    pub romctrl: u32,
    pub romcmd: [u8; 8],
    pub chip_id: u32,
    buf: Vec<u8>,
    pos: usize,
    pub save: SaveChip,
}

/// What a cart register access wants the bus to do afterwards.
#[derive(Default, Clone, Copy)]
pub struct CartEffect {
    /// Raise "game card transfer complete" IRQ (bit 19) on both CPUs that enabled... (bus decides).
    pub irq: bool,
    /// Data became ready: trigger cart-timed DMA.
    pub dma: bool,
}

impl Cart {
    pub fn new(rom: Vec<u8>, save: SaveChip) -> Self {
        let mb = (rom.len() >> 20).max(1) as u32;
        let chip_id = 0x0000_00C2 | (((mb - 1) & 0x7F) << 8);
        Cart {
            trace: false,
            rom,
            auxspicnt: 0,
            auxspidata: 0,
            romctrl: 0x2000_0000,
            romcmd: [0; 8],
            chip_id,
            buf: Vec::new(),
            pos: 0,
            save,
        }
    }

    pub fn words_left(&self) -> usize {
        (self.buf.len() - self.pos) / 4
    }

    pub fn write_auxspicnt(&mut self, v: u16, mask: u16) {
        let old = self.auxspicnt;
        let mut n = (old & !mask) | (v & mask);
        n = (n & !0x0080) | (old & 0x0080); // busy is read-only
        self.auxspicnt = n;
        if (old & 0x2000 == 0) != (n & 0x2000 == 0) {
            // mode change resets the save chip frame
            self.save.in_frame = false;
        }
    }

    pub fn write_auxspidata(&mut self, v: u8) -> CartEffect {
        let cnt = self.auxspicnt;
        if cnt & 0x8000 == 0 || cnt & 0x2000 == 0 {
            return CartEffect::default();
        }
        self.auxspidata = self.save.transfer(v, cnt & 0x40 != 0);
        CartEffect {
            irq: cnt & 0x4000 != 0,
            dma: false,
        }
    }

    pub fn write_romctrl(&mut self, v: u32, mask: u32) -> CartEffect {
        let old = self.romctrl;
        let mut n = (old & !mask) | (v & mask);
        // bit 23 (word ready) read-only; bit 31 only starts transfers
        n = (n & !(1 << 23)) | (old & (1 << 23));
        let start = n & (1 << 31) != 0 && old & (1 << 31) == 0;
        if !start {
            n = (n & !(1 << 31)) | (old & (1 << 31));
        }
        if self.auxspicnt & 0x8000 == 0 {
            self.romctrl = n;
            return CartEffect::default();
        }
        self.romctrl = n;
        if start {
            return self.start_transfer();
        }
        CartEffect::default()
    }

    fn start_transfer(&mut self) -> CartEffect {
        let blk = (self.romctrl >> 24) & 7;
        let len = match blk {
            0 => 0,
            7 => 4,
            n => 0x100usize << n,
        };
        self.buf.clear();
        self.pos = 0;
        let c = self.romcmd;
        if self.trace {
            eprintln!("cart cmd={:02x?} len={len}", c);
        }
        match c[0] {
            0xB7 => {
                let mut addr = u32::from_be_bytes([c[1], c[2], c[3], c[4]]);
                if addr < 0x8000 {
                    addr = 0x8000 + (addr & 0x1FF);
                }
                if self.trace {
                    eprintln!("cart B7 addr={addr:08x} len={len}");
                }
                let base = addr & !0xFFF;
                for i in 0..len as u32 {
                    let a = (base + ((addr + i) & 0xFFF)) as usize;
                    self.buf.push(self.rom.get(a).copied().unwrap_or(0xFF));
                }
            }
            0xB8 | 0x90 => {
                let id = self.chip_id.to_le_bytes();
                for i in 0..len {
                    self.buf.push(id[i & 3]);
                }
            }
            0x00 => {
                for i in 0..len {
                    self.buf
                        .push(self.rom.get(i & 0xFFF).copied().unwrap_or(0xFF));
                }
            }
            _ => self.buf.resize(len, 0xFF),
        }
        if len == 0 {
            self.romctrl &= !(1 << 31);
            return CartEffect {
                irq: self.auxspicnt & 0x4000 != 0,
                dma: false,
            };
        }
        self.romctrl |= 1 << 23;
        CartEffect {
            irq: false,
            dma: true,
        }
    }

    pub fn read_data(&mut self) -> (u32, CartEffect) {
        if self.pos + 4 > self.buf.len() {
            return (0xFFFF_FFFF, CartEffect::default());
        }
        let b = &self.buf[self.pos..self.pos + 4];
        let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        self.pos += 4;
        let mut eff = CartEffect::default();
        if self.pos >= self.buf.len() {
            self.romctrl &= !((1 << 23) | (1 << 31));
            eff.irq = self.auxspicnt & 0x4000 != 0;
        }
        (v, eff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xfer(c: &mut SaveChip, bytes: &[u8], reads: usize) -> Vec<u8> {
        let mut out = vec![];
        for (i, b) in bytes.iter().enumerate() {
            c.transfer(*b, i + 1 < bytes.len() + reads);
        }
        for i in 0..reads {
            out.push(c.transfer(0, i + 1 < reads));
        }
        out
    }

    #[test]
    fn eeprom512_write_read_a8() {
        let mut c = SaveChip::new(SaveType::Eeprom512, None);
        xfer(&mut c, &[0x06], 0);
        // write with A8 set (cmd bit 3): address 0x105
        xfer(&mut c, &[0x0A, 0x05, 0xAA, 0xBB], 0);
        assert_eq!(c.data[0x105], 0xAA);
        assert_eq!(c.data[0x106], 0xBB);
        assert!(c.dirty);
        let r = xfer(&mut c, &[0x0B, 0x05], 2);
        assert_eq!(r, vec![0xAA, 0xBB]);
        // write without WREN does nothing
        xfer(&mut c, &[0x02, 0x00, 0x11], 0);
        assert_eq!(c.data[0], 0xFF);
    }

    #[test]
    fn eeprom_page_wrap_and_status() {
        let mut c = SaveChip::new(SaveType::Eeprom8K, None);
        xfer(&mut c, &[0x06], 0);
        let mut w = vec![0x02, 0x00, 0x1E];
        w.extend_from_slice(&[1, 2, 3, 4]);
        xfer(&mut c, &w, 0);
        // page is 32 bytes: 0x1E,0x1F then wrap to 0x00,0x01
        assert_eq!(
            (c.data[0x1E], c.data[0x1F], c.data[0], c.data[1]),
            (1, 2, 3, 4)
        );
        assert_eq!(xfer(&mut c, &[0x05], 1), vec![0x00]); // WEL cleared after write
    }

    #[test]
    fn flash_erase_program_id() {
        let mut c = SaveChip::new(SaveType::Flash512K, None);
        assert_eq!(xfer(&mut c, &[0x9F], 3), vec![0x20, 0x40, 0x13]);
        xfer(&mut c, &[0x06], 0);
        xfer(&mut c, &[0x0A, 0x01, 0x00, 0x00, 0x12, 0x34], 0);
        assert_eq!(
            xfer(&mut c, &[0x03, 0x01, 0x00, 0x00], 3),
            vec![0x12, 0x34, 0xFF]
        );
        // PP can only clear bits
        xfer(&mut c, &[0x06], 0);
        xfer(&mut c, &[0x02, 0x01, 0x00, 0x00, 0x0F], 0);
        assert_eq!(c.data[0x10000], 0x02);
        // sector erase
        xfer(&mut c, &[0x06], 0);
        xfer(&mut c, &[0xD8, 0x01, 0x00, 0x00], 0);
        assert_eq!(c.data[0x10000], 0xFF);
        assert_eq!(c.take_dirty().map(|d| d.len()), Some(512 * 1024));
        assert!(c.take_dirty().is_none());
    }

    #[test]
    fn rom_read_b7_wraps_page_and_remaps_secure_area() {
        let mut rom = vec![0u8; 0x10000];
        for (i, b) in rom.iter_mut().enumerate() {
            *b = (i >> 8) as u8 ^ i as u8;
        }
        let mut cart = Cart::new(rom.clone(), SaveChip::new(SaveType::Flash512K, None));
        cart.auxspicnt = 0x8000;
        cart.romcmd = [0xB7, 0, 0, 0x9F, 0x80, 0, 0, 0];
        let eff = cart.write_romctrl((1 << 31) | (1 << 24), !0); // 0x200 bytes
        assert!(eff.dma);
        assert_eq!(cart.words_left(), 0x80);
        let (w, _) = cart.read_data();
        // starts at 0x9F80 (within 4K block 0x9000), 0x80 bytes then wraps to 0x9000
        assert_eq!(w.to_le_bytes()[0], rom[0x9F80]);
        for _ in 0..0x1F {
            cart.read_data();
        }
        let (w, _) = cart.read_data(); // byte offset 0x80 -> wrapped to 0x9000
        assert_eq!(w.to_le_bytes()[0], rom[0x9000]);
        for _ in 0..0x5F {
            cart.read_data();
        }
        assert_eq!(cart.romctrl & (1 << 31), 0);
        assert_eq!(cart.romctrl & (1 << 23), 0);
        // chip id command
        cart.romcmd = [0xB8, 0, 0, 0, 0, 0, 0, 0];
        cart.write_romctrl((1 << 31) | (7 << 24), !0);
        assert_eq!(cart.read_data().0, cart.chip_id);
    }
}
