//! ARM/Thumb -> Rust static lifter for the `nds` core. See docs/DESIGN.md ("Lifter").
//!
//! Pipeline: [`rom`] (container, BLZ) -> [`discover`] (recursive descent, blocks) -> [`codegen`]
//! (Rust source per block) -> [`gen`] (sorted `(pc, page_hash)` tables, chunked source files).
//! Generated code is derived from copyrighted ROM data: write it to a build `OUT_DIR` only.

pub mod codegen;
pub mod cover;
pub mod decode;
pub mod discover;
pub mod gen;
pub mod rom;
pub mod verify;

/// FNV-1a 64 over `bytes` (the page hash of the core's "Code validity" scheme).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    #[test]
    fn fnv_known_vectors() {
        assert_eq!(super::fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(super::fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(super::fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
