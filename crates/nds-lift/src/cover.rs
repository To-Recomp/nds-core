//! `nds-lift cover`: boots the ROM in the interpreter and checks every dispatch point (the places where
//! the core would ask the code provider) against the keys the generator would emit. Reports the share
//! of lifted dispatches and the top misses, split into "no block at this pc" and "page content differs
//! from the ROM image". Fast feedback for discovery work: no rustc involved.

use crate::{gen, rom};
use nds::bus::page_hash;
use nds::{CpuId, Nds};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

#[derive(Default)]
struct Acc {
    total: [u64; 2],
    hit: [u64; 2],
    no_block: HashMap<(usize, u32), u64>,
    bad_page: HashMap<(usize, u32), u64>,
    unmanaged: [u64; 2],
}

pub fn run(rom: &rom::Rom, rom_bytes: &[u8], frames: usize, opts: &gen::Options) -> String {
    let keys: HashSet<(bool, u32, u64)> = gen::lifted_keys(rom, opts).into_iter().collect();
    let pcs: HashSet<(bool, u32)> = keys.iter().map(|k| (k.0, k.1)).collect();
    let mut nds = Nds::new(rom_bytes.to_vec(), None);
    let acc = Rc::new(RefCell::new(Acc::default()));
    let a2 = acc.clone();
    let bus_ptr = &nds.bus as *const nds::bus::Bus;
    let mut cache: HashMap<(usize, u32), (u64, u64)> = HashMap::new(); // page -> (instr epoch, hash)
    let mut tick = 0u64;
    nds.bus.trace = Some(Box::new(move |id, pc, _r, _cpsr| {
        let c = id as usize;
        let mut a = a2.borrow_mut();
        a.total[c] += 1;
        let page = (pc & !1) >> 12;
        // only RAM the provider manages (main RAM / WRAM): 0x02xxxxxx, 0x03xxxxxx
        if !matches!(pc >> 24, 2 | 3) {
            a.unmanaged[c] += 1;
            return;
        }
        if !pcs.contains(&(c == 1, pc)) {
            *a.no_block.entry((c, pc)).or_default() += 1;
            return;
        }
        tick += 1;
        let e = cache.entry((c, page)).or_insert((0, 0));
        if e.0 == 0 || tick - e.0 > 2000 {
            // SAFETY: read-only peek while the emulator is between instructions.
            let bus = unsafe { &*bus_ptr };
            let bytes = bus.debug_peek_bytes(id, page << 12, 4096);
            *e = (tick, page_hash(&bytes));
        }
        if keys.contains(&(c == 1, pc, e.1)) {
            a.hit[c] += 1;
        } else {
            *a.bad_page.entry((c, pc)).or_default() += 1;
        }
    }));
    for _ in 0..frames {
        nds.run_frame();
    }
    let a = acc.borrow();
    let mut s = String::new();
    for (c, name) in [(0usize, "ARM9"), (1, "ARM7")] {
        let managed = a.total[c] - a.unmanaged[c];
        let _ = writeln!(
            s,
            "{name}: {} dispatches, {} outside managed RAM (ITCM/BIOS/..), {} lifted of {} managed = {:.2}%",
            a.total[c],
            a.unmanaged[c],
            a.hit[c],
            managed,
            100.0 * a.hit[c] as f64 / managed.max(1) as f64
        );
    }
    for (title, m) in [
        ("no block at pc", &a.no_block),
        ("page content differs from image", &a.bad_page),
    ] {
        let mut v: Vec<_> = m.iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(*x.1));
        let _ = writeln!(s, "top misses, {title}:");
        for ((c, pc), n) in v.iter().take(12) {
            let _ = writeln!(
                s,
                "  arm{} {:#010x}: {}",
                if *c == 0 { 9 } else { 7 },
                pc,
                n
            );
        }
    }
    let _ = CpuId::Arm9;
    s
}
