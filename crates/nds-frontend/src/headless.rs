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

pub fn run_headless(mut nds: nds::Nds, opts: HeadlessOpts) -> Result<HeadlessSummary, String> {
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
    for f in 0..opts.frames {
        if let Some(s) = script.as_mut() {
            let (k, t) = s.at(f);
            nds.set_input(k, t);
        }
        nds.run_frame();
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
        f.write_all(&wav_bytes(&wav_data)).map_err(|e| e.to_string())?;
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
    let s = HeadlessSummary { frames: opts.frames, fb_hash, audio_hash, audio_frames };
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
