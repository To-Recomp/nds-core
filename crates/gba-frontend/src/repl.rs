//! Line-driven session on stdin/stdout (`--repl`): play a machine interactively from a script of commands, with
//! in-memory snapshots, RAM peek/poke, pictures, audio and power cycles. Driven by `tools/gba_session.py` of the
//! game repositories; every reply is one or more lines ending in `ok` or `err <message>`.
//!
//! ```text
//! run N [KEYS]        N frames, KEYS (hex mask) held from now on (the previous mask when omitted); replies the hashes
//! shot FILE           the current picture as PNG
//! peek ADDR [LEN]     LEN bytes (default 16) as hex; work RAM and ROM are side-effect free, other regions read the bus
//! poke ADDR VAL [N]   write the N-byte (1, 2, 4; default 1) little-endian VAL: a cheat
//! watch ADDR [LEN]    log the writes into work RAM ADDR..ADDR+LEN (default 1 byte; ranges add up) during the following `run`s: the
//!                     machine then runs on the interpreter (slower) and `run` adds one `hit` line per write (first 64) and one
//!                     `writer` line per storing instruction (pc, Thumb flag, count, first lr); unwatch  clears the ranges
//! trap PC...          log the registers each time the instruction at PC (hex, ARM or Thumb) is about to execute during the following `run`s
//!                     (the machine runs on the interpreter): one `trap` line per hit (first 64) and one `trapped` line per address with its
//!                     count; untrap  clears the addresses
//! regs                CPU registers and CPSR
//! snap NAME           keep the machine (CPU, bus, devices) under NAME;  restore NAME  goes back to it
//! plane BG FILE       the whole tile plane of text background BG (0-3) as a PNG with the screen's window outlined (how much beyond the screen is filled)
//! savestate FILE     the whole machine as a save-state file (backup memory included, not the ROM);  loadstate FILE  restores it (a state of
//!                     another game is refused: `err`); the frame counter of `run` keeps counting
//! wav FILE            the audio produced since the last `wav` (or the start) as a 16-bit stereo WAV
//! save FILE           the backup memory (EEPROM / SRAM) as a file;  reset [fresh]  power cycle: a new machine that boots with the
//!                     backup data of the old one (`fresh`: with none)
//! stats               frame count, lifted share of CPU time
//! quit
//! ```
use crate::headless::{wav_bytes, write_png};
use crate::{fnv1a, FNV_INIT};
use std::collections::HashMap;
use std::io::{BufRead, Write};

fn num(t: &str) -> Result<u32, String> {
    u32::from_str_radix(t.trim_start_matches("0x").trim_start_matches('$'), 16)
        .map_err(|_| format!("bad hex number '{t}'"))
}

/// `hit` lines for the first writes and one `writer` line per storing instruction.
fn watch_report(hits: &[gba::WatchHit], dropped: u64) -> String {
    use std::collections::BTreeMap;
    use std::fmt::Write;
    let mut s = String::new();
    for h in hits.iter().take(64) {
        let w = &h.write;
        let _ = write!(
            s,
            "\nhit pc={:08x}{} lr={:08x} addr={:08x} n={} old={:0wd$x} new={:0wd$x} cycle={}",
            h.pc,
            if h.thumb { "t" } else { "a" },
            h.lr,
            w.addr,
            w.n,
            w.old,
            w.new,
            h.cycle,
            wd = 2 * w.n as usize
        );
    }
    let mut by: BTreeMap<(u32, bool), (u64, u32)> = BTreeMap::new();
    for h in hits {
        by.entry((h.pc, h.thumb)).or_insert((0, h.lr)).0 += 1;
    }
    for ((pc, thumb), (n, lr)) in by {
        let _ = write!(
            s,
            "\nwriter pc={pc:08x}{} count={n} lr={lr:08x}",
            if thumb { "t" } else { "a" }
        );
    }
    if dropped > 0 {
        let _ = write!(s, "\nwatch log full, {dropped} later writes dropped");
    }
    s
}

/// `trap` lines for the first hits and one `trapped` line per address.
fn pc_report(hits: &[gba::PcHit], dropped: u64) -> String {
    use std::collections::BTreeMap;
    use std::fmt::Write;
    let mut s = String::new();
    for h in hits.iter().take(64) {
        let _ = write!(
            s,
            "\ntrap pc={:08x}{} cycle={} {} cpsr={:08x}",
            h.pc,
            if h.thumb { "t" } else { "a" },
            h.cycle,
            (0..15)
                .map(|i| format!("r{i}={:08x}", h.r[i]))
                .collect::<Vec<_>>()
                .join(" "),
            h.cpsr
        );
    }
    let mut by: BTreeMap<u32, u64> = BTreeMap::new();
    for h in hits {
        *by.entry(h.pc).or_default() += 1;
    }
    for (pc, n) in by {
        let _ = write!(s, "\ntrapped pc={pc:08x} count={n}");
    }
    if dropped > 0 {
        let _ = write!(s, "\ntrap log full, {dropped} later hits dropped");
    }
    s
}

/// `make(save)` builds a machine (with its code provider) around the backup data, if any.
pub fn run_repl(
    make: &dyn Fn(Option<Vec<u8>>) -> gba::Gba,
    save: Option<Vec<u8>>,
) -> Result<(), String> {
    let mut gba = make(save);
    let mut keys: u16 = 0;
    let mut frames = 0u64;
    let mut snaps: HashMap<String, (gba::Snapshot, u64)> = HashMap::new();
    let mut audio: Vec<i16> = Vec::new();
    let mut buf: Vec<i16> = Vec::new();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let line = line.split('#').next().unwrap().trim().to_string();
        if line.is_empty() {
            continue;
        }
        let t: Vec<&str> = line.split_whitespace().collect();
        let r: Result<String, String> = (|| match t[0] {
            "quit" => Ok(String::new()),
            "run" => {
                let n: u64 = t
                    .get(1)
                    .and_then(|s| s.parse().ok())
                    .ok_or("run N [KEYS]")?;
                if let Some(k) = t.get(2) {
                    keys = num(k)? as u16;
                }
                let (mut fh, mut ah) = (FNV_INIT, FNV_INIT);
                for _ in 0..n {
                    gba.set_keys(keys);
                    gba.run_frame();
                    frames += 1;
                    buf.clear();
                    gba.drain_audio(&mut buf);
                    for s in &buf {
                        ah = fnv1a(ah, &s.to_le_bytes());
                    }
                    audio.extend_from_slice(&buf);
                }
                for p in gba.frame() {
                    fh = fnv1a(fh, &p.to_le_bytes());
                }
                let mut text = format!(
                    "frame={frames} fb_hash={fh:016x} audio_hash={ah:016x} pc={:08x}",
                    gba.cpu.r[15]
                );
                let (hits, dropped) = gba.take_watch_log();
                text.push_str(&watch_report(&hits, dropped));
                let (hits, dropped) = gba.take_pc_log();
                text.push_str(&pc_report(&hits, dropped));
                Ok(text)
            }
            "shot" => {
                write_png(
                    std::path::Path::new(t.get(1).ok_or("shot FILE")?),
                    gba.frame(),
                )?;
                Ok(String::new())
            }
            "peek" => {
                let a = num(t.get(1).ok_or("peek ADDR [LEN]")?)?;
                let n = t
                    .get(2)
                    .map(|s| s.parse::<u32>().map_err(|_| "bad LEN"))
                    .transpose()?
                    .unwrap_or(16);
                let mut s = String::new();
                for i in 0..n {
                    let ad = a.wrapping_add(i);
                    let b = if matches!(ad >> 24, 2 | 3) {
                        gba.bus.peek_work_ram(ad)
                    } else {
                        gba.bus.read8(ad)
                    };
                    s.push_str(&format!("{b:02x}"));
                }
                Ok(s)
            }
            "poke" => {
                let a = num(t.get(1).ok_or("poke ADDR VAL [N]")?)?;
                let v = num(t.get(2).ok_or("poke ADDR VAL [N]")?)?;
                let n: u32 = t
                    .get(3)
                    .map(|s| s.parse().map_err(|_| "bad N"))
                    .transpose()?
                    .unwrap_or(1);
                if !matches!(n, 1 | 2 | 4) || !matches!(a >> 24, 2 | 3) {
                    return Err("poke needs a work-RAM address and N = 1, 2 or 4".into());
                }
                for i in 0..n {
                    gba.bus.write8(a + i, (v >> (8 * i)) as u8);
                }
                Ok(String::new())
            }
            "watch" => {
                let a = num(t.get(1).ok_or("watch ADDR [LEN]")?)?;
                let n = t
                    .get(2)
                    .map(|s| s.parse::<u32>().map_err(|_| "bad LEN"))
                    .transpose()?
                    .unwrap_or(1);
                if !matches!(a >> 24, 2 | 3) || n == 0 {
                    return Err("watch needs a work-RAM address and LEN >= 1".into());
                }
                gba.watch_ram(a, a.saturating_add(n));
                Ok(String::new())
            }
            "unwatch" => {
                gba.unwatch_ram();
                Ok(String::new())
            }
            "trap" => {
                if t.len() < 2 {
                    return Err("trap PC...".into());
                }
                for a in &t[1..] {
                    gba.trap_pc(num(a)?);
                }
                Ok(String::new())
            }
            "untrap" => {
                gba.untrap_pcs();
                Ok(String::new())
            }
            "regs" => {
                let c = &gba.cpu;
                Ok(format!(
                    "{} cpsr={:08x}",
                    (0..16)
                        .map(|i| format!("r{i}={:08x}", c.r[i]))
                        .collect::<Vec<_>>()
                        .join(" "),
                    c.cpsr
                ))
            }
            "snap" => {
                snaps.insert(
                    t.get(1).ok_or("snap NAME")?.to_string(),
                    (gba.snapshot(), frames),
                );
                Ok(String::new())
            }
            "restore" => {
                let (s, f) = snaps
                    .get(*t.get(1).ok_or("restore NAME")?)
                    .ok_or("no such snapshot")?;
                gba.restore(s);
                frames = *f;
                Ok(format!("frame={frames}"))
            }
            "plane" => {
                // plane BG FILE: the whole tile map of text background BG (0-3), the 240x160 window of its scroll outlined in red
                let bg: usize = t
                    .get(1)
                    .ok_or("plane BG FILE")?
                    .parse()
                    .map_err(|_| "bad BG")?;
                let (w, h, mut px, hx, vy) = gba
                    .bus
                    .debug_plane(bg)
                    .ok_or("that background is not a text background now")?;
                for dx in 0..crate::FB_W {
                    for dy in [0, crate::FB_H - 1] {
                        px[((vy + dy) % h) * w + (hx + dx) % w] = 0xFF0000;
                    }
                }
                for dy in 0..crate::FB_H {
                    for dx in [0, crate::FB_W - 1] {
                        px[((vy + dy) % h) * w + (hx + dx) % w] = 0xFF0000;
                    }
                }
                crate::headless::write_png_sized(
                    std::path::Path::new(t.get(2).ok_or("plane BG FILE")?),
                    &px,
                    w,
                    h,
                )?;
                Ok(format!("BG{bg} plane {w}x{h}, scroll {hx},{vy}"))
            }
            "savestate" => {
                let d = gba.save_state();
                std::fs::write(t.get(1).ok_or("savestate FILE")?, &d).map_err(|e| e.to_string())?;
                Ok(format!("{} bytes", d.len()))
            }
            "loadstate" => {
                let f = t.get(1).ok_or("loadstate FILE")?;
                gba.load_state(&std::fs::read(f).map_err(|e| format!("{f}: {e}"))?)?;
                Ok(String::new())
            }
            "wav" => {
                std::fs::write(t.get(1).ok_or("wav FILE")?, wav_bytes(&audio))
                    .map_err(|e| e.to_string())?;
                let n = audio.len() / 2;
                audio.clear();
                Ok(format!("{n} samples per channel"))
            }
            "save" => {
                let d = gba.save_data().ok_or("this machine has no backup memory")?;
                std::fs::write(t.get(1).ok_or("save FILE")?, d).map_err(|e| e.to_string())?;
                Ok(format!("{} bytes", d.len()))
            }
            "reset" => {
                let keep = t.get(1) != Some(&"fresh");
                let data = if keep {
                    gba.save_data().map(|d| d.to_vec())
                } else {
                    None
                };
                gba = make(data);
                frames = 0;
                audio.clear();
                Ok(String::new())
            }
            "stats" => Ok(format!(
                "frame={frames} lifted={:.1}%",
                100.0 * gba.stats.lifted_share()
            )),
            other => Err(format!("unknown command '{other}'")),
        })();
        match r {
            Ok(s) => {
                if !s.is_empty() {
                    writeln!(out, "{s}").map_err(|e| e.to_string())?;
                }
                writeln!(out, "ok").map_err(|e| e.to_string())?;
            }
            Err(e) => writeln!(out, "err {e}").map_err(|e| e.to_string())?,
        }
        out.flush().map_err(|e| e.to_string())?;
        if t[0] == "quit" {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_report_lists_hits_and_one_writer_line_per_instruction() {
        let w = |pc, thumb, addr, old, new| gba::WatchHit {
            pc,
            thumb,
            lr: 0x0800_1235,
            write: gba::RamWrite {
                addr,
                n: 2,
                old,
                new,
            },
            cycle: 7,
        };
        let hits = [
            w(0x0800_0100, true, 0x0300_0A28, 0xC, 0xE),
            w(0x0800_0100, true, 0x0300_0A2A, 0, 0),
            w(0x0800_0200, false, 0x0200_0000, 1, 2),
        ];
        let r = watch_report(&hits, 3);
        let lines: Vec<&str> = r.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            lines,
            [
                "hit pc=08000100t lr=08001235 addr=03000a28 n=2 old=000c new=000e cycle=7",
                "hit pc=08000100t lr=08001235 addr=03000a2a n=2 old=0000 new=0000 cycle=7",
                "hit pc=08000200a lr=08001235 addr=02000000 n=2 old=0001 new=0002 cycle=7",
                "writer pc=08000100t count=2 lr=08001235",
                "writer pc=08000200a count=1 lr=08001235",
                "watch log full, 3 later writes dropped",
            ]
        );
        assert_eq!(watch_report(&[], 0), "");
    }

    #[test]
    fn pc_report_lists_registers_and_one_count_line_per_address() {
        let h = |pc, thumb, r0| {
            let mut r = [0u32; 16];
            r[0] = r0;
            r[14] = 0x0800_1235;
            gba::PcHit {
                pc,
                thumb,
                r,
                cpsr: 0x3F,
                cycle: 9,
            }
        };
        let hits = [h(0x0800_4E94, true, 0x204C), h(0x0800_4E94, true, 0x1035)];
        let r = pc_report(&hits, 1);
        let lines: Vec<&str> = r.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            lines[0],
            "trap pc=08004e94t cycle=9 r0=0000204c r1=00000000 r2=00000000 r3=00000000 r4=00000000 r5=00000000 r6=00000000 r7=00000000 \
             r8=00000000 r9=00000000 r10=00000000 r11=00000000 r12=00000000 r13=00000000 r14=08001235 cpsr=0000003f"
        );
        assert!(lines[1].starts_with("trap pc=08004e94t cycle=9 r0=00001035"));
        assert_eq!(
            &lines[2..],
            [
                "trapped pc=08004e94 count=2",
                "trap log full, 1 later hits dropped"
            ]
        );
        assert_eq!(pc_report(&[], 0), "");
    }
}
