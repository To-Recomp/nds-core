//! Runs one ROM headless twice, interpreter-only and with the generated provider (lifted at build
//! time from `NDS_ROM`), and reports fps of both plus whether the outputs are identical.
//! `lift-smoke <rom.nds> [--frames N] [--script keys.txt] [--only interp|lifted]`
use nds_frontend::input::Script;
use nds_frontend::{fnv1a, FNV_INIT};
use std::time::Instant;

use lift_smoke::generated;

/// Counts provider hits/misses (a miss means the interpreter runs until the next discontinuity).
#[derive(Default)]
struct Counting {
    hits: [std::cell::Cell<u64>; 2],
    misses: [std::cell::Cell<u64>; 2],
    miss_pages: std::cell::RefCell<std::collections::HashMap<(usize, u32, u64), u64>>,
}
struct CountingProvider(std::rc::Rc<Counting>, generated::Lifted);
impl nds::CodeProvider for CountingProvider {
    fn find(&self, cpu: nds::CpuId, pc: u32, page_hash: u64) -> Option<nds::BlockFn> {
        let r = self.1.find(cpu, pc, page_hash);
        let c = &self.0;
        let i = cpu as usize;
        if r.is_some() {
            c.hits[i].set(c.hits[i].get() + 1)
        } else {
            c.misses[i].set(c.misses[i].get() + 1);
            *c.miss_pages
                .borrow_mut()
                .entry((i, pc, page_hash))
                .or_default() += 1;
        }
        r
    }
}

/// Cycle-accounting provider (`LIFT_SMOKE_PROF=1`): TSC spent in the lookup and in block bodies.
mod prof {
    use std::cell::Cell;
    thread_local! {
        pub static CUR: Cell<Option<nds::BlockFn>> = const { Cell::new(None) };
        pub static FIND: Cell<u64> = const { Cell::new(0) };
        pub static BODY: Cell<u64> = const { Cell::new(0) };
        pub static NBLK: Cell<u64> = const { Cell::new(0) };
    }
    #[inline(always)]
    pub fn tsc() -> u64 {
        unsafe { core::arch::x86_64::_rdtsc() }
    }
    pub fn trampoline(c: &mut nds::cpu::Cpu, b: &mut nds::bus::Bus) -> u32 {
        let f = CUR.with(|x| x.take()).unwrap();
        let t = tsc();
        let r = f(c, b);
        BODY.with(|x| x.set(x.get() + tsc() - t));
        NBLK.with(|x| x.set(x.get() + 1));
        r
    }
}
struct ProfProvider(generated::Lifted);
impl nds::CodeProvider for ProfProvider {
    fn find(&self, cpu: nds::CpuId, pc: u32, page_hash: u64) -> Option<nds::BlockFn> {
        let t = prof::tsc();
        let r = self.0.find(cpu, pc, page_hash);
        prof::FIND.with(|x| x.set(x.get() + prof::tsc() - t));
        let f = r?;
        prof::CUR.with(|c| c.set(Some(f)));
        Some(prof::trampoline)
    }
}

struct Run {
    secs: f64,
    fb_hash: u64,
    audio_hash: u64,
    cycles: u64,
    /// Seconds per frame with both CPUs frozen (video/audio/timers only), measured at the end.
    dev_per_frame: f64,
}

fn run(
    rom: &[u8],
    frames: u64,
    script: &Option<String>,
    lifted: bool,
    count: bool,
    dump: &Option<String>,
) -> Run {
    let mut nds = nds::Nds::new(rom.to_vec(), None);
    let counting = std::rc::Rc::new(Counting::default());
    let prof_on = lifted && std::env::var_os("LIFT_SMOKE_PROF").is_some();
    let tsc0 = prof::tsc();
    if prof_on {
        nds.set_code_provider(Box::new(ProfProvider(generated::Lifted::default())));
    } else if lifted && count {
        nds.set_code_provider(Box::new(CountingProvider(
            counting.clone(),
            generated::Lifted::default(),
        )));
    } else if lifted {
        nds.set_code_provider(Box::new(generated::Lifted::default()));
    }
    let mut script = script
        .as_ref()
        .map(|t| Script::parse(t).expect("script parse"));
    let mut audio_hash = FNV_INIT;
    let mut abuf = Vec::new();
    let t0 = Instant::now();
    for f in 0..frames {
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
    }
    let secs = t0.elapsed().as_secs_f64();
    if prof_on {
        let tot = (prof::tsc() - tsc0) as f64;
        let (f, b, n) = (
            prof::FIND.with(|x| x.get()) as f64,
            prof::BODY.with(|x| x.get()) as f64,
            prof::NBLK.with(|x| x.get()),
        );
        println!("  prof: lookups {:.1}% of run, block bodies {:.1}% ({} blocks, {:.0} tsc/block body); rest = interpreter, devices, dispatch", f / tot * 100.0, b / tot * 100.0, n, b / n.max(1) as f64);
    }
    if lifted && count {
        let g = |c: &[std::cell::Cell<u64>; 2], i: usize| c[i].get();
        println!(
            "  provider lookups: arm9 {} hit / {} miss, arm7 {} hit / {} miss",
            g(&counting.hits, 0),
            g(&counting.misses, 0),
            g(&counting.hits, 1),
            g(&counting.misses, 1)
        );
        let mut v: Vec<_> = counting
            .miss_pages
            .borrow()
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        for ((cpu, page, hash), n) in v.iter().take(12) {
            println!(
                "    miss: arm{} pc {:#010x} hash {:016x}: {} lookups",
                if *cpu == 0 { 9 } else { 7 },
                page,
                hash,
                n
            );
        }
    }
    if let Some(d) = dump {
        std::fs::create_dir_all(d).unwrap();
        nds_frontend::headless::write_png(
            &std::path::Path::new(d).join(if lifted {
                "recompiled.png"
            } else {
                "interpreter.png"
            }),
            nds.framebuffer(),
        )
        .unwrap();
    }
    let mut fb_hash = FNV_INIT;
    for p in nds.framebuffer() {
        fb_hash = fnv1a(fb_hash, &p.to_le_bytes());
    }
    let cycles = nds.bus.cycles;
    nds.arm9.crashed = true;
    nds.arm7.crashed = true;
    let n = (frames / 4).clamp(10, 100);
    let t1 = Instant::now();
    for _ in 0..n {
        nds.run_frame();
        abuf.clear();
        nds.drain_audio(&mut abuf);
    }
    let dev_per_frame = t1.elapsed().as_secs_f64() / n as f64;
    Run {
        secs,
        fb_hash,
        audio_hash,
        cycles,
        dev_per_frame,
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut dump = None::<String>;
    let (mut rom, mut frames, mut script, mut only) = (None, 600u64, None, None::<String>);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--frames" => {
                frames = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .expect("--frames N")
            }
            "--script" => script = args.next(),
            "--only" => only = args.next(),
            "--dump" => dump = args.next(),
            _ => rom = Some(a),
        }
    }
    let path = rom
        .or_else(|| std::env::var("NDS_ROM").ok())
        .expect("usage: lift-smoke <rom.nds> [--frames N] [--script FILE] [--only interp|lifted]");
    let data = std::fs::read(&path).expect("read rom");
    let script = script.map(|p| std::fs::read_to_string(&p).expect("script"));
    println!(
        "generated provider: {} blocks ({})",
        generated::BLOCKS,
        lift_smoke::REPORT
    );
    let mut results = Vec::new();
    for lifted in [false, true] {
        if only.as_deref() == Some(if lifted { "interp" } else { "lifted" }) {
            continue;
        }
        let r = run(
            &data,
            frames,
            &script,
            lifted,
            std::env::var_os("LIFT_SMOKE_COUNT").is_some(),
            &dump,
        );
        println!(
            "{:>11}: {frames} frames in {:.2}s = {:.1} fps  (fb {:016x} audio {:016x} cycles {})",
            if lifted { "recompiled" } else { "interpreter" },
            r.secs,
            frames as f64 / r.secs,
            r.fb_hash,
            r.audio_hash,
            r.cycles
        );
        println!(
            "{:>11}  cpu share: {:.2}s of {:.2}s (devices alone {:.2} ms/frame)",
            "",
            (r.secs - r.dev_per_frame * frames as f64).max(0.0),
            r.secs,
            r.dev_per_frame * 1e3
        );
        results.push(r);
    }
    if let [a, b] = &results[..] {
        let cpu = |r: &Run| (r.secs - r.dev_per_frame * frames as f64).max(1e-9);
        println!("cpu-only speedup x{:.2}", cpu(a) / cpu(b));
        println!(
            "speedup x{:.2}; outputs {}",
            a.secs / b.secs,
            if a.fb_hash == b.fb_hash && a.audio_hash == b.audio_hash {
                "identical"
            } else {
                "DIFFER"
            }
        );
    }
}
