//! Interactive headless session on the interpreter: a line-oriented command loop on stdin for exploring a game
//! (reach a state once, snapshot it, try things, dump frames and RAM). Meant to be driven by a script.
//!
//! session ROM [--save FILE]        (FILE: backup data loaded at start; `savefile` writes the current one)
//!
//! Commands (one per line, hex numbers without prefix, every command answers with one `ok ...` or `err ...` line):
//!   run N [KEYS]        run N frames holding the key mask (default 0)
//!   tap KEYS [HOLD REST] hold KEYS for HOLD frames (4), then release for REST frames (16)
//!   png PATH            write the current frame
//!   snap NAME / restore NAME   in-memory snapshots (CPU + bus)
//!   ramdump PATH        EWRAM (256 KiB) then IWRAM (32 KiB), raw
//!   poke ADDR VAL / peek ADDR LEN
//!   savefile PATH       write the current backup memory (EEPROM/SRAM) to PATH
//!   hash                FNV-1a of the frame
//!   pc                  program counter and frame counter
//!   quit
//! Cheating (`poke`) leaves states not reachable by play: say so when reporting what it reached.
use gba_frontend::{fnv1a, headless::write_png, FNV_INIT};
use std::collections::HashMap;
use std::io::BufRead;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut rom = None;
    let mut save = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--save" => save = args.next().and_then(|p| std::fs::read(p).ok()),
            _ => rom = Some(a),
        }
    }
    let Some(rom) = rom else {
        eprintln!("usage: session ROM [--save FILE]");
        std::process::exit(2);
    };
    let mut g = gba::Gba::new(std::fs::read(rom).expect("rom"), save);
    let mut snaps: HashMap<String, gba::Gba> = HashMap::new();
    let mut frame = 0u64;
    let hex = |s: Option<&str>| -> Result<u32, String> {
        u32::from_str_radix(s.ok_or("missing argument")?, 16).map_err(|e| e.to_string())
    };
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let mut w = line.split_whitespace();
        let Some(cmd) = w.next() else { continue };
        let r: Result<String, String> = (|| {
            Ok(match cmd {
                "run" => {
                    let n = w
                        .next()
                        .ok_or("missing N")?
                        .parse::<u64>()
                        .map_err(|e| e.to_string())?;
                    g.set_keys(w.next().map(|k| hex(Some(k))).transpose()?.unwrap_or(0) as u16);
                    for _ in 0..n {
                        g.run_frame();
                    }
                    frame += n;
                    format!("frame {frame}")
                }
                "tap" => {
                    let k = hex(w.next())? as u16;
                    let hold = w.next().map(|s| s.parse::<u64>().unwrap_or(4)).unwrap_or(4);
                    let rest = w
                        .next()
                        .map(|s| s.parse::<u64>().unwrap_or(16))
                        .unwrap_or(16);
                    g.set_keys(k);
                    for _ in 0..hold {
                        g.run_frame();
                    }
                    g.set_keys(0);
                    for _ in 0..rest {
                        g.run_frame();
                    }
                    frame += hold + rest;
                    format!("frame {frame}")
                }
                "png" => {
                    write_png(
                        std::path::Path::new(w.next().ok_or("missing PATH")?),
                        g.frame(),
                    )?;
                    String::new()
                }
                "snap" => {
                    snaps.insert(w.next().ok_or("missing NAME")?.into(), g.fork());
                    String::new()
                }
                "restore" => {
                    let n = w.next().ok_or("missing NAME")?;
                    g = snaps.get(n).ok_or("no such snapshot")?.fork();
                    String::new()
                }
                "ramdump" => {
                    let b: Vec<u8> = (0x0200_0000..0x0204_0000)
                        .chain(0x0300_0000..0x0300_8000)
                        .map(|a| g.bus.peek_work_ram(a))
                        .collect();
                    std::fs::write(w.next().ok_or("missing PATH")?, b)
                        .map_err(|e| e.to_string())?;
                    String::new()
                }
                "poke" => {
                    let (a, v) = (hex(w.next())?, hex(w.next())?);
                    g.bus.write8(a, v as u8);
                    String::new()
                }
                "peek" => {
                    let (a, n) = (hex(w.next())?, hex(w.next())?);
                    (0..n)
                        .map(|i| format!("{:02x}", g.bus.peek_work_ram(a + i)))
                        .collect::<Vec<_>>()
                        .join("")
                }
                "savefile" => {
                    let d = g.save_data().ok_or("no backup memory")?;
                    std::fs::write(w.next().ok_or("missing PATH")?, d)
                        .map_err(|e| e.to_string())?;
                    format!("{} bytes", d.len())
                }
                "hash" => {
                    let h = g
                        .frame()
                        .iter()
                        .fold(FNV_INIT, |h, p| fnv1a(h, &p.to_le_bytes()));
                    format!("{h:016x}")
                }
                "pc" => format!("pc={:08x} frame={frame}", g.cpu.r[15]),
                "quit" => std::process::exit(0),
                _ => return Err(format!("unknown command {cmd}")),
            })
        })();
        match r {
            Ok(s) => println!("ok {s}"),
            Err(e) => println!("err {e}"),
        }
    }
}
