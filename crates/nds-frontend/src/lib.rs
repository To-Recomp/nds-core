//! Window / audio / input / headless frontend for `nds::Nds`. See docs/DESIGN.md.
//!
//! Game crates attach their `CodeProvider` with `nds.set_code_provider(..)` and then call
//! [`run_windowed`] or [`run_headless`].
pub mod arrows;
pub mod audio;
pub mod focus;
pub mod gamepad;
pub mod headless;
pub mod hotspot;
pub mod input;
pub mod link;
pub mod player;
pub mod resample;
pub mod save;
pub mod states;
#[cfg(feature = "plain-window")]
pub mod windowed;

pub use gamepad::{
    ItemCmd, ItemFn, MessageActiveFn, PadProfile, ShakeActiveFn, TrainActiveFn, TrainCmd, TrainDir,
    TrainFn,
};
pub use headless::{run_headless, HeadlessOpts, HeadlessSummary};
pub use hotspot::{ActivateFn, Hotspot, HotspotProvider, PenFn};
pub use link::LinkProvider;
#[cfg(feature = "plain-window")]
pub use windowed::{run_windowed, WindowOpts};

/// Framebuffer geometry: 256x384, top screen first.
pub const FB_W: usize = 256;
pub const FB_H: usize = 384;
/// Native audio rate produced by `Nds::drain_audio`.
pub const AUDIO_RATE: u32 = 32768;
/// DS frame rate: 67.028 MHz / 2 / (355*6*263).
pub const FPS: f64 = 33_513_982.0 / (2130.0 * 263.0);

/// FNV-1a 64 over bytes, used for the summary hashes.
pub fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}
pub const FNV_INIT: u64 = 0xcbf29ce484222325;
