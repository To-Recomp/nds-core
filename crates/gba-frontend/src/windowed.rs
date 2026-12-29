//! The window of the player: frame pacing, audio, input. The picture and the controls come from the `torec_player` library when it is
//! there (SDL3 window with the settings overlay, see nds-frontend's player.rs), else from the plain winit window (feature `plain-window`).
use crate::headless::wav_bytes;
use crate::input::{Poke, Script};
use crate::language::{Language, LanguageHook};
use crate::{FB_H, FB_W, FPS};
use nds_frontend::audio::AudioOut;
use nds_frontend::player::{cap, Player, Poll, Window, STATE_SAVE};
use nds_frontend::save::write_save;
use nds_frontend::states;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub struct WindowOpts {
    pub title: String,
    /// `--scale`; None = the `video/scale` setting (4 in the plain window).
    pub scale: Option<u32>,
    pub save_path: Option<PathBuf>,
    pub no_audio: bool,
    pub stats: bool,
    /// `--fullscreen` (the plain window; the player's setting `video/fullscreen` otherwise).
    pub fullscreen: bool,
    /// Emulation speed against real time (1.0 = real time, 0 = as fast as possible, no sound); Tab held = 4x.
    pub speed: f64,
    /// Scripted input instead of keyboard and pad (reproducible runs and tests); `frames` and `pokes` as in headless runs.
    pub script: Option<Script>,
    pub pokes: Vec<Poke>,
    /// Exit after this many frames.
    pub max_frames: Option<u64>,
    /// Write every audio sample handed to the sound device (32768 Hz stereo, before resampling) here on exit.
    pub wav: Option<PathBuf>,
    /// Where the game keeps its language, when it has the setting (the player's `game/language`); None: the setting is not offered.
    pub language: Option<LanguageHook>,
    /// `--language`: the code to use instead of the setting.
    pub language_override: Option<String>,
}

impl Default for WindowOpts {
    fn default() -> Self {
        WindowOpts {
            title: "gba".into(),
            scale: None,
            save_path: None,
            no_audio: false,
            stats: false,
            fullscreen: false,
            speed: 1.0,
            script: None,
            pokes: Vec::new(),
            max_frames: None,
            wav: None,
            language: None,
            language_override: None,
        }
    }
}

enum Tick {
    Idle,
    Ran,
    Exit,
}

#[cfg(feature = "plain-window")]
mod plain;
#[cfg(not(feature = "plain-window"))]
mod plain {
    //! Without the `plain-window` feature the library is the only window.
    use super::App;

    pub struct Plain;

    impl Plain {
        pub fn new(_with_pad: bool) -> Plain {
            Plain
        }
    }

    impl App {
        pub(super) fn pad_keys(&mut self) -> u16 {
            0
        }
    }

    pub(super) fn run(_app: &mut App) -> Result<(), String> {
        Err("no window: this build plays only in the window of the torec_player library (playerlib/ of the release archive, $TOREC_PLAYER_LIB with $TOREC_MANIFEST), which was not found or could not open one (see above)".into())
    }
}

struct App {
    gba: gba::Gba,
    language: Language,
    /// The player's speed setting (1, 2 or 4) and whether the overlay holds the game still.
    speed_setting: f64,
    paused: bool,
    /// The picture's quality as the settings say: internal resolution 1..=4, wide aspect.
    quality: (usize, bool),
    opts: WindowOpts,
    audio: Option<AudioOut>,
    #[cfg_attr(not(feature = "plain-window"), allow(dead_code))]
    plain: plain::Plain,
    keys: u16,
    fast_key: bool,
    cur_speed: f64,
    next_frame: Instant,
    last_frame: Instant,
    max_gap: Duration,
    stat_t: Instant,
    stat_frames: u32,
    abuf: Vec<i16>,
    recorded: Vec<i16>,
    frames: u64,
    next_poke: usize,
}

impl App {
    fn frame(&mut self) {
        self.frames += 1;
        while self.next_poke < self.opts.pokes.len()
            && self.opts.pokes[self.next_poke].frame <= self.frames
        {
            let p = self.opts.pokes[self.next_poke];
            self.gba.bus.write8(p.addr, p.val);
            self.next_poke += 1;
        }
        let extra = self.language.before_frame(&mut self.gba);
        let keys = extra
            | match self.opts.script.as_mut() {
                Some(s) => s.keys_at(self.frames),
                None => self.keys | self.pad_keys(),
            };
        self.gba.set_keys(keys);
        let now = Instant::now();
        self.max_gap = self.max_gap.max(now - self.last_frame);
        self.last_frame = now;
        self.gba.run_frame();
        self.abuf.clear();
        self.gba.drain_audio(&mut self.abuf);
        // The sound follows the speed up to 2x (higher pitch); faster than that it is muted (decimating 4x or more is noise).
        if let (Some(a), true) = (&self.audio, self.cur_speed > 0.0 && self.cur_speed <= 2.0) {
            a.push(&self.abuf);
        }
        if self.opts.wav.is_some() {
            self.recorded.extend_from_slice(&self.abuf);
        }
        if self.gba.bus.save_dirty() {
            if let (Some(p), Some(s)) = (&self.opts.save_path, self.gba.save_data()) {
                write_save(p, s);
            }
        }
        self.stat_frames += 1;
        let stat_now = Instant::now();
        if self.opts.stats && stat_now - self.stat_t >= Duration::from_secs(2) {
            let audio = self.audio.as_ref().map_or(String::new(), |a| {
                let c = a.counters();
                format!(
                    ", audio queue {} ms, underrun {} frames, dropped {} frames",
                    a.queued() * 1000 / gba::SAMPLE_RATE as usize,
                    c.underrun_frames.load(Ordering::Relaxed),
                    c.dropped_frames.load(Ordering::Relaxed)
                )
            });
            eprintln!(
                "{:.2} fps, longest frame interval {:.1} ms{audio}, frame {}",
                self.stat_frames as f64 / (stat_now - self.stat_t).as_secs_f64(),
                self.max_gap.as_secs_f64() * 1000.0,
                self.frames
            );
            // The interval ends where it was measured, not after the write above: a slow stderr (a redirected file on
            // Windows takes about 20 ms) would otherwise drop its time from the next interval and not its catch-up frames.
            self.stat_t = stat_now;
            self.stat_frames = 0;
            self.max_gap = Duration::ZERO;
        }
    }

    /// One wake-up of the pacing loop: runs the frame that is due, if any.
    fn tick(&mut self, now: Instant) -> Tick {
        let speed = if self.fast_key {
            4.0
        } else if self.opts.speed == 1.0 {
            self.speed_setting
        } else {
            self.opts.speed
        };
        if self.paused {
            return Tick::Idle;
        }
        if speed != self.cur_speed {
            self.cur_speed = speed;
            if let Some(a) = &self.audio {
                a.clear();
                a.set_speed(speed.clamp(1.0, 2.0));
            }
            self.next_frame = now;
        }
        if now < self.next_frame {
            return Tick::Idle;
        }
        // Unlimited speed runs frames for ~10 ms per wake-up so the window keeps being served.
        let end = now + Duration::from_millis(10);
        loop {
            if self.opts.max_frames.is_some_and(|m| self.frames >= m) {
                return Tick::Exit;
            }
            self.frame();
            if speed > 0.0 {
                self.next_frame += Duration::from_secs_f64(1.0 / FPS).div_f64(speed);
                if self.next_frame + Duration::from_millis(100) < now {
                    self.next_frame = now;
                }
                break;
            }
            if Instant::now() >= end {
                break;
            }
        }
        Tick::Ran
    }
}

impl App {
    /// Plays in the window of the `torec_player` library: its keyboard and pads (through the bindings of settings.toml), its overlay.
    fn run_player(&mut self, mut player: Player) {
        self.next_frame = Instant::now();
        self.last_frame = self.next_frame;
        let mut last_present = Instant::now();
        let mut audio_generation = player.poll().audio_generation;
        loop {
            let st = player.poll();
            if st.quit != 0 {
                break;
            }
            self.keys = map_actions(st.actions);
            self.fast_key = st.fast != 0;
            self.speed_setting = st.speed.max(1) as f64;
            self.set_paused(st.paused != 0);
            self.quality = (st.resolution.clamp(1, 4) as usize, st.wide != 0);
            self.gba.set_quality(self.quality.0, self.quality.1);
            match &self.opts.language_override {
                Some(code) => self.language.set(code),
                None => self.language.set(&st.language()),
            }
            if st.audio_generation != audio_generation && !self.opts.no_audio {
                audio_generation = st.audio_generation;
                self.audio = player.open_audio();
            }
            if let Some(a) = &self.audio {
                a.set_volume(st.volume);
            }
            if st.state_op != 0 {
                self.state_action(&mut player, &st);
            }
            let now = Instant::now();
            let due = match self.tick(now) {
                Tick::Exit => break,
                Tick::Ran => true,
                Tick::Idle => false,
            };
            // A paused game is still shown (the overlay moves); a fast one is shown at most 120 times a second.
            let every = if self.cur_speed > 1.0 {
                Duration::from_millis(8)
            } else {
                Duration::ZERO
            };
            if (due && now - last_present >= every)
                || (self.paused && now - last_present >= Duration::from_millis(15))
            {
                last_present = now;
                let wide = if self.quality.1 {
                    FB_W + 2 * gba::WIDE_EXTRA
                } else {
                    FB_W
                };
                match self.gba.hq_frame() {
                    Some((px, w, h)) => player.present(px, w, h, (wide, FB_H)),
                    None => player.present(self.gba.frame(), FB_W, FB_H, (FB_W, FB_H)),
                }
            } else if !due {
                let wait = if self.paused {
                    Duration::from_millis(2)
                } else {
                    self.next_frame.saturating_duration_since(now)
                };
                std::thread::sleep(wait.min(Duration::from_millis(2)));
            }
        }
    }

    /// The overlay holds the game still: no frame, and the sound queue is dropped so that nothing piles up or loops.
    fn set_paused(&mut self, paused: bool) {
        if paused && !self.paused {
            if let Some(a) = &self.audio {
                a.clear();
            }
        }
        if !paused && self.paused {
            self.next_frame = Instant::now();
        }
        self.paused = paused;
    }

    /// Save or load a state slot (the overlay's rows, or the state controls) and tell the player how it went. The game's own
    /// save file is not touched either way: a loaded state's backup memory reaches it when the game next saves.
    fn state_action(&mut self, player: &mut Player, st: &Poll) {
        let (save, slot) = (st.state_op == STATE_SAVE, st.state_slot.clamp(1, 4));
        let outcome = if save {
            states::write(slot, &self.gba.save_state())
        } else {
            states::read(slot).and_then(|bytes| {
                self.gba
                    .load_state(&bytes)
                    .map_err(|e| states::classify(&e))
            })
        };
        if outcome.is_ok() && !save {
            // The machine jumped: what the sound queue holds belongs to the old timeline.
            if let Some(a) = &self.audio {
                a.clear();
            }
            self.language.state_loaded();
            self.next_frame = Instant::now();
        }
        let msg = states::message(save, slot, &outcome, st.ui_french != 0);
        player.notify(&msg, outcome.is_err());
    }
}

#[cfg(feature = "plain-window")]
fn plain_audio() -> Option<AudioOut> {
    AudioOut::new()
}

#[cfg(not(feature = "plain-window"))]
fn plain_audio() -> Option<AudioOut> {
    None
}

/// The console's buttons from the player's positional ones: the right button is A, the bottom one B.
fn map_actions(a: u32) -> u16 {
    use gba::key;
    use nds_frontend::player::action::*;
    [
        (UP, key::UP),
        (DOWN, key::DOWN),
        (LEFT, key::LEFT),
        (RIGHT, key::RIGHT),
        (EAST, key::A),
        (SOUTH, key::B),
        (L1, key::L),
        (R1, key::R),
        (START, key::START),
        (SELECT, key::SELECT),
    ]
    .iter()
    .fold(
        0,
        |k, &(bit, gba_key)| if a & bit != 0 { k | gba_key } else { k },
    )
}

pub fn run_windowed(gba: gba::Gba, opts: WindowOpts) -> Result<(), String> {
    let player = match Player::open(&Window {
        title: &opts.title,
        width: FB_W,
        height: FB_H,
        scale: opts.scale.unwrap_or(0),
        fullscreen: opts.fullscreen.then_some(true),
        caps: cap::SPEED
            | cap::PAUSE
            | cap::RESOLUTION
            | cap::WIDESCREEN
            | if opts.language.is_some() {
                cap::LANGUAGE
            } else {
                0
            }
            | if states::dir().is_some() {
                cap::STATES
            } else {
                0
            },
    }) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("settings overlay unavailable ({e}): plain window");
            None
        }
    };
    let mut player = player;
    let audio = if opts.no_audio {
        None
    } else {
        match player.as_mut() {
            Some(p) => p.open_audio(),
            None => plain_audio(),
        }
    };
    let mut app = App {
        language: Language::new(opts.language),
        speed_setting: 1.0,
        paused: false,
        quality: (1, false),
        gba,
        opts,
        audio,
        plain: plain::Plain::new(player.is_none()),
        keys: 0,
        fast_key: false,
        cur_speed: 1.0,
        next_frame: Instant::now(),
        last_frame: Instant::now(),
        max_gap: Duration::ZERO,
        stat_t: Instant::now(),
        stat_frames: 0,
        abuf: Vec::new(),
        recorded: Vec::new(),
        frames: 0,
        next_poke: 0,
    };
    if let Some(code) = app.opts.language_override.clone() {
        app.language.set(&code);
    }
    app.opts.pokes.sort_by_key(|p| p.frame);
    match player {
        Some(p) => app.run_player(p),
        None => plain::run(&mut app)?,
    }
    if let Some(p) = &app.opts.wav {
        std::fs::write(p, wav_bytes(&app.recorded)).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gba::key;
    use nds_frontend::player::action::*;

    #[test]
    fn positional_buttons_map_to_the_game_boy_advance_pad() {
        assert_eq!(map_actions(EAST), key::A);
        assert_eq!(map_actions(SOUTH), key::B);
        assert_eq!(map_actions(L1 | R1), key::L | key::R);
        assert_eq!(
            map_actions(DOWN | LEFT | START | SELECT),
            key::DOWN | key::LEFT | key::START | key::SELECT
        );
        assert_eq!(
            map_actions(WEST | NORTH | 1 << 10 | 1 << 11),
            0,
            "the buttons the console lacks do nothing"
        );
    }
}
