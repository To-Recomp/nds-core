//! Keyboard mapping of the plain window and input scripts.
#[cfg(feature = "plain-window")]
use winit::keyboard::KeyCode;

#[cfg(feature = "plain-window")]
pub fn map_key(code: KeyCode) -> u16 {
    use gba::key::*;
    match code {
        KeyCode::ArrowUp => UP,
        KeyCode::ArrowDown => DOWN,
        KeyCode::ArrowLeft => LEFT,
        KeyCode::ArrowRight => RIGHT,
        KeyCode::KeyZ => A,
        KeyCode::KeyX => B,
        KeyCode::KeyA => L,
        KeyCode::KeyS => R,
        KeyCode::Enter | KeyCode::NumpadEnter => START,
        KeyCode::ShiftRight | KeyCode::Backspace => SELECT,
        _ => 0,
    }
}

/// Input script: one `frame keys_hex` pair per line; the key mask applies from that frame on. `#` starts a comment.
pub struct Script {
    steps: Vec<(u64, u16)>,
    next: usize,
    cur: u16,
}

impl Script {
    pub fn parse(text: &str) -> Result<Script, String> {
        let mut steps = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let mut it = line.split_whitespace();
            let f = it
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or(format!("script line {}: bad frame", n + 1))?;
            let k = it
                .next()
                .and_then(|s| u16::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .ok_or(format!("script line {}: bad key mask", n + 1))?;
            steps.push((f, k));
        }
        steps.sort_by_key(|s| s.0);
        Ok(Script {
            steps,
            next: 0,
            cur: 0,
        })
    }

    /// Key mask for `frame`.
    pub fn keys_at(&mut self, frame: u64) -> u16 {
        while self.next < self.steps.len() && self.steps[self.next].0 <= frame {
            self.cur = self.steps[self.next].1;
            self.next += 1;
        }
        self.cur
    }
}

/// `--poke FRAME:ADDR:VAL`: write one byte of work RAM (EWRAM `0x02xxxxxx`, IWRAM `0x03xxxxxx`) before frame `frame`
/// runs (cheating to reach game states). `ADDR` and `VAL` are hexadecimal (optional `0x`/`$` prefix).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Poke {
    pub frame: u64,
    pub addr: u32,
    pub val: u8,
}

impl Poke {
    pub fn parse(s: &str) -> Result<Poke, String> {
        let bad = || {
            format!(
                "bad --poke '{s}' (want FRAME:ADDR:VAL, ADDR in 0x02/0x03 space, ADDR/VAL in hex)"
            )
        };
        let hex = |t: &str| {
            u32::from_str_radix(t.trim_start_matches("0x").trim_start_matches('$'), 16)
                .map_err(|_| bad())
        };
        let mut it = s.split(':');
        let frame = it
            .next()
            .and_then(|t| t.parse::<u64>().ok())
            .ok_or_else(bad)?;
        let addr = hex(it.next().ok_or_else(bad)?)?;
        let val = hex(it.next().ok_or_else(bad)?)?;
        if it.next().is_some() || val > 0xFF || !matches!(addr >> 24, 2 | 3) {
            return Err(bad());
        }
        Ok(Poke {
            frame,
            addr,
            val: val as u8,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poke_parses_work_ram_addresses_only() {
        assert_eq!(
            Poke::parse("12:0x03007e00:ff").unwrap(),
            Poke {
                frame: 12,
                addr: 0x0300_7E00,
                val: 0xFF
            }
        );
        assert_eq!(Poke::parse("1:$02000010:0").unwrap().addr, 0x0200_0010);
        assert!(Poke::parse("1:08000000:0").is_err());
        assert!(Poke::parse("1:03000000:100").is_err());
        assert!(Poke::parse("x:03000000:1").is_err());
    }

    #[test]
    fn mask_holds_until_next_step() {
        let mut s = Script::parse("10 0008 # start\n20 0\n").unwrap();
        assert_eq!(s.keys_at(5), 0);
        assert_eq!(s.keys_at(10), 8);
        assert_eq!(s.keys_at(19), 8);
        assert_eq!(s.keys_at(20), 0);
    }
}
