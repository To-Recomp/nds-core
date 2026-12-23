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

use std::sync::{Arc, Condvar, Mutex};

struct Slot {
    pending: Option<Vec<u8>>,
    closed: bool,
}

/// Background save writer: `submit` never blocks on I/O; only the newest pending image is written
/// (latest wins). Dropping it writes any pending image and joins the thread.
pub struct SaveWriter {
    shared: Arc<(Mutex<Slot>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SaveWriter {
    pub fn new(path: PathBuf) -> Self {
        let shared = Arc::new((
            Mutex::new(Slot {
                pending: None,
                closed: false,
            }),
            Condvar::new(),
        ));
        let s = shared.clone();
        let thread = std::thread::spawn(move || loop {
            let data = {
                let (m, cv) = &*s;
                let mut g = m.lock().unwrap();
                while g.pending.is_none() && !g.closed {
                    g = cv.wait(g).unwrap();
                }
                match g.pending.take() {
                    Some(d) => d,
                    None => return,
                }
            };
            write_save(&path, &data);
        });
        SaveWriter {
            shared,
            thread: Some(thread),
        }
    }

    pub fn submit(&self, data: Vec<u8>) {
        let (m, cv) = &*self.shared;
        m.lock().unwrap().pending = Some(data);
        cv.notify_one();
    }
}

impl Drop for SaveWriter {
    fn drop(&mut self) {
        {
            let (m, cv) = &*self.shared;
            m.lock().unwrap().closed = true;
            cv.notify_one();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
