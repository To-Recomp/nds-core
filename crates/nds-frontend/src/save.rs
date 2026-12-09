//! `.sav` handling.
use std::path::{Path, PathBuf};

/// `.sav` next to the ROM (same stem).
pub fn save_path_for(rom: &Path) -> PathBuf {
    rom.with_extension("sav")
}

pub fn load_save(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

/// Atomic-ish write (temp file + rename).
pub fn write_save(path: &Path, data: &[u8]) {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let res = std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, path));
    if let Err(e) = res {
        eprintln!("failed to write save {}: {e}", path.display());
    }
}
