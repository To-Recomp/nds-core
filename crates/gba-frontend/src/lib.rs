//! Window, audio and headless runner for `gba::Gba`.
pub mod headless;
pub mod input;
pub mod language;
#[cfg(feature = "plain-window")]
pub mod pad;
pub mod repl;
pub mod windowed;

pub use headless::{run_headless, HeadlessOpts};
pub use input::{Poke, Script};
pub use language::{Language, LanguageHook};
pub use repl::run_repl;
pub use windowed::{run_windowed, WindowOpts};

pub const FB_W: usize = gba::WIDTH;
pub const FB_H: usize = gba::HEIGHT;
/// GBA frame rate: 16 777 216 Hz / 280 896 cycles.
pub const FPS: f64 = 16_777_216.0 / 280_896.0;

pub fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}
pub const FNV_INIT: u64 = 0xcbf29ce484222325;
