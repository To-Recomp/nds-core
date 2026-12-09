//! The recompiled provider for the ROM named by `NDS_ROM` at build time (see `build.rs`).
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/gen/lifted.rs"));
}
pub use generated::{Lifted, BLOCKS};
pub const REPORT: &str = env!("LIFT_SMOKE_REPORT");
