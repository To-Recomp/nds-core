//! Line-driven session on stdin/stdout (`--repl`): play a machine interactively from a script of commands, with
//! in-memory snapshots, RAM peek/poke, pictures, audio and power cycles. Driven by `tools/gba_session.py` of the
//! game repositories; every reply is one or more lines ending in `ok` or `err <message>`.
//!
//! ```text
//! run N [KEYS]        N frames, KEYS (hex mask) held from now on (the previous mask when omitted); replies the hashes
//! shot FILE           the current picture as PNG
//! peek ADDR [LEN]     LEN bytes (default 16) as hex; work RAM and ROM are side-effect free, other regions read the bus
//! poke ADDR VAL [N]   write the N-byte (1, 2, 4; default 1) little-endian VAL: a cheat
//! regs                CPU registers and CPSR
//! snap NAME           keep the machine (CPU, bus, devices) under NAME;  restore NAME  goes back to it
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
                Ok(format!(
                    "frame={frames} fb_hash={fh:016x} audio_hash={ah:016x} pc={:08x}",
                    gba.cpu.r[15]
                ))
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
