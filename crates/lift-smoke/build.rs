//! Lifts the ROM named by `NDS_ROM` (build time) into `OUT_DIR/gen`; never committed.
//! Optional: `NDS_LIFT_MAX_BLOCKS`, `NDS_LIFT_NO_OVERLAYS`, `NDS_LIFT_NO_ARM7`, `NDS_LIFT_NO_HEURISTICS`,
//! `NDS_LIFT_BLOCKS_PER_FILE`. Without `NDS_ROM` an empty provider is generated (interpreter only).
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=NDS_ROM");
    for v in [
        "NDS_LIFT_MAX_BLOCKS",
        "NDS_LIFT_NO_OVERLAYS",
        "NDS_LIFT_NO_ARM7",
        "NDS_LIFT_NO_HEURISTICS",
        "NDS_LIFT_BLOCKS_PER_FILE",
    ] {
        println!("cargo:rerun-if-env-changed={v}");
    }
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("gen");
    let Ok(rom_path) = std::env::var("NDS_ROM") else {
        println!("cargo:warning=NDS_ROM not set: lift-smoke builds with an empty provider");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(
            out.join("lifted.rs"),
            "#[derive(Default, Clone, Copy)]\npub struct Lifted;\nimpl nds::CodeProvider for Lifted {\n fn find(&self, _: nds::CpuId, _: u32, _: u64) -> Option<nds::BlockFn> { None }\n}\npub const BLOCKS: usize = 0;\n",
        )
        .unwrap();
        println!("cargo:rustc-env=LIFT_SMOKE_REPORT=empty provider");
        return;
    };
    println!("cargo:rerun-if-changed={rom_path}");
    let bytes = std::fs::read(&rom_path).unwrap_or_else(|e| panic!("{rom_path}: {e}"));
    let rom = nds_lift::rom::Rom::parse(&bytes).expect("rom parse");
    let mut opts = nds_lift::gen::Options::default();
    let env = |k: &str| std::env::var(k).ok();
    opts.max_blocks = env("NDS_LIFT_MAX_BLOCKS").and_then(|v| v.parse().ok());
    if let Some(n) = env("NDS_LIFT_BLOCKS_PER_FILE").and_then(|v| v.parse().ok()) {
        opts.blocks_per_file = n;
    }
    opts.overlays = env("NDS_LIFT_NO_OVERLAYS").is_none();
    opts.arm7 = env("NDS_LIFT_NO_ARM7").is_none();
    opts.heuristics = env("NDS_LIFT_NO_HEURISTICS").is_none();
    let report = nds_lift::gen::generate(&rom, &out, &opts).expect("generate");
    let text = report.to_string();
    let summary = text.lines().last().unwrap_or("").replace('\n', " ");
    println!("cargo:warning=nds-lift: {summary}");
    std::fs::write(out.join("report.txt"), &text).unwrap();
    let mut lifted = std::fs::read_to_string(out.join("lifted.rs")).unwrap();
    lifted.push_str(&format!("pub const BLOCKS: usize = {};\n", report.blocks));
    std::fs::write(out.join("lifted.rs"), lifted).unwrap();
    println!("cargo:rustc-env=LIFT_SMOKE_REPORT={summary}");
}
