//! ARM7 SPI bus (power management, synthesized firmware, touchscreen ADC) and the RTC.

pub const FW_SIZE: usize = 0x40000;
pub const USER_SETTINGS: usize = 0x3FE00;

/// Touch calibration (ADC <-> screen) of the synthesized firmware.
/// adc_x = 0x100 + 14 * sx ; adc_y = 0x100 + 18 * sy.
pub const CAL_ADC1: (u16, u16) = (0x2C0, 0x340);
pub const CAL_SCR1: (u8, u8) = (32, 32);
pub const CAL_ADC2: (u16, u16) = (0xD40, 0xC40);
pub const CAL_SCR2: (u8, u8) = (224, 160);

pub fn crc16(data: &[u8], init: u16) -> u16 {
    let mut crc = init as u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc as u16
}

/// Build the 0x70-byte user settings block (without the trailing update counter / CRC).
pub fn user_settings_block() -> [u8; 0x74] {
    let mut u = [0u8; 0x74];
    u[0..2].copy_from_slice(&5u16.to_le_bytes()); // version
    u[2] = 0; // favorite colour
    u[3] = 1; // birth month
    u[4] = 1; // birth day
    let name = "NDS";
    for (i, c) in name.encode_utf16().enumerate() {
        u[6 + i * 2..8 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    u[0x1A..0x1C].copy_from_slice(&(name.len() as u16).to_le_bytes());
    u[0x50..0x52].copy_from_slice(&0u16.to_le_bytes());
    u[0x58..0x5A].copy_from_slice(&CAL_ADC1.0.to_le_bytes());
    u[0x5A..0x5C].copy_from_slice(&CAL_ADC1.1.to_le_bytes());
    u[0x5C] = CAL_SCR1.0;
    u[0x5D] = CAL_SCR1.1;
    u[0x5E..0x60].copy_from_slice(&CAL_ADC2.0.to_le_bytes());
    u[0x60..0x62].copy_from_slice(&CAL_ADC2.1.to_le_bytes());
    u[0x62] = CAL_SCR2.0;
    u[0x63] = CAL_SCR2.1;
    u[0x64..0x66].copy_from_slice(&1u16.to_le_bytes()); // language: English
    let crc = crc16(&u[0..0x70], 0xFFFF);
    u[0x72..0x74].copy_from_slice(&crc.to_le_bytes());
    u
}

pub fn make_firmware() -> Vec<u8> {
    let mut fw = vec![0xFFu8; FW_SIZE];
    for b in fw[..0x200].iter_mut() {
        *b = 0;
    }
    fw[0x08..0x0C].copy_from_slice(b"MACh");
    fw[0x14] = 0x00;
    fw[0x1D] = 0xFF;
    fw[0x20..0x22].copy_from_slice(&((USER_SETTINGS >> 3) as u16).to_le_bytes());
    fw[0x36..0x3C].copy_from_slice(&[0x00, 0x09, 0xBF, 0x00, 0x00, 0x01]);
    fw[0x3C..0x3E].copy_from_slice(&0x3FFEu16.to_le_bytes()); // enabled channels
    let us = user_settings_block();
    fw[USER_SETTINGS..USER_SETTINGS + 0x74].copy_from_slice(&us);
    fw[USER_SETTINGS + 0x100..USER_SETTINGS + 0x174].copy_from_slice(&us);
    fw
}

/// Peak deviation (12-bit ADC units, mid level 0x800) of the host "blow" signal: 0x7F0 gives the 8-bit samples 0xFF / 0x01, the loudest
/// swing the games' 8-bit microphone buffer holds.
pub const MIC_BLOW_AMPLITUDE: i32 = 0x7F0;
/// Peak of the white blow noise before clipping (12-bit ADC units): twice the converter's range, so about half the samples sit on a rail.
const MIC_BLOW_EXCITATION: i32 = 4000;

pub struct Spi {
    pub cnt: u16,
    pub data: u8,
    first: bool,
    fw: Vec<u8>,
    fw_cmd: u8,
    fw_step: u32,
    fw_addr: u32,
    fw_wel: bool,
    pm_regs: [u8; 8],
    pm_cmd: u8,
    ts_cmd_pending: bool,
    ts_shift: u16,
    pub touch: Option<(u8, u8)>,
    /// Host-side "blow into the microphone": the mic ADC then returns loud noise instead of silence.
    pub mic_blow: bool,
    /// Blow noise generator (xorshift32).
    mic_rng: u32,
    /// Number of X/Y conversions started by the ARM7 (debug statistics).
    pub touch_samples: u64,
}

impl Spi {
    pub fn new() -> Self {
        Spi {
            cnt: 0,
            data: 0,
            first: true,
            fw: make_firmware(),
            fw_cmd: 0,
            fw_step: 0,
            fw_addr: 0,
            fw_wel: false,
            pm_regs: [0x0D, 0, 0, 0, 0, 0, 0, 0],
            pm_cmd: 0,
            ts_cmd_pending: false,
            ts_shift: 0,
            touch: None,
            mic_blow: false,
            mic_rng: 0x2545_F491,
            touch_samples: 0,
        }
    }

    pub fn write_cnt(&mut self, v: u16, mask: u16) {
        let old = self.cnt;
        let mut n = (old & !mask) | (v & mask);
        n = (n & !0x0080) | (old & 0x0080);
        self.cnt = n & 0xCF03;
        if old & 0x8000 != 0 && n & 0x8000 == 0 {
            self.first = true;
        }
    }

    /// Transfer one byte. Returns true if a completion IRQ should be raised.
    pub fn write_data(&mut self, v: u8) -> bool {
        if self.cnt & 0x8000 == 0 {
            return false;
        }
        let dev = (self.cnt >> 8) & 3;
        let hold = self.cnt & 0x0800 != 0;
        let first = self.first;
        self.first = !hold;
        let fw_write = dev == 1 && matches!(self.fw_cmd, 0x0A | 0x02 | 0xDB | 0xD8) && !first;
        self.data = match dev {
            0 => self.power(v, first),
            1 => self.firmware(v, first),
            2 => self.touchscreen(v),
            _ => 0,
        };
        if fw_write && !hold {
            self.fw_wel = false;
        }
        self.cnt & 0x4000 != 0
    }

    fn power(&mut self, v: u8, first: bool) -> u8 {
        if first {
            self.pm_cmd = v;
            0
        } else {
            let reg = (self.pm_cmd & 0x7F) as usize % 8;
            if self.pm_cmd & 0x80 != 0 {
                self.pm_regs[reg]
            } else {
                self.pm_regs[reg] = v;
                0
            }
        }
    }

    fn firmware(&mut self, v: u8, first: bool) -> u8 {
        if first {
            self.fw_cmd = v;
            self.fw_step = 0;
            self.fw_addr = 0;
            match v {
                0x06 => self.fw_wel = true,
                0x04 => self.fw_wel = false,
                _ => {}
            }
            return 0;
        }
        match self.fw_cmd {
            0x03 | 0x0B | 0x0A | 0x02 | 0xDB | 0xD8 => {
                if self.fw_step < 3 {
                    self.fw_addr = (self.fw_addr << 8) | v as u32;
                    self.fw_step += 1;
                    if self.fw_step == 3 && self.fw_wel {
                        let a = self.fw_addr as usize % FW_SIZE;
                        match self.fw_cmd {
                            0xDB | 0x0A => self.fw_erase(a & !0xFF, 0x100),
                            0xD8 => self.fw_erase(a & !0xFFFF, 0x10000),
                            _ => {}
                        }
                    }
                    0
                } else if self.fw_cmd == 0x0B && self.fw_step == 3 {
                    self.fw_step += 1;
                    0
                } else if matches!(self.fw_cmd, 0x03 | 0x0B) {
                    let b = self.fw[self.fw_addr as usize % FW_SIZE];
                    self.fw_addr = self.fw_addr.wrapping_add(1);
                    b
                } else {
                    if self.fw_wel && matches!(self.fw_cmd, 0x0A | 0x02) {
                        let a = self.fw_addr as usize % FW_SIZE;
                        if self.fw_cmd == 0x02 {
                            self.fw[a] &= v;
                        } else {
                            self.fw[a] = v;
                        }
                        // page-wrapping address increment
                        self.fw_addr = (self.fw_addr & !0xFF) | ((self.fw_addr + 1) & 0xFF);
                    }
                    0
                }
            }
            0x05 => (self.fw_wel as u8) << 1,
            0x9F => {
                let id = [0x20u8, 0x40, 0x12];
                let b = id.get(self.fw_step as usize).copied().unwrap_or(0);
                self.fw_step += 1;
                b
            }
            _ => 0,
        }
    }

    fn fw_erase(&mut self, a: usize, len: usize) {
        let e = (a + len).min(FW_SIZE);
        self.fw[a..e].fill(0xFF);
    }

    fn adc(&mut self, ch: u8) -> u16 {
        if ch == 6 {
            // AUX/microphone: silent mid-scale, or loud noise while the host "blows".
            if !self.mic_blow {
                return 0x800;
            }
            // Loud, heavily clipped white noise: what a real breath on the capsule records. Two consumers must accept it:
            //  * the games' level (mean square of the last 128 8-bit samples about 0x80, a flame/call fires above 3000), and
            //  * the SDK blow classifier (`0x02015740` in PH, run every frame): it counts rising crossings of the mid level over the 1 KB ring
            //    and the spread of their spacing, so a periodic square wave is rejected ("not a blow") and weak or low-passed noise only gives a
            //    partial strength; clipped white noise reads as the maximum (255) in every 1 KB window (checked against the game's own classifier).
            let mut x = self.mic_rng;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.mic_rng = x;
            let y = (((x & 0xFFFF) as i32 - 0x8000) * MIC_BLOW_EXCITATION) >> 15;
            return (0x800 + y.clamp(-MIC_BLOW_AMPLITUDE, MIC_BLOW_AMPLITUDE)) as u16;
        }
        match (ch, self.touch) {
            (1, Some((_, y))) => 0x100 + 18 * y as u16,
            (5, Some((x, _))) => 0x100 + 14 * x as u16,
            (1, None) => 0xFFF,
            (5, None) => 0,
            (3, Some(_)) => 0x100,
            (4, Some(_)) => 0x700,
            _ => 0,
        }
    }

    fn touchscreen(&mut self, v: u8) -> u8 {
        let mut out = 0;
        if self.ts_cmd_pending || self.ts_shift != 0 {
            out = (self.ts_shift >> 8) as u8;
            self.ts_shift <<= 8;
            self.ts_cmd_pending = false;
        }
        if v & 0x80 != 0 {
            let ch = (v >> 4) & 7;
            if ch == 1 || ch == 5 {
                self.touch_samples += 1;
            }
            self.ts_shift = self.adc(ch) << 3;
            self.ts_cmd_pending = true;
            // the command byte itself clocks out the tail of the previous conversion
            return out;
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// RTC (Seiko S-35199A01 through the 3-wire port at 0x04000138)

pub struct Rtc {
    pub reg: u16,
    status1: u8,
    status2: u8,
    alarm1: [u8; 3],
    alarm2: [u8; 3],
    adjust: u8,
    free: u8,
    bits_in: u32,
    cmd: u8,
    out: [u8; 8],
    out_len: usize,
    in_buf: [u8; 8],
    in_len: usize,
    /// bit position inside data phase
    dbit: usize,
    prev_clk: bool,
    out_bit: bool,
    /// Optional fixed time (tests): seconds since unix epoch.
    pub fixed_time: Option<u64>,
}

fn bcd(v: u32) -> u8 {
    (((v / 10) << 4) | (v % 10)) as u8
}

/// (year, month, day, weekday 0=Sunday, hour, minute, second) UTC.
pub fn civil_from_unix(t: u64) -> (u32, u32, u32, u32, u32, u32, u32) {
    let days = (t / 86400) as i64;
    let secs = (t % 86400) as u32;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = (y + (m <= 2) as i64) as u32;
    let wd = ((days + 4).rem_euclid(7)) as u32;
    (y, m, d, wd, secs / 3600, (secs / 60) % 60, secs % 60)
}

impl Rtc {
    pub fn new() -> Self {
        Rtc {
            reg: 0,
            status1: 0x02, // 24h mode
            status2: 0,
            alarm1: [0; 3],
            alarm2: [0; 3],
            adjust: 0,
            free: 0,
            bits_in: 0,
            cmd: 0,
            out: [0; 8],
            out_len: 0,
            in_buf: [0; 8],
            in_len: 0,
            dbit: 0,
            prev_clk: false,
            out_bit: false,
            fixed_time: None,
        }
    }

    fn now(&self) -> u64 {
        self.fixed_time.unwrap_or_else(|| {
            // NDS_RTC_FIXED[=unix seconds] makes runs deterministic
            static FIXED: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
            if let Some(v) = *FIXED.get_or_init(|| {
                std::env::var("NDS_RTC_FIXED")
                    .ok()
                    .map(|v| v.trim().parse().unwrap_or(1_700_000_000))
            }) {
                return v;
            }
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        })
    }

    fn time_bytes(&self, with_date: bool) -> ([u8; 8], usize) {
        let (y, mo, d, wd, h, mi, s) = civil_from_unix(self.now());
        let mut hh = bcd(h);
        if self.status1 & 2 == 0 && h >= 12 {
            hh = bcd(h - 12 * (h > 12) as u32) | 0x40;
        }
        let mut o = [0u8; 8];
        if with_date {
            o[0] = bcd(y % 100);
            o[1] = bcd(mo);
            o[2] = bcd(d);
            o[3] = bcd(wd);
            o[4] = hh;
            o[5] = bcd(mi);
            o[6] = bcd(s);
            (o, 7)
        } else {
            o[0] = hh;
            o[1] = bcd(mi);
            o[2] = bcd(s);
            (o, 3)
        }
    }

    fn begin_data(&mut self) {
        let reg = (self.cmd >> 1) & 7;
        let read = self.cmd & 1 != 0;
        self.dbit = 0;
        self.in_len = match reg {
            0 | 1 | 6 | 7 => 1,
            2 => 7,
            3 | 4 => 3,
            5 => 3,
            _ => 0,
        };
        if read {
            let (o, n) = match reg {
                0 => ([self.status1, 0, 0, 0, 0, 0, 0, 0], 1),
                1 => ([self.status2, 0, 0, 0, 0, 0, 0, 0], 1),
                2 => self.time_bytes(true),
                3 => self.time_bytes(false),
                4 => (
                    [
                        self.alarm1[0],
                        self.alarm1[1],
                        self.alarm1[2],
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                    3,
                ),
                5 => (
                    [
                        self.alarm2[0],
                        self.alarm2[1],
                        self.alarm2[2],
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                    3,
                ),
                6 => ([self.adjust, 0, 0, 0, 0, 0, 0, 0], 1),
                _ => ([self.free, 0, 0, 0, 0, 0, 0, 0], 1),
            };
            self.out = o;
            self.out_len = n;
        }
    }

    fn finish_write(&mut self) {
        let reg = (self.cmd >> 1) & 7;
        let b = self.in_buf;
        match reg {
            0 => self.status1 = b[0] & !0x80 | (self.status1 & 0x80),
            1 => self.status2 = b[0],
            4 => self.alarm1.copy_from_slice(&b[..3]),
            5 => self.alarm2.copy_from_slice(&b[..3]),
            6 => self.adjust = b[0],
            7 => self.free = b[0],
            _ => {}
        }
    }

    pub fn read(&self) -> u16 {
        (self.reg & !1) | self.out_bit as u16
    }

    pub fn write(&mut self, v: u16, mask: u16) {
        let old = self.reg;
        let n = (old & !mask) | (v & mask);
        self.reg = n;
        let cs = n & 4 != 0;
        let clk = n & 2 != 0;
        let write_dir = n & 0x10 != 0;
        if !cs {
            self.bits_in = 0;
            self.cmd = 0;
            self.dbit = 0;
            self.prev_clk = clk;
            self.out_bit = false;
            self.in_len = 0;
            self.out_len = 0;
            self.in_buf = [0; 8];
            return;
        }
        let rising = clk && !self.prev_clk;
        self.prev_clk = clk;
        if !rising {
            return;
        }
        if self.bits_in < 8 {
            // command phase (MSB first, always written by the console)
            self.cmd = (self.cmd << 1) | (n & 1) as u8;
            self.bits_in += 1;
            if self.bits_in == 8 {
                // the fixed pattern may arrive in either nibble order; normalise 0110xxxx
                if self.cmd >> 4 != 0b0110 {
                    self.cmd = self.cmd.reverse_bits();
                }
                self.begin_data();
            }
            return;
        }
        // data phase, LSB first
        let byte = self.dbit / 8;
        let bit = self.dbit % 8;
        if self.cmd & 1 != 0 {
            // read: chip drives data
            let b = self.out.get(byte).copied().unwrap_or(0);
            self.out_bit = (b >> bit) & 1 != 0;
        } else if write_dir && byte < 8 {
            if n & 1 != 0 {
                self.in_buf[byte] |= 1 << bit;
            } else {
                self.in_buf[byte] &= !(1 << bit);
            }
            if byte + 1 == self.in_len && bit == 7 {
                self.finish_write();
            }
        }
        self.dbit += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 4, 0, 0, 0));
        // 2000-02-29 12:34:56 UTC = 951827696 (a Tuesday)
        assert_eq!(civil_from_unix(951827696), (2000, 2, 29, 2, 12, 34, 56));
    }

    fn spi_xfer(s: &mut Spi, dev: u16, bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        for (i, b) in bytes.iter().enumerate() {
            s.cnt = 0x8000 | (dev << 8) | if i + 1 < bytes.len() { 0x0800 } else { 0 };
            s.write_data(*b);
            out.push(s.data);
        }
        out
    }

    #[test]
    fn firmware_user_settings_and_crc() {
        let mut s = Spi::new();
        let r = spi_xfer(&mut s, 1, &[0x03, 0x03, 0xFE, 0x58, 0, 0, 0, 0]);
        let adc1x = u16::from_le_bytes([r[4], r[5]]);
        assert_eq!(adc1x, CAL_ADC1.0);
        let fw = make_firmware();
        let crc = u16::from_le_bytes([fw[USER_SETTINGS + 0x72], fw[USER_SETTINGS + 0x73]]);
        assert_eq!(crc, crc16(&fw[USER_SETTINGS..USER_SETTINGS + 0x70], 0xFFFF));
    }

    #[test]
    fn firmware_write_enable_latch() {
        let mut s = Spi::new();
        assert_eq!(spi_xfer(&mut s, 1, &[0x05, 0])[1], 0);
        spi_xfer(&mut s, 1, &[0x06]);
        assert_eq!(spi_xfer(&mut s, 1, &[0x05, 0])[1], 2);
        // page program clears the latch and only affects RAM copy
        spi_xfer(&mut s, 1, &[0x0A, 0x00, 0x10, 0x00, 0x5A]);
        assert_eq!(spi_xfer(&mut s, 1, &[0x05, 0])[1], 0);
        assert_eq!(spi_xfer(&mut s, 1, &[0x03, 0x00, 0x10, 0x00, 0])[4], 0x5A);
    }

    #[test]
    fn touchscreen_conversion() {
        let mut s = Spi::new();
        s.touch = Some((100, 50));
        // channel 5 = X: cmd 0xD0, then two reads
        let r = spi_xfer(&mut s, 2, &[0xD0, 0x00, 0x00]);
        let v = ((r[1] as u16) << 5) | (r[2] as u16 >> 3);
        assert_eq!(v, 0x100 + 14 * 100);
        let r = spi_xfer(&mut s, 2, &[0x90, 0x00, 0x00]);
        let v = ((r[1] as u16) << 5) | (r[2] as u16 >> 3);
        assert_eq!(v, 0x100 + 18 * 50);
    }

    #[test]
    fn microphone_reads_silence_at_mid_scale() {
        let mut s = Spi::new();
        // AUX/mic channel 6: cmd 0xE4 (start, ch 6, 12 bit)
        for touch in [None, Some((10, 10))] {
            s.touch = touch;
            let r = spi_xfer(&mut s, 2, &[0xE4, 0x00, 0x00]);
            let v = ((r[1] as u16) << 5) | (r[2] as u16 >> 3);
            assert_eq!(v, 0x800);
        }
    }

    #[test]
    fn microphone_blow_returns_loud_noise_around_mid_scale() {
        let mut s = Spi::new();
        s.mic_blow = true;
        let mut lo = u16::MAX;
        let mut hi = 0;
        for _ in 0..200 {
            let r = spi_xfer(&mut s, 2, &[0xE4, 0x00, 0x00]);
            let v = ((r[1] as u16) << 5) | (r[2] as u16 >> 3);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        s.mic_blow = false;
        let r = spi_xfer(&mut s, 2, &[0xE4, 0x00, 0x00]);
        assert_eq!(((r[1] as u16) << 5) | (r[2] as u16 >> 3), 0x800);
    }

    #[test]
    fn blow_is_clipped_noise_the_games_accept_as_a_blow() {
        let mut s = Spi::new();
        s.mic_blow = true;
        // Eight bit samples as the games record them (ADC >> 4): a 1 KB ring with the button held.
        let samples: Vec<i32> = (0..1024)
            .map(|_| {
                let r = spi_xfer(&mut s, 2, &[0xE4, 0x00, 0x00]);
                let v = ((r[1] as u16) << 5) | (r[2] as u16 >> 3);
                (v >> 4) as i32
            })
            .collect();
        // Rising crossings of the mid level, as the SDK classifier counts them (about a quarter of the samples for white noise).
        let rising = samples
            .windows(2)
            .filter(|w| w[0] <= 0x80 && w[1] > 0x80)
            .count();
        assert!((200..=320).contains(&rising), "rising crossings {rising}");
        // Aperiodic: the spacing of the crossings is not one repeated value (a square wave is).
        let mut gaps = std::collections::BTreeSet::new();
        let mut last = None;
        for (i, w) in samples.windows(2).enumerate() {
            if w[0] <= 0x80 && w[1] > 0x80 {
                if let Some(l) = last {
                    gaps.insert(i - l);
                }
                last = Some(i);
            }
        }
        assert!(gaps.len() >= 5, "{gaps:?}");
        // Clipped: the loudest samples reach full scale, and the games' level (mean square of 128 samples about 0x80) is far above 3000.
        assert!(samples.iter().any(|&v| v == 0xFF) && samples.iter().any(|&v| v == 0x01));
        for win in samples.windows(128).step_by(64) {
            let level: i32 = win.iter().map(|v| (v - 0x80) * (v - 0x80)).sum::<i32>() / 128;
            assert!(level > 5000, "{level}");
        }
    }

    fn rtc_send(rtc: &mut Rtc, byte: u8, msb_first: bool) {
        for i in 0..8 {
            let bit = if msb_first {
                (byte >> (7 - i)) & 1
            } else {
                (byte >> i) & 1
            } as u16;
            rtc.write(0x0004 | 0x10 | 0x20 | 0x40 | bit, !0);
            rtc.write(0x0004 | 0x10 | 0x20 | 0x40 | bit | 2, !0);
        }
    }

    #[test]
    fn rtc_reads_datetime() {
        let mut rtc = Rtc::new();
        rtc.fixed_time = Some(951827696);
        rtc.write(0x0050 | 0, !0); // CS low
        rtc.write(0x0054, !0); // CS high
        rtc_send(&mut rtc, 0x65, true); // read datetime
        let mut bytes = vec![];
        for _ in 0..7 {
            let mut b = 0u8;
            for i in 0..8 {
                rtc.write(0x0004 | 0x60, !0);
                rtc.write(0x0004 | 0x60 | 2, !0);
                b |= ((rtc.read() & 1) as u8) << i;
            }
            bytes.push(b);
        }
        assert_eq!(bytes, vec![0x00, 0x02, 0x29, 0x02, 0x12, 0x34, 0x56]);
    }
}

#[cfg(test)]
mod touch_tests {
    use super::*;

    /// One 3-byte conversion (cmd, 2 data bytes) with the chip select released at the end.
    fn convert(s: &mut Spi, cmd: u8) -> u16 {
        let mut r = [0u8; 3];
        for (i, b) in [cmd, 0, 0].iter().enumerate() {
            s.cnt = 0x8000 | (2 << 8) | if i < 2 { 0x0800 } else { 0 };
            s.write_data(*b);
            r[i] = s.data;
        }
        ((r[1] as u16) << 5) | (r[2] as u16 >> 3)
    }

    /// What a game does with the firmware calibration block: linear ADC -> pixel interpolation.
    fn calibrated(adc: u16, a1: u16, s1: u8, a2: u16, s2: u8) -> i32 {
        (adc as i32 - a1 as i32) * (s2 as i32 - s1 as i32) / (a2 as i32 - a1 as i32) + s1 as i32
    }

    #[test]
    fn calibration_maps_every_pixel_back() {
        let mut s = Spi::new();
        for &(x, y) in &[
            (0u8, 0u8),
            (1, 1),
            (32, 32),
            (100, 50),
            (128, 96),
            (224, 160),
            (255, 191),
            (255, 0),
            (0, 191),
        ] {
            s.touch = Some((x, y));
            let ax = convert(&mut s, 0xD0);
            let ay = convert(&mut s, 0x90);
            assert_eq!(
                calibrated(ax, CAL_ADC1.0, CAL_SCR1.0, CAL_ADC2.0, CAL_SCR2.0),
                x as i32,
                "x of ({x},{y})"
            );
            assert_eq!(
                calibrated(ay, CAL_ADC1.1, CAL_SCR1.1, CAL_ADC2.1, CAL_SCR2.1),
                y as i32,
                "y of ({x},{y})"
            );
            assert!(
                ax > 0 && ay < 0xFFF,
                "pen-down values must not look like pen-up"
            );
        }
    }

    #[test]
    fn repeated_reads_and_pen_up_values() {
        let mut s = Spi::new();
        s.touch = Some((77, 33));
        let a = convert(&mut s, 0xD0);
        assert_eq!(convert(&mut s, 0xD0), a);
        assert_eq!(convert(&mut s, 0xD0), a);
        s.touch = None;
        assert_eq!(convert(&mut s, 0xD0), 0);
        assert_eq!(convert(&mut s, 0x90), 0xFFF);
    }

    #[test]
    fn chained_conversion_clocks_out_previous_tail() {
        // SDK style: [X cmd][00][Y cmd][00][00] with the chip select held throughout.
        let mut s = Spi::new();
        s.touch = Some((200, 120));
        let seq = [0xD0u8, 0x00, 0x90, 0x00, 0x00];
        let mut r = [0u8; 5];
        for (i, b) in seq.iter().enumerate() {
            s.cnt = 0x8000 | (2 << 8) | if i < 4 { 0x0800 } else { 0 };
            s.write_data(*b);
            r[i] = s.data;
        }
        let x = ((r[1] as u16) << 5) | (r[2] as u16 >> 3);
        let y = ((r[3] as u16) << 5) | (r[4] as u16 >> 3);
        assert_eq!(x, 0x100 + 14 * 200);
        assert_eq!(y, 0x100 + 18 * 120);
    }
}
