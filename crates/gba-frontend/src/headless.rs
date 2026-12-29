//! Unthrottled headless runner: PNG dumps, input scripts, WAV output, summary hashes.
use crate::input::{Poke, Script};
use crate::{fnv1a, FB_H, FB_W, FNV_INIT};
use nds_frontend::save::write_save;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Default)]
pub struct HeadlessOpts {
    pub frames: u64,
    pub dump_every: Option<u64>,
    pub dump_dir: Option<PathBuf>,
    pub dump_from: u64,
    pub script: Option<PathBuf>,
    pub wav: Option<PathBuf>,
    pub stats: bool,
    pub save_path: Option<PathBuf>,
    /// Verify every N-th recompiled block against the interpreter (0 = off). Failures make the run fail.
    pub verify_every: u64,
    /// Write the executed ROM instruction runs here (`gba::Gba::coverage_text`); the machine must run interpreted.
    pub coverage: Option<PathBuf>,
    /// Write one line per frame (`frame fb_hash audio_hash`, hashes of that frame only) here: diff two runs to find the
    /// first frame where, e.g., recompiled and interpreted execution part ways.
    pub hash_log: Option<PathBuf>,
    /// Write `cycles pc cpsr r0 r1` at the start of every CPU slice here (debugging aid, big files).
    pub slice_log: Option<PathBuf>,
    /// `--poke`: work-RAM bytes written before the given frame runs (cheating to reach game states).
    pub pokes: Vec<Poke>,
    /// `--load-state`: restore this save state before the first frame (script and poke frames count from there).
    pub load_state: Option<PathBuf>,
    /// `--save-state`: write a save state after this frame (1-based) of the run, once its sound was taken.
    pub save_state: Option<(u64, PathBuf)>,
    /// `--language`: the game's language code and where the game keeps it (see [`crate::language`]).
    pub language: Option<(crate::LanguageHook, String)>,
    /// `--quality`: internal resolution 1..=4 and the wide aspect: what the dumped pictures show (the hashes stay the console's).
    pub quality: (usize, bool),
}

pub fn write_png(path: &Path, fb: &[u32]) -> Result<(), String> {
    write_png_sized(path, fb, FB_W, FB_H)
}

/// Write `width` x `height` pixels of `fb` as an RGB PNG.
pub fn write_png_sized(path: &Path, fb: &[u32], width: usize, height: usize) -> Result<(), String> {
    let mut rgb = Vec::with_capacity(width * height * 3);
    for &p in fb.iter().take(width * height) {
        rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
    }
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), width as u32, height as u32);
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
    v.extend_from_slice(&gba::SAMPLE_RATE.to_le_bytes());
    v.extend_from_slice(&(gba::SAMPLE_RATE * 4).to_le_bytes());
    v.extend_from_slice(&4u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Returns (frame-buffer hash, audio hash) of the whole run.
pub fn run_headless(mut gba: gba::Gba, o: HeadlessOpts) -> Result<(u64, u64), String> {
    if o.verify_every > 0 {
        gba.enable_verify(o.verify_every);
    }
    if o.coverage.is_some() {
        gba.enable_coverage();
    }
    if o.slice_log.is_some() {
        gba.slice_log = Some(String::new());
    }
    let mut script = match &o.script {
        Some(p) => Some(Script::parse(
            &std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        )?),
        None => None,
    };
    if let Some(d) = &o.dump_dir {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let mut o = o;
    gba.set_quality(o.quality.0, o.quality.1);
    let mut language = crate::Language::new(o.language.as_ref().map(|l| l.0));
    if let Some((_, code)) = &o.language {
        language.set(code);
    }
    if let Some(p) = &o.load_state {
        let d = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        gba.load_state(&d)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        language.state_loaded();
    }
    o.pokes.sort_by_key(|p| p.frame);
    let mut next_poke = 0;
    let (mut fh, mut ah) = (FNV_INIT, FNV_INIT);
    let mut log = String::new();
    let mut audio: Vec<i16> = Vec::new();
    let mut buf: Vec<i16> = Vec::new();
    let t0 = Instant::now();
    for f in 1..=o.frames {
        while next_poke < o.pokes.len() && o.pokes[next_poke].frame <= f {
            let p = o.pokes[next_poke];
            gba.bus.write8(p.addr, p.val);
            next_poke += 1;
        }
        let extra = language.before_frame(&mut gba);
        if let Some(s) = script.as_mut() {
            gba.set_keys(s.keys_at(f) | extra);
        } else {
            gba.set_keys(extra);
        }
        gba.run_frame();
        let mut fh1 = FNV_INIT;
        for p in gba.frame() {
            fh = fnv1a(fh, &p.to_le_bytes());
            if o.hash_log.is_some() {
                fh1 = fnv1a(fh1, &p.to_le_bytes());
            }
        }
        buf.clear();
        gba.drain_audio(&mut buf);
        let mut ah1 = FNV_INIT;
        for s in &buf {
            ah = fnv1a(ah, &s.to_le_bytes());
            if o.hash_log.is_some() {
                ah1 = fnv1a(ah1, &s.to_le_bytes());
            }
        }
        if o.hash_log.is_some() {
            use std::fmt::Write;
            let _ = writeln!(log, "{f} {fh1:016x} {ah1:016x}");
        }
        if o.wav.is_some() {
            audio.extend_from_slice(&buf);
        }
        if let Some((at, p)) = &o.save_state {
            if *at == f {
                std::fs::write(p, gba.save_state()).map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
        if let Some(d) = &o.dump_dir {
            let due = match o.dump_every {
                Some(k) => f % k == 0,
                None => f == o.frames,
            };
            if due && f >= o.dump_from {
                let path = d.join(format!("frame_{f:06}.png"));
                match gba.hq_frame() {
                    Some((px, w, h)) => write_png_sized(&path, px, w, h)?,
                    None => write_png(&path, gba.frame())?,
                }
            }
        }
    }
    if let (Some(p), Some(l)) = (&o.slice_log, &gba.slice_log) {
        std::fs::write(p, l).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    if let Some(p) = &o.hash_log {
        std::fs::write(p, &log).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    if let Some(p) = &o.wav {
        std::fs::write(p, wav_bytes(&audio)).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    if gba.bus.save_dirty() {
        if let (Some(p), Some(s)) = (&o.save_path, gba.save_data()) {
            write_save(p, s);
        }
    }
    if let Some(p) = &o.coverage {
        std::fs::write(p, gba.coverage_text()).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    if o.stats {
        let dt = t0.elapsed().as_secs_f64();
        eprintln!(
            "{} frames in {dt:.2}s ({:.1} fps), pc={:08x}",
            o.frames,
            o.frames as f64 / dt,
            gba.cpu.r[15]
        );
        let st = gba.stats;
        eprintln!(
            "lifted: {:.1} % of CPU cycles ({} blocks run); interpreter: {} instructions ({} from ROM, {} from RAM)",
            100.0 * st.lifted_share(),
            st.lifted_blocks,
            st.interp_steps,
            st.interp_rom_steps,
            st.interp_steps - st.interp_rom_steps
        );
    }
    if let Some(v) = gba.verify_report() {
        println!(
            "verify: {} blocks run, {} checked, {} mismatches",
            v.blocks,
            v.checked,
            v.failures.len()
        );
        for f in &v.failures {
            println!("  {f}");
        }
        if !v.failures.is_empty() {
            return Err("recompiled blocks differ from the interpreter".into());
        }
    }
    println!("frames={} fb_hash={fh:016x} audio_hash={ah:016x}", o.frames);
    Ok((fh, ah))
}
