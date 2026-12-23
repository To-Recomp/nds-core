//! Prints what the gamepad mapper outputs (changes only) for 20 s: `cargo run --example padtest`.
use nds_frontend::gamepad::Gamepad;
use std::time::{Duration, Instant};

fn main() {
    let mut pad = Gamepad::new(Default::default());
    let t0 = Instant::now();
    let mut last = None;
    while t0.elapsed() < Duration::from_secs(20) {
        let o = pad.poll(false, false, false);
        if last != Some(o) {
            println!(
                "{:6.2}s keys={:#06x} touch={:?} blow={} cursor={:?}",
                t0.elapsed().as_secs_f32(),
                o.keys,
                o.touch,
                o.blow,
                o.cursor
            );
            last = Some(o);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}
