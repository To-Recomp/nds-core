//! Unthrottled headless runner: PNG dumps, input scripts, WAV output, summary hashes.
use crate::input::Script;
use crate::save::write_save;
use crate::{fnv1a, AUDIO_RATE, FB_H, FB_W, FNV_INIT};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Default)]
pub struct HeadlessOpts {
    pub frames: u64,
    /// Dump a PNG every K frames (frame numbers K, 2K, ...). With a dump dir but no K, only the
    /// final frame is dumped.
    pub dump_every: Option<u64>,
    pub dump_dir: Option<PathBuf>,
    /// Only dump frames numbered >= this.
    pub dump_from: u64,
    pub script: Option<PathBuf>,
    pub wav: Option<PathBuf>,
    pub stats: bool,
    pub save_path: Option<PathBuf>,
    /// Game-specific touch hotspots (interactive mode: `hotspots` / `hshot` commands).
    pub hotspots: Option<crate::hotspot::HotspotProvider>,
    /// Link's screen position (interactive `pad` / `link` commands).
    pub link: Option<crate::link::LinkProvider>,
    /// Direct activation of hotspots by id (interactive `pad` command).
    pub activate: Option<crate::hotspot::ActivateFn>,
    /// Pad pen drawn inside the game instead of on the touch controller (interactive `pad` command).
    pub pen: Option<crate::hotspot::PenFn>,
    /// Train-driving context detector and command runner (interactive `pad` command).
    pub train_active: Option<crate::gamepad::TrainActiveFn>,
    pub train: Option<crate::gamepad::TrainFn>,
    /// Item sequences (RT use, RB swap), called every frame after the pen (interactive `pad` command).
    pub item: Option<crate::gamepad::ItemFn>,
    pub message_active: Option<crate::gamepad::MessageActiveFn>,
    pub shake_active: Option<crate::gamepad::ShakeActiveFn>,
    /// Pad profile of the game (interactive `pad` command).
    pub pad: crate::gamepad::PadProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadlessSummary {
    pub frames: u64,
    pub fb_hash: u64,
    pub audio_hash: u64,
    pub audio_frames: u64,
}

pub fn write_png(path: &Path, fb: &[u32]) -> Result<(), String> {
    let mut rgb = Vec::with_capacity(FB_W * FB_H * 3);
    for &p in fb.iter().take(FB_W * FB_H) {
        rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
    }
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), FB_W as u32, FB_H as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&rgb).map_err(|e| e.to_string())
}

pub fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&AUDIO_RATE.to_le_bytes());
    v.extend_from_slice(&(AUDIO_RATE * 4).to_le_bytes());
    v.extend_from_slice(&4u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Fork-based machine snapshots for the interactive driver (Unix only). `snapshot` forks a frozen copy of the whole
/// process that sleeps on a FIFO; `restore` wakes it (it re-forks a fresh holder so the snapshot is reusable)
/// and the calling process `_exit`s. The woken copy inherits stdin/stdout, so the client just keeps talking.
#[cfg(unix)]
fn snap_fifo(name: &str) -> std::ffi::CString {
    std::ffi::CString::new(format!("/tmp/nds_snap_{name}")).unwrap()
}

#[cfg(unix)]
fn snapshot(name: &str) {
    let path = snap_fifo(name);
    unsafe {
        // Retire an older holder of the same name (a nonblocking open succeeds only while a reader waits).
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK);
        if fd >= 0 {
            libc::write(fd, b"k".as_ptr().cast(), 1);
            libc::close(fd);
        } else {
            libc::mkfifo(path.as_ptr(), 0o600);
        }
        if libc::fork() == 0 {
            hold_snapshot(&path);
        }
    }
}

/// Child side: sleep until woken; 'k' exits, anything else resumes as the active machine.
#[cfg(unix)]
unsafe fn hold_snapshot(path: &std::ffi::CStr) {
    loop {
        let fd = libc::open(path.as_ptr(), libc::O_RDONLY);
        let mut b = [0u8; 1];
        let n = libc::read(fd, b.as_mut_ptr().cast(), 1);
        libc::close(fd);
        if n == 1 && b[0] == b'k' {
            libc::_exit(0);
        }
        if n != 1 {
            continue;
        }
        if libc::fork() != 0 {
            return; // active continuation
        }
        // new holder loops again
    }
}

#[cfg(unix)]
fn restore(name: &str) -> bool {
    let path = snap_fifo(name);
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK);
        if fd < 0 {
            return false;
        }
        libc::write(fd, b"g".as_ptr().cast(), 1);
        libc::close(fd);
        libc::_exit(0);
    }
}

/// NDS_TOUCH3D_LOG=path: appends `f<frame> touch3d=<bool> <video summary>` whenever
/// `Nds::touch_screen_is_3d` changes (and for the first frame).
struct Touch3dLog {
    out: Option<std::fs::File>,
    last: Option<bool>,
}

impl Touch3dLog {
    fn open() -> Self {
        let out = std::env::var("NDS_TOUCH3D_LOG").ok().and_then(|p| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .ok()
        });
        Touch3dLog { out, last: None }
    }

    fn frame(&mut self, n: u64, nds: &nds::Nds) {
        let Some(f) = self.out.as_mut() else { return };
        let v = nds.touch_screen_is_3d();
        if self.last != Some(v) {
            self.last = Some(v);
            let _ = writeln!(f, "f{n} touch3d={v} {}", nds.bus.debug_video());
        }
    }
}

/// Debug driver (NDS_INTERACTIVE=1): reads commands from stdin, one per line, so a live machine can be
/// played step by step (see docs/playtest/CHEATS.md). Commands: `run N keys_hex [x y]`, `shot PATH`,
/// `poke ADDR VAL [BYTES]`, `peek ADDR LEN`, `save PATH`, `quit`. Numbers are decimal or 0x hex.
fn run_interactive(mut nds: nds::Nds, opts: &mut HeadlessOpts) -> Result<HeadlessSummary, String> {
    use std::io::BufRead;
    let num = |s: &str| -> u64 {
        match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).unwrap_or(0),
            None => s.parse().unwrap_or(0),
        }
    };
    let mut frames = 0u64;
    let mut abuf: Vec<i16> = Vec::new();
    let mut wav_data: Vec<i16> = Vec::new();
    let mut rec = false;
    nds.bus.debug_keep_3d(true);
    let mut t3d_log = Touch3dLog::open();
    let mut spots: Vec<crate::hotspot::Hotspot> = Vec::new();
    let mut link_at: Option<(u8, u8)> = None;
    let mut arrows: Vec<crate::arrows::Arrow> = Vec::new();
    let mut pad = crate::gamepad::PadMapper::new(opts.pad);
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["run", n, k, rest @ ..] => {
                let touch = if rest.len() >= 2 {
                    Some((num(rest[0]) as u8, num(rest[1]) as u8))
                } else {
                    None
                };
                nds.set_input(num(k) as u16, touch);
                for _ in 0..num(n) {
                    nds.run_frame();
                    abuf.clear();
                    nds.drain_audio(&mut abuf);
                    if opts.wav.is_some() || rec {
                        wav_data.extend_from_slice(&abuf);
                    }
                    frames += 1;
                    t3d_log.frame(frames, &nds);
                    if let Some(p) = opts.hotspots.as_mut() {
                        spots = p(&mut nds);
                    }
                    if let Some(p) = opts.link.as_mut() {
                        link_at = p(&nds);
                    }
                }
                println!("ok frame {frames}");
            }
            ["pad", n, k, lx, ly, held @ ..] => {
                // Drive the real pad mapper: N frames with DS keys K, left stick (LX, LY; y up) and held
                // buttons from `a` `b` `x` (microphone blow) `y` `lb` `lt` `rt` `rb` `r3` (same layout as the real pad: LB = spin, LT = pen at
                // the cursor, A = confirm + DS A key, B = back + DS B key, Y = Menu, R3 = cursor
                // mode); the game's hotspots feed the focus navigation. Gestures are edge-triggered
                // (held = one gesture), like on the real pad.
                let (a, b) = (held.contains(&"a"), held.contains(&"b"));
                let mut out = String::new();
                let mut item_at = None;
                pad.set_link(link_at);
                pad.set_hotspots(&spots);
                for _ in 0..num(n) {
                    let i = crate::gamepad::PadInput {
                        keys: num(k) as u16
                            | if a { crate::input::KEY_A } else { 0 }
                            | if b { crate::input::KEY_B } else { 0 },
                        walk: (lx.parse().unwrap_or(0.0), ly.parse().unwrap_or(0.0)),
                        // `rs=X,Y` among the held names = right stick (y up).
                        cursor: held
                            .iter()
                            .find_map(|h| h.strip_prefix("rs="))
                            .and_then(|v| v.split_once(','))
                            .map_or((0.0, 0.0), |(x, y)| {
                                (x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0))
                            }),
                        pen: held.contains(&"lt"),
                        spin: held.contains(&"lb"),
                        menu: held.contains(&"y"),
                        toggle: held.contains(&"r3"),
                        confirm: a,
                        back: b,
                        menu_screen: !nds.touch_screen_is_3d(),
                        banner: nds.touch_screen_is_banner(),
                        train: opts.train_active.as_ref().is_some_and(|f| f(&nds)),
                        message: opts.message_active.as_ref().is_some_and(|f| f(&nds)),
                        shake: opts.shake_active.as_ref().is_some_and(|f| f(&nds)),
                        lever_up: held.contains(&"rt"),
                        lever_down: held.contains(&"lt"),
                        whistle: held.contains(&"rb"),
                        alt: held.contains(&"sel"),
                        blow: held.contains(&"x"),
                        ..Default::default()
                    };
                    let o = pad.frame(&i);
                    if let (Some(id), Some(f)) = (o.activate, opts.activate.as_mut()) {
                        f(&mut nds, id);
                    }
                    if let (Some(cmd), Some(f)) = (o.train.as_ref(), opts.train.as_mut()) {
                        f(&mut nds, cmd);
                    }
                    nds.set_mic_blow(o.blow);
                    match opts.pen.as_mut() {
                        Some(pen) => {
                            pen(&mut nds, o.touch);
                            if let Some(f) = opts.item.as_mut() {
                                item_at = f(&mut nds, &o.item);
                            }
                            nds.set_input(o.keys, None);
                        }
                        None => nds.set_input(o.keys, o.touch),
                    }
                    nds.run_frame();
                    abuf.clear();
                    nds.drain_audio(&mut abuf);
                    if opts.wav.is_some() || rec {
                        wav_data.extend_from_slice(&abuf);
                    }
                    frames += 1;
                    if let Some(p) = opts.hotspots.as_mut() {
                        spots = p(&mut nds);
                        pad.set_hotspots(&spots);
                    }
                    if let Some(p) = opts.link.as_mut() {
                        link_at = p(&nds);
                        pad.set_link(link_at);
                    }
                    if opts.pad.block_arrows {
                        arrows = crate::arrows::detect(
                            &nds.debug_peek(nds::CpuId::Arm9, 0x0700_0000, 0x400),
                            link_at,
                        );
                        pad.set_arrows(&arrows);
                    }
                    out = format!("focus={:?} touch={:?} keys={:#x} activate={:?} train={:?} message={} cursor={:?} itempen={item_at:?}", o.focus.map(|f| (f.x0, f.y0, f.x1, f.y1)), o.touch, o.keys, o.activate, o.train, i.message, o.cursor);
                }
                println!("ok frame {frames} {out}");
            }
            ["link"] => println!("{link_at:?}"),
            ["arrows"] => println!(
                "{:?}",
                arrows
                    .iter()
                    .map(|a| (a.dir, a.rect.x0, a.rect.y0, a.rect.x1, a.rect.y1))
                    .collect::<Vec<_>>()
            ),
            ["hotspots"] => {
                let l: Vec<String> = spots
                    .iter()
                    .map(|h| {
                        format!(
                            "{},{},{},{}{}{}{}",
                            h.x0,
                            h.y0,
                            h.x1,
                            h.y1,
                            if h.back { ",back" } else { "" },
                            if h.modal { ",modal" } else { "" },
                            if h.id != 0 {
                                format!(",id={:x}", h.id)
                            } else {
                                String::new()
                            }
                        )
                    })
                    .collect();
                println!("{}", l.join(" "));
            }
            ["hshot", p, rest @ ..] => {
                // Screenshot with the hotspots outlined on the touch screen (optional focus index).
                let mut fb = nds.framebuffer().to_vec();
                crate::hotspot::draw_overlay(
                    &mut fb,
                    &spots,
                    rest.first().map(|f| num(f) as usize),
                );
                write_png(Path::new(p), &fb)?;
                println!("ok {}", spots.len());
            }
            ["shot", p] => {
                write_png(Path::new(p), nds.framebuffer())?;
                println!("ok");
            }
            ["poke", a, v, rest @ ..] => {
                let (a, v) = (num(a) as u32, num(v) as u32);
                match rest.first().map(|b| num(b)).unwrap_or(4) {
                    1 => nds.bus.write8(nds::CpuId::Arm9, a, v as u8),
                    2 => nds.bus.write16(nds::CpuId::Arm9, a, v as u16),
                    _ => nds.bus.write32(nds::CpuId::Arm9, a, v),
                }
                println!("ok");
            }
            ["peek", a, l] => {
                let b = nds.debug_peek(nds::CpuId::Arm9, num(a) as u32, num(l) as usize);
                println!(
                    "{}",
                    b.iter().map(|x| format!("{x:02x}")).collect::<String>()
                );
            }
            ["dump", p] => {
                // Both engines' regs + OAM and the last swapped 3D polygon list, to a text file.
                std::fs::write(p, nds.bus.debug_dump()).map_err(|e| e.to_string())?;
                println!("ok");
            }
            ["video"] => {
                println!("{}", nds.bus.debug_video());
            }
            ["spu"] => {
                println!("{}", nds.bus.debug_spu().replace('\n', ";"));
            }
            ["polytex", i, p] => {
                // Decoded texture of polygon i (see `dump`) as a PPM (alpha shown on black).
                match nds.bus.debug_poly_texture(num(i) as usize) {
                    Some((w, h, t)) => {
                        // RGB (alpha ignored) to PATH, alpha as a grey PPM to PATH.a.ppm
                        let mut o = format!("P6 {w} {h} 255\n").into_bytes();
                        let mut oa = o.clone();
                        for px in t {
                            for sh in [16, 8, 0] {
                                o.push(((px >> sh) & 0xFF) as u8);
                            }
                            oa.extend_from_slice(&[(px >> 24) as u8; 3]);
                        }
                        std::fs::write(format!("{p}.a.ppm"), oa).map_err(|e| e.to_string())?;
                        std::fs::write(p, o).map_err(|e| e.to_string())?;
                        println!("ok {w}x{h}");
                    }
                    None => println!("? no such textured polygon"),
                }
            }
            ["cartlog", on] => {
                nds.bus.debug_cart_trace(*on == "1");
                println!("ok");
            }
            ["wavstart"] => {
                rec = true;
                wav_data.clear();
                println!("ok");
            }
            ["wavstop", p] => {
                // Writes the audio produced since `wavstart` (32768 Hz stereo 16-bit) and prints its length in samples.
                rec = false;
                std::fs::write(p, wav_bytes(&wav_data)).map_err(|e| e.to_string())?;
                println!("ok {}", wav_data.len());
            }
            ["regs"] => {
                let f = |n: &str, c: &nds::cpu::Cpu| {
                    format!("{n} pc={:08x} cpsr={:08x} halted={} crashed={} r0-r12={:08x?} sp={:08x} lr={:08x}", c.r[15], c.cpsr, c.halted, c.crashed, &c.r[..13], c.r[13], c.r[14])
                };
                println!("{} | {}", f("arm9", &nds.arm9), f("arm7", &nds.arm7));
            }
            ["save", p] => {
                if let Some(d) = nds.take_save() {
                    write_save(Path::new(p), &d);
                }
                println!("ok");
            }
            #[cfg(unix)]
            ["snap", name] => {
                snapshot(name);
                println!("ok snap {name}");
            }
            #[cfg(unix)]
            ["restore", name] => {
                // On success this process exits and the woken snapshot (which replies "ok snap") takes over.
                if !restore(name) {
                    println!("? no snapshot {name}");
                }
            }
            #[cfg(not(unix))]
            ["snap", _] | ["restore", _] => println!("? snapshots need fork(): Unix only"),
            ["callfn", a, rest @ ..] => {
                let args: Vec<u32> = rest.iter().map(|x| num(x) as u32).collect();
                match nds.debug_call9(num(a) as u32, &args, 20_000_000) {
                    Some(r) => println!("ok r0={r:08x}"),
                    None => println!("? callfn did not return"),
                }
            }
            ["blog", on] => {
                // Block-entry histogram of the ARM9 (interpreter only): `blog 1` starts / clears it, `blog 0` stops it.
                nds.bus.block_log = if num(on) != 0 {
                    Some(Default::default())
                } else {
                    None
                };
                println!("ok");
            }
            ["blogdump"] => {
                // One line `pc:count;...` of the blocks entered since `blog 1` (the log is kept running).
                let out: String = nds
                    .bus
                    .block_log
                    .as_ref()
                    .map(|l| l.iter().map(|(pc, n)| format!("{pc:08x}:{n};")).collect())
                    .unwrap_or_default();
                println!("{out}");
            }
            ["watch", a, l] => {
                nds.bus.watch = Some(Box::new(nds::bus::Watch {
                    addr: num(a) as u32,
                    len: num(l) as u32,
                    pc: [0; 2],
                    lr: [0; 2],
                    sp: [0; 2],
                    log: Vec::new(),
                }));
                println!("ok");
            }
            ["watchlog"] => {
                // One line: cpu:pc:addr:value:size:cycles;... then clears the log.
                let mut out = String::new();
                if let Some(w) = nds.bus.watch.as_mut() {
                    for h in w.log.drain(..) {
                        out += &format!(
                            "{}:{:08x}:{:08x}:{:x}:{}:{}:{:08x}:{:08x};",
                            h.cpu as u8, h.pc, h.addr, h.value, h.size, h.cycles, h.lr, h.sp
                        );
                    }
                }
                println!("{out}");
            }
            ["rwatch", a, l] => {
                nds.bus.rwatch = Some(Box::new(nds::bus::Watch {
                    addr: num(a) as u32,
                    len: num(l) as u32,
                    pc: [0; 2],
                    lr: [0; 2],
                    sp: [0; 2],
                    log: Vec::new(),
                }));
                println!("ok");
            }
            ["rwatchlog"] => {
                // One line: cpu:pc:addr:lr;... of ARM data loads in the range, then clears the log.
                let mut out = String::new();
                if let Some(w) = nds.bus.rwatch.as_mut() {
                    for h in w.log.drain(..) {
                        out += &format!(
                            "{}:{:08x}:{:08x}:{:08x}:{};",
                            h.cpu as u8, h.pc, h.addr, h.lr, h.cycles
                        );
                    }
                }
                println!("{out}");
            }
            ["unrwatch"] => {
                nds.bus.rwatch = None;
                println!("ok");
            }
            ["unwatch"] => {
                nds.bus.watch = None;
                println!("ok");
            }
            ["quit"] => break,
            _ => println!("? {line}"),
        }
        let _ = std::io::stdout().flush();
    }
    if let (Some(p), Some(data)) = (&opts.save_path, nds.take_save()) {
        write_save(p, &data);
    }
    if let Some(p) = &opts.wav {
        std::fs::write(p, wav_bytes(&wav_data)).map_err(|e| e.to_string())?;
    }
    Ok(HeadlessSummary {
        frames,
        fb_hash: 0,
        audio_hash: 0,
        audio_frames: 0,
    })
}

pub fn run_headless(mut nds: nds::Nds, mut opts: HeadlessOpts) -> Result<HeadlessSummary, String> {
    if std::env::var("NDS_INTERACTIVE").is_ok() {
        return run_interactive(nds, &mut opts);
    }
    let mut script = match &opts.script {
        Some(p) => {
            let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
            Some(Script::parse(&t).map_err(|e| format!("{}: {e}", p.display()))?)
        }
        None => None,
    };
    if let Some(d) = &opts.dump_dir {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let mut audio_hash = FNV_INIT;
    let mut audio_frames = 0u64;
    let mut wav_data: Vec<i16> = Vec::new();
    let mut abuf: Vec<i16> = Vec::new();
    let t0 = Instant::now();
    // NDS_TRACE=K prints a one-line machine summary to stderr every K frames.
    let trace_every: Option<u64> = std::env::var("NDS_TRACE").ok().and_then(|v| v.parse().ok());
    // Debug cheats (see docs/playtest/CHEATS.md): NDS_POKE="frame:addr:value[:bytes],..." writes guest
    // memory (ARM9 view, bytes 1/2/4, default 4) before running that frame; NDS_PEEK="frame:addr:len,..."
    // prints guest memory as hex to stderr.
    let parse_u = |s: &str| {
        let s = s.trim();
        match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        }
    };
    let pokes: Vec<(u64, u32, u32, u32)> = std::env::var("NDS_POKE")
        .map(|v| {
            v.split(',')
                .filter_map(|e| {
                    let p: Vec<&str> = e.split(':').collect();
                    Some((
                        parse_u(p.first()?)?,
                        parse_u(p.get(1)?)? as u32,
                        parse_u(p.get(2)?)? as u32,
                        p.get(3).and_then(|b| parse_u(b)).unwrap_or(4) as u32,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let peeks: Vec<(u64, u32, usize)> = std::env::var("NDS_PEEK")
        .map(|v| {
            v.split(',')
                .filter_map(|e| {
                    let p: Vec<&str> = e.split(':').collect();
                    Some((
                        parse_u(p.first()?)?,
                        parse_u(p.get(1)?)? as u32,
                        parse_u(p.get(2)?)? as usize,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    // NDS_DUMP="frame:path,..." writes `debug_dump` after running that frame (3D list of that frame).
    let dumps: Vec<(u64, String)> = std::env::var("NDS_DUMP")
        .map(|v| {
            v.split(',')
                .filter_map(|e| {
                    Some((
                        parse_u(e.split_once(':')?.0)?,
                        e.split_once(':')?.1.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    nds.bus.debug_keep_3d(!dumps.is_empty());
    let mut t3d_log = Touch3dLog::open();
    for f in 0..opts.frames {
        for &(pf, a, v, b) in &pokes {
            if pf == f {
                match b {
                    1 => nds.bus.write8(nds::CpuId::Arm9, a, v as u8),
                    2 => nds.bus.write16(nds::CpuId::Arm9, a, v as u16),
                    _ => nds.bus.write32(nds::CpuId::Arm9, a, v),
                }
            }
        }
        for &(pf, a, l) in &peeks {
            if pf == f {
                eprintln!(
                    "peek f{f} {a:08x}: {:02x?}",
                    nds.debug_peek(nds::CpuId::Arm9, a, l)
                );
            }
        }
        if let Some(s) = script.as_mut() {
            let (k, t) = s.at(f);
            nds.set_input(k, t);
        }
        nds.run_frame();
        t3d_log.frame(f + 1, &nds);
        abuf.clear();
        nds.drain_audio(&mut abuf);
        for s in &abuf {
            audio_hash = fnv1a(audio_hash, &s.to_le_bytes());
        }
        audio_frames += (abuf.len() / 2) as u64;
        if opts.wav.is_some() {
            wav_data.extend_from_slice(&abuf);
        }
        let n = f + 1;
        for (df, path) in &dumps {
            if *df == n {
                let _ = std::fs::write(path, nds.bus.debug_dump());
            }
        }
        if let Some(k) = trace_every {
            if n % k == 0 {
                use nds::CpuId;
                if let Ok(d) = std::env::var("NDS_TRACE_VRAM") {
                    let (m, cnt) = nds.bus.debug_vram();
                    eprintln!("vramcnt={cnt:02x?}");
                    let _ = std::fs::write(format!("{d}/vram_{n:06}.bin"), m);
                }
                if std::env::var("NDS_TRACE_REGS").is_ok() {
                    eprintln!("{}", nds.bus.debug_2d_regs());
                }
                eprintln!(
                    "f{n} pc9={:08x} pc7={:08x} {} irq9={:x?}",
                    nds.debug_pc(CpuId::Arm9),
                    nds.debug_pc(CpuId::Arm7),
                    nds.bus.debug_video(),
                    nds.debug_irq(CpuId::Arm9)
                );
            }
        }
        if let Some(d) = &opts.dump_dir {
            let due = match opts.dump_every {
                Some(k) if k > 0 => n >= opts.dump_from && n % k == 0,
                _ => false,
            };
            if due || (opts.dump_every.is_none() && n == opts.frames) {
                write_png(&d.join(format!("frame_{n:06}.png")), nds.framebuffer())?;
            }
        }
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let mut fb_hash = FNV_INIT;
    for p in nds.framebuffer() {
        fb_hash = fnv1a(fb_hash, &p.to_le_bytes());
    }
    if let Some(p) = &opts.wav {
        let mut f = std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
        f.write_all(&wav_bytes(&wav_data))
            .map_err(|e| e.to_string())?;
    }
    if let (Some(p), Some(data)) = (&opts.save_path, nds.take_save()) {
        write_save(p, &data);
    }
    if opts.stats {
        println!(
            "emulated {} frames in {:.2}s = {:.1} fps",
            opts.frames,
            elapsed,
            opts.frames as f64 / elapsed.max(1e-9)
        );
    }
    let s = HeadlessSummary {
        frames: opts.frames,
        fb_hash,
        audio_hash,
        audio_frames,
    };
    println!(
        "frames={} fb_hash={:016x} audio_hash={:016x} audio_frames={}",
        s.frames, s.fb_hash, s.audio_hash, s.audio_frames
    );
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header() {
        let w = wav_bytes(&[1, -1, 2, -2]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 32768);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 8);
        assert_eq!(w.len(), 52);
    }
}
