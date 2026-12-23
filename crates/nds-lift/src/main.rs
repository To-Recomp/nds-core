//! `nds-lift gen <rom> <out_dir> [--max-blocks N] [--no-heuristics] [--no-overlays] [--no-arm7] [--blocks-per-file N]`
//! `nds-lift gba-gen <rom.gba> <out_dir> [--max-blocks N] [--no-heuristics] [--blocks-per-file N]` (Game Boy Advance)
//! `nds-lift info <rom>`
//! `nds-lift cover <rom> --frames N` (interpreter dispatch coverage by the lifted set, no rustc)
//! `nds-lift verify <rom> --frames N [--max-blocks N] [--work DIR]`
use nds_lift::{cover, gen, rom, verify};
use std::path::PathBuf;
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!("usage: nds-lift gen <rom.nds> <out_dir> [--max-blocks N] [--no-heuristics] [--no-overlays] [--no-arm7] [--blocks-per-file N]\n       nds-lift gba-gen <rom.gba> <out_dir> [--max-blocks N] [--no-heuristics] [--blocks-per-file N]\n       nds-lift info <rom.nds>\n       nds-lift cover <rom.nds> --frames N\n       nds-lift verify <rom.nds> --frames N [--max-blocks N] [--work DIR]");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    let mut pos = Vec::new();
    let mut opts = gen::Options::default();
    let (mut frames, mut work) = (60usize, None::<PathBuf>);
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        let mut val = || {
            i += 1;
            args.get(i).cloned().unwrap_or_default()
        };
        match a.as_str() {
            "--max-blocks" => opts.max_blocks = val().parse().ok(),
            "--blocks-per-file" => opts.blocks_per_file = val().parse().unwrap_or(600),
            "--frames" => frames = val().parse().unwrap_or(60),
            "--work" => work = Some(PathBuf::from(val())),
            "--no-heuristics" => opts.heuristics = false,
            "--no-overlays" => opts.overlays = false,
            "--no-arm7" => opts.arm7 = false,
            s if s.starts_with("--") => return usage(),
            _ => pos.push(a.clone()),
        }
        i += 1;
    }
    let Some(rom_path) = pos.first() else {
        return usage();
    };
    if cmd == "gba-gen" {
        let Some(out) = pos.get(1) else {
            return usage();
        };
        let bytes = match std::fs::read(rom_path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{rom_path}: {e}");
                return ExitCode::FAILURE;
            }
        };
        return match gen::generate_gba(&bytes, std::path::Path::new(out), &opts) {
            Ok(r) => {
                print!("{r}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("gba-gen: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let bytes = match std::fs::read(rom_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{rom_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rom = match rom::Rom::parse(&bytes) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("rom: {e}");
            return ExitCode::FAILURE;
        }
    };
    match cmd.as_str() {
        "info" => {
            print!("{}", rom.info());
            ExitCode::SUCCESS
        }
        "gen" => {
            let Some(out) = pos.get(1) else {
                return usage();
            };
            match gen::generate(&rom, std::path::Path::new(out), &opts) {
                Ok(r) => {
                    print!("{r}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("gen: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "cover" => {
            print!("{}", cover::run(&rom, &bytes, frames, &opts));
            ExitCode::SUCCESS
        }
        "verify" => match verify::run(&rom, rom_path, frames, &opts, work) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("verify: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}
