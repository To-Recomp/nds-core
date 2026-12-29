//! The game's own language, chosen by the player instead of by its start-up menu.
//!
//! Some games keep the language in one byte of work RAM that every text lookup reads, and ask for it at each power-on and
//! restore the saved one when a save is loaded. A [`Language`] writes the wanted value into that byte before every frame,
//! and at power-on presses the confirm button while the language menu is up, so the game starts in the wanted language, and
//! an existing save loaded with Continue shows it too. The facts about the game (address, codes, menu timing) are given by
//! the player that links the game ([`LanguageHook`]), not known here.

/// Where a game keeps its language and how its start-up menu is left.
#[derive(Clone, Copy, Debug)]
pub struct LanguageHook {
    /// Bus address of the byte; it holds `1 + index` of the language in `codes` (the language menu's cursor).
    pub addr: u32,
    /// Language codes in the game's order.
    pub codes: &'static [&'static str],
    /// Keys (`gba::key`) held on the confirm frames.
    pub confirm: u16,
    /// Frames since power-on (1-based, inclusive) during which `confirm` is held: the language menu waits for it.
    pub confirm_frames: (u64, u64),
}

#[derive(Clone, Debug, Default)]
pub struct Language {
    hook: Option<LanguageHook>,
    wanted: Option<u8>,
    /// Frames run since power-on, or since a state was loaded (which is past the start-up menu).
    frames: u64,
}

impl Language {
    pub fn new(hook: Option<LanguageHook>) -> Language {
        Language {
            hook,
            wanted: None,
            frames: 0,
        }
    }

    /// Whether this game has a language to set.
    pub fn supported(&self) -> bool {
        self.hook.is_some()
    }

    /// The language wanted: a code of the hook, or anything else (empty included) for "the game decides".
    pub fn set(&mut self, code: &str) {
        self.wanted = self
            .hook
            .and_then(|h| h.codes.iter().position(|c| *c == code))
            .map(|i| i as u8 + 1);
    }

    /// A save state was loaded: the machine is past its start-up menu, and what it holds is the language it had.
    pub fn state_loaded(&mut self) {
        self.frames = u64::MAX / 2;
    }

    /// Before a frame runs: writes the language into the game and returns the keys to add to the player's.
    pub fn before_frame(&mut self, gba: &mut gba::Gba) -> u16 {
        let (Some(h), Some(v)) = (self.hook, self.wanted) else {
            self.frames = self.frames.saturating_add(1);
            return 0;
        };
        self.frames = self.frames.saturating_add(1);
        gba.bus.write8(h.addr, v);
        if (h.confirm_frames.0..=h.confirm_frames.1).contains(&self.frames) {
            h.confirm
        } else {
            0
        }
    }
}
