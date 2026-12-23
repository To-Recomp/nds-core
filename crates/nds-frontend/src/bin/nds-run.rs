use nds_frontend::save::{load_save, save_path_for};
use nds_frontend::{run_headless, run_windowed, HeadlessOpts, WindowOpts};
use std::path::PathBuf;

const USAGE: &str =
    "usage: nds-run <rom.nds> [--headless] [--frames N] [--dump-every K] [--dump-from N] \
[--dump-dir DIR | --dump-frames DIR] [--script FILE] [--wav FILE] [--stats] [--no-audio] \
[--scale N] [--fullscreen] [--save FILE]";

fn main() {
    if let Err(e) = real_main() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut rom: Option<PathBuf> = None;
    let mut headless = false;
    let mut h = HeadlessOpts {
        frames: 600,
        ..Default::default()
    };
    let mut w = WindowOpts::default();
    let mut save: Option<PathBuf> = None;
    let mut frames_given = false;
    while let Some(a) = args.next() {
        let mut val = |n: &str| args.next().ok_or(format!("{n} needs a value\n{USAGE}"));
        match a.as_str() {
            "--headless" => headless = true,
            "--frames" => {
                h.frames = val("--frames")?.parse().map_err(|_| "bad --frames")?;
                frames_given = true;
            }
            "--dump-every" => {
                h.dump_every = Some(
                    val("--dump-every")?
                        .parse()
                        .map_err(|_| "bad --dump-every")?,
                )
            }
            "--dump-from" => {
                h.dump_from = val("--dump-from")?.parse().map_err(|_| "bad --dump-from")?
            }
            "--dump-dir" | "--dump-frames" => h.dump_dir = Some(val("--dump-dir")?.into()),
            "--script" => h.script = Some(val("--script")?.into()),
            "--wav" => h.wav = Some(val("--wav")?.into()),
            "--stats" => {
                h.stats = true;
                w.stats = true;
            }
            "--no-audio" => w.no_audio = true,
            "--fullscreen" => w.fullscreen = true,
            "--scale" => w.scale = val("--scale")?.parse().map_err(|_| "bad --scale")?,
            "--save" => save = Some(val("--save")?.into()),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}\n{USAGE}")),
            _ => rom = Some(a.into()),
        }
    }
    let rom = rom.ok_or(USAGE)?;
    // Dump/script/wav imply headless.
    if h.dump_dir.is_some() || h.script.is_some() || h.wav.is_some() || frames_given {
        headless = true;
    }
    let data = std::fs::read(&rom).map_err(|e| format!("{}: {e}", rom.display()))?;
    let save_path = save.unwrap_or_else(|| save_path_for(&rom));
    let nds = nds::Nds::new(data, load_save(&save_path));
    if headless {
        h.save_path = Some(save_path);
        run_headless(nds, h)?;
        Ok(())
    } else {
        w.title = rom
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "nds".into());
        w.save_path = Some(save_path);
        run_windowed(nds, w)
    }
}
