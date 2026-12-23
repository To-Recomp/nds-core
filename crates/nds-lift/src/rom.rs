//! .nds container parsing: header, ARM9/ARM7 binaries (BLZ decompression), overlay tables.
//! No external dependencies.

use std::fmt;

#[derive(Debug)]
pub struct RomError(pub String);

impl fmt::Display for RomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RomError {}

fn err<T>(s: impl Into<String>) -> Result<T, RomError> {
    Err(RomError(s.into()))
}

pub fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub fn wr32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

// ------------------------------------------------------------------------------------------
// BLZ (backwards LZ, "bottom LZ") as used by the NitroSDK for the static ARM9 module and overlays.
// Footer (last 8 bytes of the compressed blob): u24 compressed length (counted from the end),
// u8 footer length, u32 number of bytes the decompressed data grows by.
// ------------------------------------------------------------------------------------------

/// Decompress a BLZ blob. The compressed region is the tail of `data` (`comp_len` bytes from the
/// end); any prefix stays as is. Returns the full decompressed image (`data.len() + growth` bytes).
/// Returns `Ok(data.to_vec())` when the footer says nothing is compressed.
pub fn blz_decompress(data: &[u8]) -> Result<Vec<u8>, RomError> {
    let n = data.len();
    if n < 8 {
        return err("BLZ: blob shorter than footer");
    }
    let w = rd32(data, n - 8);
    let growth = rd32(data, n - 4) as usize;
    if growth == 0 {
        return Ok(data.to_vec());
    }
    let hdr_len = (w >> 24) as usize;
    let comp_len = (w & 0x00FF_FFFF) as usize;
    if hdr_len < 8 || hdr_len > comp_len || comp_len > n {
        return err(format!(
            "BLZ: bad footer (hdr {hdr_len}, comp {comp_len}, len {n})"
        ));
    }
    let total = n + growth;
    let mut out = vec![0u8; total];
    out[..n].copy_from_slice(data);
    let mut src = n - hdr_len; // exclusive upper bound of unread compressed bytes
    let lo = n - comp_len;
    let mut dst = total;
    while src > lo {
        let mut flags = out[src - 1];
        src -= 1;
        for _ in 0..8 {
            if src <= lo {
                break;
            }
            if flags & 0x80 != 0 {
                if src < lo + 2 {
                    return err("BLZ: truncated back-reference");
                }
                let b1 = out[src - 1] as usize;
                let b2 = out[src - 2] as usize;
                src -= 2;
                let len = (b1 >> 4) + 3;
                let disp = (((b1 & 0xF) << 8) | b2) + 3;
                if dst < len || dst + disp > total {
                    return err("BLZ: back-reference out of range");
                }
                for _ in 0..len {
                    dst -= 1;
                    out[dst] = out[dst + disp];
                }
            } else {
                if dst == 0 {
                    return err("BLZ: output overrun");
                }
                dst -= 1;
                out[dst] = out[src - 1];
                src -= 1;
            }
            flags <<= 1;
        }
    }
    if dst != n - comp_len {
        return err(format!(
            "BLZ: output ended at {dst}, expected {}",
            n - comp_len
        ));
    }
    Ok(out)
}

/// Compress with BLZ (simple greedy matcher; used for tests and tools). `keep` leading bytes stay
/// uncompressed. Returns a blob that `blz_decompress` restores. Returns the input plus an all-zero
/// growth footer when compression would not shrink the data.
pub fn blz_compress(data: &[u8], keep: usize) -> Vec<u8> {
    let n = data.len();
    // Work on the reversed compressible region; encoded stream is produced in decode order
    // (from the end of the data towards the start) and stored reversed.
    let region = &data[keep..];
    let rev: Vec<u8> = region.iter().rev().copied().collect();
    let m = rev.len();
    let mut groups: Vec<(u8, Vec<u8>)> = Vec::new(); // (flags, tokens)
    let (mut flags, mut toks, mut nb) = (0u8, Vec::<u8>::new(), 0);
    let mut i = 0;
    while i < m {
        // best match of earlier (already produced in decode order) data: in the reversed domain
        // the decoder copies from dst+disp, i.e. from bytes produced *earlier* in rev order.
        let (mut best_len, mut best_disp) = (0usize, 0usize);
        let max_disp = 0x1002usize.min(i);
        for disp in 3..=max_disp {
            let mut l = 0;
            while l < 18 && i + l < m && rev[i + l] == rev[i + l - disp] {
                l += 1;
            }
            if l > best_len {
                best_len = l;
                best_disp = disp;
            }
        }
        flags <<= 1;
        if best_len >= 3 {
            flags |= 1;
            let f = best_disp - 3;
            // decoder reads b1 first (higher address) then b2: stream (in decode order) is b1, b2
            toks.push((((best_len - 3) << 4) | (f >> 8)) as u8);
            toks.push((f & 0xFF) as u8);
            i += best_len;
        } else {
            toks.push(rev[i]);
            i += 1;
        }
        nb += 1;
        if nb == 8 {
            groups.push((flags, std::mem::take(&mut toks)));
            flags = 0;
            nb = 0;
        }
    }
    if nb > 0 {
        flags <<= 8 - nb;
        groups.push((flags, toks));
    }
    // decode-order byte stream: flag byte then its tokens
    let mut stream = Vec::new();
    for (f, t) in groups {
        stream.push(f);
        stream.extend(t);
    }
    // stored reversed so that the decoder reads it backwards from the end
    stream.reverse();
    let mut out = data[..keep].to_vec();
    out.extend_from_slice(&stream);
    let comp_len = out.len() - keep + 8;
    let growth = n as i64 - (out.len() as i64 + 8);
    if growth <= 0 {
        let mut o = data.to_vec();
        o.extend_from_slice(&[0; 8]);
        return o;
    }
    out.extend_from_slice(&((comp_len as u32) | (8 << 24)).to_le_bytes());
    out.extend_from_slice(&(growth as u32).to_le_bytes());
    out
}

// ------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Binary {
    pub ram_addr: u32,
    pub entry: u32,
    /// Fully decompressed contents as they appear in memory after the game's start-up code ran.
    pub data: Vec<u8>,
    /// Bytes as stored in the ROM (pre-decompression), for info.
    pub stored_len: usize,
    pub compressed: bool,
}

#[derive(Clone, Debug)]
pub struct ModuleParams {
    /// File offset of the params structure inside the (decompressed) binary.
    pub offset: usize,
    pub autoload_list_start: u32,
    pub autoload_list_end: u32,
    pub autoload_start: u32,
    pub static_bss_start: u32,
    pub static_bss_end: u32,
    pub compressed_static_end: u32,
    pub sdk_version: u32,
}

#[derive(Clone, Debug)]
pub struct Autoload {
    pub addr: u32,
    pub data: Vec<u8>,
    pub bss: u32,
}

#[derive(Clone, Debug)]
pub struct Overlay {
    pub id: u32,
    pub ram_addr: u32,
    pub ram_size: u32,
    pub bss_size: u32,
    pub static_init_start: u32,
    pub static_init_end: u32,
    pub file_id: u32,
    pub compressed_size: u32,
    pub compressed: bool,
    /// Decompressed contents (ram_size bytes; bss is NOT included).
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Rom {
    pub title: String,
    pub game_code: String,
    pub arm9: Binary,
    pub arm7: Binary,
    pub params9: Option<ModuleParams>,
    pub params7: Option<ModuleParams>,
    pub ov9: Vec<Overlay>,
    pub ov7: Vec<Overlay>,
}

fn find_module_params(bin: &[u8]) -> Option<usize> {
    // ..., sdk_version, 0xDEC00621, 0x2106C0DE : 9 words, the first nitrocode is word 7.
    let lim = bin.len();
    let mut o = 28;
    while o + 8 <= lim {
        if rd32(bin, o) == 0xDEC0_0621 && rd32(bin, o + 4) == 0x2106_C0DE {
            return Some(o - 28);
        }
        o += 4;
    }
    None
}

/// Older SDK ARM7 binaries carry no module params: their start-up code references a 3-word record
/// `{table_start, table_end, data_start}` (RAM addresses) whose table lists `{dest, size, bss}` blocks
/// copied from consecutive bytes at `data_start`; the table ends the file. Returns the static prefix
/// length (`data_start - ram`) and the blocks.
pub fn find_legacy_autoload(bin: &[u8], ram: u32) -> Option<(usize, Vec<Autoload>)> {
    let end = ram.wrapping_add(bin.len() as u32);
    let lim = bin.len().min(0x1000);
    let mut o = 0;
    while o + 12 <= lim {
        let (ts, te, ds) = (rd32(bin, o), rd32(bin, o + 4), rd32(bin, o + 8));
        if te == end && ts < te && (te - ts) % 12 == 0 && ds >= ram && ds < ts {
            let mut off = (ds - ram) as usize;
            let mut v = Vec::new();
            let mut a = (ts - ram) as usize;
            let mut ok = true;
            while a + 12 <= bin.len() {
                let (addr, size, bss) = (rd32(bin, a), rd32(bin, a + 4) as usize, rd32(bin, a + 8));
                if off + size > bin.len() {
                    ok = false;
                    break;
                }
                v.push(Autoload {
                    addr,
                    data: bin[off..off + size].to_vec(),
                    bss,
                });
                off += size;
                a += 12;
            }
            if ok && off == (ts - ram) as usize && !v.is_empty() {
                return Some(((ds - ram) as usize, v));
            }
        }
        o += 4;
    }
    None
}

fn parse_overlays(
    rom: &[u8],
    table_off: usize,
    table_len: usize,
    fat: usize,
    fat_len: usize,
) -> Result<Vec<Overlay>, RomError> {
    let mut v = Vec::new();
    if table_len == 0 {
        return Ok(v);
    }
    if table_off + table_len > rom.len() {
        return err("overlay table out of range");
    }
    for k in 0..table_len / 32 {
        let o = table_off + k * 32;
        let id = rd32(rom, o);
        let ram_addr = rd32(rom, o + 4);
        let ram_size = rd32(rom, o + 8);
        let bss_size = rd32(rom, o + 12);
        let static_init_start = rd32(rom, o + 16);
        let static_init_end = rd32(rom, o + 20);
        let file_id = rd32(rom, o + 24);
        let flags = rd32(rom, o + 28);
        let compressed = flags & 0x0100_0000 != 0;
        let compressed_size = flags & 0x00FF_FFFF;
        if (file_id as usize + 1) * 8 > fat_len {
            return err(format!("overlay {id}: file id {file_id} outside FAT"));
        }
        let start = rd32(rom, fat + file_id as usize * 8) as usize;
        let end = rd32(rom, fat + file_id as usize * 8 + 4) as usize;
        if start > end || end > rom.len() {
            return err(format!("overlay {id}: bad FAT entry {start:#x}..{end:#x}"));
        }
        let raw = &rom[start..end];
        let data = if compressed {
            let cs = if compressed_size != 0 {
                (compressed_size as usize).min(raw.len())
            } else {
                raw.len()
            };
            blz_decompress(&raw[..cs])?
        } else {
            raw.to_vec()
        };
        v.push(Overlay {
            id,
            ram_addr,
            ram_size,
            bss_size,
            static_init_start,
            static_init_end,
            file_id,
            compressed_size,
            compressed,
            data,
        });
    }
    Ok(v)
}

impl Rom {
    pub fn parse(rom: &[u8]) -> Result<Rom, RomError> {
        if rom.len() < 0x200 {
            return err("file too small for an NDS header");
        }
        let title = String::from_utf8_lossy(&rom[0..12])
            .trim_end_matches('\0')
            .to_string();
        let game_code = String::from_utf8_lossy(&rom[12..16]).to_string();
        let a9_off = rd32(rom, 0x20) as usize;
        let a9_entry = rd32(rom, 0x24);
        let a9_ram = rd32(rom, 0x28);
        let a9_size = rd32(rom, 0x2C) as usize;
        let a7_off = rd32(rom, 0x30) as usize;
        let a7_entry = rd32(rom, 0x34);
        let a7_ram = rd32(rom, 0x38);
        let a7_size = rd32(rom, 0x3C) as usize;
        let y9_off = rd32(rom, 0x50) as usize;
        let y9_len = rd32(rom, 0x54) as usize;
        let y7_off = rd32(rom, 0x58) as usize;
        let y7_len = rd32(rom, 0x5C) as usize;
        let fat_off = rd32(rom, 0x48) as usize;
        let fat_len = rd32(rom, 0x4C) as usize;
        if a9_off + a9_size > rom.len() || a7_off + a7_size > rom.len() {
            return err("ARM binary outside the file");
        }
        if fat_off + fat_len > rom.len() {
            return err("FAT outside the file");
        }
        let a9_raw = &rom[a9_off..a9_off + a9_size];
        // Some dumps append the 12-byte footer (nitrocode, params offset, 0) after the ARM9 binary;
        // it is not part of the loaded image.
        let (mut data9, mut params9, mut compressed9) = (a9_raw.to_vec(), None, false);
        if let Some(po) = find_module_params(a9_raw) {
            let p = ModuleParams {
                offset: po,
                autoload_list_start: rd32(a9_raw, po),
                autoload_list_end: rd32(a9_raw, po + 4),
                autoload_start: rd32(a9_raw, po + 8),
                static_bss_start: rd32(a9_raw, po + 12),
                static_bss_end: rd32(a9_raw, po + 16),
                compressed_static_end: rd32(a9_raw, po + 20),
                sdk_version: rd32(a9_raw, po + 24),
            };
            if p.compressed_static_end != 0 {
                let clen = p.compressed_static_end.wrapping_sub(a9_ram) as usize;
                if clen > a9_raw.len() || clen < 8 {
                    return err(format!(
                        "ARM9 compressed end {:#x} inconsistent with size {:#x}",
                        p.compressed_static_end, a9_size
                    ));
                }
                let mut d = blz_decompress(&a9_raw[..clen])?;
                // after decompression the start-up code clears the field
                if po + 24 <= d.len() {
                    wr32(&mut d, po + 20, 0);
                }
                data9 = d;
                compressed9 = true;
            }
            params9 = Some(p);
        }
        let a7_raw = &rom[a7_off..a7_off + a7_size];
        let params7 = find_module_params(a7_raw).map(|po| ModuleParams {
            offset: po,
            autoload_list_start: rd32(a7_raw, po),
            autoload_list_end: rd32(a7_raw, po + 4),
            autoload_start: rd32(a7_raw, po + 8),
            static_bss_start: rd32(a7_raw, po + 12),
            static_bss_end: rd32(a7_raw, po + 16),
            compressed_static_end: rd32(a7_raw, po + 20),
            sdk_version: rd32(a7_raw, po + 24),
        });
        let ov9 = parse_overlays(rom, y9_off, y9_len, fat_off, fat_len)?;
        let ov7 = parse_overlays(rom, y7_off, y7_len, fat_off, fat_len)?;
        Ok(Rom {
            title,
            game_code,
            arm9: Binary {
                ram_addr: a9_ram,
                entry: a9_entry,
                data: data9,
                stored_len: a9_size,
                compressed: compressed9,
            },
            arm7: Binary {
                ram_addr: a7_ram,
                entry: a7_entry,
                data: rom[a7_off..a7_off + a7_size].to_vec(),
                stored_len: a7_size,
                compressed: false,
            },
            params9,
            params7,
            ov9,
            ov7,
        })
    }

    /// Blocks the start-up code copies to their run-time address (ITCM/DTCM on ARM9, WRAM on ARM7):
    /// `(dest address, bytes, bss size)`.
    pub fn autoloads(&self, cpu7: bool) -> Vec<Autoload> {
        let (bin, p) = if cpu7 {
            (&self.arm7, &self.params7)
        } else {
            (&self.arm9, &self.params9)
        };
        let Some(p) = p else {
            return if cpu7 {
                find_legacy_autoload(&bin.data, bin.ram_addr)
                    .map(|(_, v)| v)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
        };
        let mut v = Vec::new();
        let (mut off, mut a) = (
            p.autoload_start.wrapping_sub(bin.ram_addr) as usize,
            p.autoload_list_start.wrapping_sub(bin.ram_addr) as usize,
        );
        let end = p.autoload_list_end.wrapping_sub(bin.ram_addr) as usize;
        while a + 12 <= end && a + 12 <= bin.data.len() {
            let (addr, size, bss) = (
                rd32(&bin.data, a),
                rd32(&bin.data, a + 4) as usize,
                rd32(&bin.data, a + 8),
            );
            if off + size > bin.data.len() {
                break;
            }
            v.push(Autoload {
                addr,
                data: bin.data[off..off + size].to_vec(),
                bss,
            });
            off += size;
            a += 12;
        }
        v
    }

    pub fn info(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let _ = writeln!(s, "title {:?} code {}", self.title, self.game_code);
        let b = &self.arm9;
        let _ = writeln!(
            s,
            "ARM9: ram {:#010x} entry {:#010x} stored {:#x} decompressed {:#x} {}",
            b.ram_addr,
            b.entry,
            b.stored_len,
            b.data.len(),
            if b.compressed { "(BLZ)" } else { "" }
        );
        if let Some(p) = &self.params9 {
            let _ = writeln!(
                s,
                "  module params @+{:#x}: autoload {:#x}..{:#x} start {:#x} bss {:#x}..{:#x} comp_end {:#x} sdk {:#x}",
                p.offset, p.autoload_list_start, p.autoload_list_end, p.autoload_start, p.static_bss_start, p.static_bss_end, p.compressed_static_end, p.sdk_version
            );
        }
        let b = &self.arm7;
        let _ = writeln!(
            s,
            "ARM7: ram {:#010x} entry {:#010x} size {:#x}",
            b.ram_addr,
            b.entry,
            b.data.len()
        );
        if let Some(p) = &self.params7 {
            let _ = writeln!(
                s,
                "  module params @+{:#x}: autoload {:#x}..{:#x} start {:#x} bss {:#x}..{:#x} comp_end {:#x} sdk {:#x}",
                p.offset, p.autoload_list_start, p.autoload_list_end, p.autoload_start, p.static_bss_start, p.static_bss_end, p.compressed_static_end, p.sdk_version
            );
        }
        for (name, cpu7) in [("ARM9", false), ("ARM7", true)] {
            if cpu7 && self.params7.is_none() && !self.autoloads(true).is_empty() {
                let _ = writeln!(
                    s,
                    "  ARM7: legacy start-up autoload table (no module params)"
                );
            }
            for al in self.autoloads(cpu7) {
                let _ = writeln!(
                    s,
                    "  {name} autoload -> {:#010x} size {:#x} bss {:#x}",
                    al.addr,
                    al.data.len(),
                    al.bss
                );
            }
        }
        for (name, ovs) in [("y9", &self.ov9), ("y7", &self.ov7)] {
            let _ = writeln!(s, "{} overlays: {}", name, ovs.len());
            for o in ovs {
                let _ = writeln!(
                    s,
                    "  {name}[{:3}] ram {:#010x} size {:#8x} bss {:#7x} file {:4} {}",
                    o.id,
                    o.ram_addr,
                    o.ram_size,
                    o.bss_size,
                    o.file_id,
                    if o.compressed {
                        format!("BLZ({:#x} -> {:#x})", o.compressed_size, o.data.len())
                    } else {
                        String::new()
                    }
                );
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prng(seed: &mut u64) -> u32 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 33) as u32
    }

    #[test]
    fn blz_round_trip_synthetic() {
        let mut seed = 7u64;
        for &(len, keep) in &[
            (1usize, 0usize),
            (100, 0),
            (5000, 0),
            (5000, 0x200),
            (70_000, 0x4000),
        ] {
            let mut d = Vec::with_capacity(len);
            while d.len() < len {
                // compressible: repeated phrases + noise
                let r = prng(&mut seed);
                if r % 3 == 0 {
                    d.push((r >> 8) as u8);
                } else {
                    let phrase = [1u8, 2, 3, 4, 5, (r >> 4) as u8 & 3, 9, 9, 9, 9];
                    d.extend_from_slice(&phrase[..(r as usize >> 12) % 10 + 1]);
                }
            }
            d.truncate(len);
            let c = blz_compress(&d, keep.min(len));
            let back = blz_decompress(&c).unwrap();
            assert!(
                back.len() == d.len() || back.len() == d.len() + 8,
                "len {len} keep {keep}"
            );
            assert_eq!(&back[..d.len()], &d[..], "len {len} keep {keep}");
        }
    }

    #[test]
    fn blz_uncompressed_passthrough() {
        let mut d = vec![1u8, 2, 3, 4, 5, 6, 7, 8];
        d.extend_from_slice(&[0; 8]);
        assert_eq!(blz_decompress(&d).unwrap(), d);
    }

    #[test]
    fn blz_actually_shrinks() {
        let d: Vec<u8> = (0..4000).map(|i| (i % 7) as u8).collect();
        let c = blz_compress(&d, 0);
        assert!(c.len() < d.len() / 2);
        assert_eq!(blz_decompress(&c).unwrap(), d);
    }

    #[test]
    fn module_params_found() {
        let mut b = vec![0u8; 0x400];
        let po = 0x100;
        wr32(&mut b, po + 28, 0xDEC0_0621);
        wr32(&mut b, po + 32, 0x2106_C0DE);
        assert_eq!(find_module_params(&b), Some(po));
    }

    #[test]
    fn legacy_arm7_autoload_table() {
        // static part 0x40 bytes, two blocks (8 and 4 bytes), table at the end of the file
        let ram = 0x0238_0000u32;
        let mut b = vec![0u8; 0x40];
        let table = ram + 0x40 + 12;
        let end = table + 24;
        let data = ram + 0x40;
        for (k, w) in [table, end, data].iter().enumerate() {
            b[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&w.to_le_bytes());
        }
        b.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        for w in [0x037F_8000u32, 8, 0x100, 0x027E_0000, 4, 0x20] {
            b.extend_from_slice(&w.to_le_bytes());
        }
        let (n, blocks) = find_legacy_autoload(&b, ram).expect("table");
        assert_eq!(n, 0x40);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            (blocks[0].addr, blocks[0].data.clone(), blocks[0].bss),
            (0x037F_8000, vec![1, 2, 3, 4, 5, 6, 7, 8], 0x100)
        );
        assert_eq!(
            (blocks[1].addr, blocks[1].data.clone(), blocks[1].bss),
            (0x027E_0000, vec![9, 10, 11, 12], 0x20)
        );
    }
}
