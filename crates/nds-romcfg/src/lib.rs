//! ROM selection shared by the game repos (runtime and `build.rs`): which file to boot
//! (`config/local.toml`: `rom = "..."`) and which dumps are accepted (`config/rom.sha1`).
//!
//! `config/rom.sha1` has one accepted dump per line: `<sha1> <game code> [variant]` (`#` starts a
//! comment). The variant names how the dump differs from the retail ROM so the frontend can adapt
//! (see [`Variant`]); it defaults to `original`.
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};

/// How a dump differs from the retail ROM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Retail dump: Link can only be moved with the pen.
    Original,
    /// "D-Pad patched" dump: the game itself walks Link with the D-pad (and reads a few menu keys).
    Dpad,
}

impl Variant {
    pub fn parse(s: &str) -> Option<Variant> {
        match s {
            "original" => Some(Variant::Original),
            "dpad" => Some(Variant::Dpad),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Variant::Original => "original",
            Variant::Dpad => "dpad",
        }
    }
}

/// The ROM chosen by the local configuration, already verified.
#[derive(Debug)]
pub struct Rom {
    pub path: PathBuf,
    pub data: Vec<u8>,
    pub sha1: String,
    pub variant: Variant,
}

/// The ROM file: `NDS_ROM` (one-off override, handy to try another dump) or `rom = "..."` from
/// `config/local.toml`.
pub fn rom_path(root: &Path) -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("NDS_ROM") {
        return Ok(PathBuf::from(p));
    }
    let cfg = root.join("config/local.toml");
    let text = std::fs::read_to_string(&cfg).map_err(|e| {
        format!(
            "{}: {e} (copy config/local.example.toml to config/local.toml)",
            cfg.display()
        )
    })?;
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("rom"))
        .filter_map(|r| r.trim_start().strip_prefix('='))
        .map(|v| PathBuf::from(v.trim().trim_matches('"')))
        .next()
        .ok_or_else(|| format!("{}: missing `rom = \"...\"`", cfg.display()))
}

/// Accepted dumps of `config/rom.sha1`: `(sha1, variant)`.
pub fn accepted(root: &Path) -> Result<Vec<(String, Variant)>, String> {
    let file = root.join("config/rom.sha1");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut v = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let variant = match w.get(2) {
            None => Variant::Original,
            Some(s) => Variant::parse(s).ok_or_else(|| {
                format!(
                    "{}:{}: unknown variant `{s}` (original, dpad)",
                    file.display(),
                    n + 1
                )
            })?,
        };
        v.push((w[0].to_lowercase(), variant));
    }
    if v.is_empty() {
        return Err(format!("{}: no accepted SHA-1", file.display()));
    }
    Ok(v)
}

/// Loads the configured ROM and refuses it unless its SHA-1 is listed in `config/rom.sha1`.
pub fn load(root: &Path) -> Result<Rom, String> {
    let path = rom_path(root)?;
    let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sha1: String = Sha1::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let list = accepted(root)?;
    match list.iter().find(|(h, _)| *h == sha1) {
        Some(&(_, variant)) => Ok(Rom {
            path,
            data,
            sha1,
            variant,
        }),
        None => {
            let known: Vec<String> = list
                .iter()
                .map(|(h, v)| format!("{h} ({})", v.name()))
                .collect();
            Err(format!(
                "{}: SHA-1 {sha1} is not accepted; config/rom.sha1 lists: {}",
                path.display(),
                known.join(", ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nds_romcfg_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(d.join("config")).unwrap();
        d
    }

    #[test]
    fn variant_is_chosen_by_hash() {
        let d = tmp("a");
        std::fs::write(d.join("rom.nds"), b"hello").unwrap();
        // sha1("hello")
        let h = "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d";
        std::fs::write(
            d.join("config/local.toml"),
            format!("rom = \"{}\"\n", d.join("rom.nds").display()),
        )
        .unwrap();
        std::fs::write(
            d.join("config/rom.sha1"),
            format!("# c\n{} AZEE\n{h}  AZEE dpad\n", "0".repeat(40)),
        )
        .unwrap();
        let r = load(&d).unwrap();
        assert_eq!(r.variant, Variant::Dpad);
        std::fs::write(d.join("config/rom.sha1"), format!("{h} AZEE\n")).unwrap();
        assert_eq!(load(&d).unwrap().variant, Variant::Original);
        std::fs::write(
            d.join("config/rom.sha1"),
            format!("{} AZEE dpad\n", "1".repeat(40)),
        )
        .unwrap();
        assert!(load(&d).unwrap_err().contains("not accepted"));
        std::fs::write(d.join("config/rom.sha1"), format!("{h} AZEE bogus\n")).unwrap();
        assert!(load(&d).unwrap_err().contains("unknown variant"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
