//! winit + softbuffer window with cpal audio and frame pacing.
use crate::audio::AudioOut;
use crate::gamepad::{Gamepad, PadOutput, PadProfile};
use crate::hotspot::{Hotspot, HotspotProvider};
use crate::input::{map_key, window_to_touch, Layout};
use crate::save::SaveWriter;
use crate::{FB_H, FB_W, FPS};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

/// Minimum number of emulated frames a mouse click keeps the pen down. Some game screens poll the
/// touchscreen only every 4th frame and want two consecutive pen-down samples.
const MIN_TAP_FRAMES: u32 = 8;

pub struct WindowOpts {
    pub title: String,
    /// Initial window scale (default 2).
    pub scale: u32,
    pub save_path: Option<PathBuf>,
    pub no_audio: bool,
    pub stats: bool,
    pub fullscreen: bool,
    /// Touch-screen positions the gamepad gestures use (e.g. the game's Menu button).
    pub pad: PadProfile,
    /// Plain DS pad layout instead of the gesture layout (see [`Gamepad::set_plain`]).
    pub plain_pad: bool,
    /// The game's touch hotspots (enables focus navigation in menus); called once per frame.
    pub hotspots: Option<HotspotProvider>,
    /// Link's position on the touch screen (the spin attack circles him); called once per frame.
    pub link: Option<crate::LinkProvider>,
    /// Activates a hotspot by its id inside the game (no pen); called between frames.
    pub activate: Option<crate::ActivateFn>,
    /// Draws the pad's pen inside the game (see [`crate::PenFn`]); without it the pad touches the controller.
    pub pen: Option<crate::PenFn>,
    /// Train-driving context detector (game-agnostic); called once per frame. With `train` runs the pad's train commands.
    pub train_active: Option<crate::gamepad::TrainActiveFn>,
    pub train: Option<crate::gamepad::TrainFn>,
    /// Runs the pad's item sequences (RT use, RB swap) inside the game; called every frame after the pen.
    pub item: Option<crate::gamepad::ItemFn>,
    /// True while a message box is up (suspends focus navigation, A / B advance it).
    pub message_active: Option<crate::gamepad::MessageActiveFn>,
    pub shake_active: Option<crate::gamepad::ShakeActiveFn>,
}

impl Default for WindowOpts {
    fn default() -> Self {
        WindowOpts {
            title: "nds".into(),
            scale: 2,
            save_path: None,
            no_audio: false,
            stats: false,
            fullscreen: false,
            pad: PadProfile::default(),
            plain_pad: false,
            hotspots: None,
            link: None,
            activate: None,
            pen: None,
            train_active: None,
            train: None,
            item: None,
            message_active: None,
            shake_active: None,
        }
    }
}

struct App {
    nds: nds::Nds,
    opts: WindowOpts,
    window: Option<Arc<Window>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    ctx: Option<softbuffer::Context<Arc<Window>>>,
    audio: Option<AudioOut>,
    keys: u16,
    pad: Gamepad,
    /// Pad cursor position to draw on the touch screen (when used recently).
    pad_cursor: Option<(u8, u8)>,
    /// Focused hotspot to outline (pad menu navigation).
    focus: Option<Hotspot>,
    /// Link's screen position and the detected block arrow buttons (PadProfile::block_arrows).
    link_at: Option<(u8, u8)>,
    arrows: Vec<crate::arrows::Arrow>,
    /// NDS_ARROW_DEBUG: outline the detected arrows (red left, blue right, yellow up, green down).
    arrow_debug: bool,
    focused: bool,
    mouse: PhysicalPosition<f64>,
    touching: bool,
    /// Frames the pen stays down after a press even if the button is already released again:
    /// games sample the touchscreen a few times per frame and ignore shorter taps.
    touch_hold: u32,
    /// Pen position latched at press time (used while `touch_hold` runs after a quick click).
    touch_latched: Option<(u8, u8)>,
    next_frame: Instant,
    last_save_check: Instant,
    save_writer: Option<SaveWriter>,
    stat_t: Instant,
    stat_frames: u32,
    total_frames: u64,
    rwatch_summary: bool,
    abuf: Vec<i16>,
}

impl App {
    fn touch(&mut self) -> Option<(u8, u8)> {
        if self.touching {
            let w = self.window.as_ref()?;
            let sz = w.inner_size();
            let l = Layout::new(sz.width, sz.height);
            let t = window_to_touch(&l, self.mouse.x, self.mouse.y, false);
            self.touch_latched = t;
            self.touch_hold = self.touch_hold.saturating_sub(1);
            t
        } else if self.touch_hold > 0 {
            self.touch_hold -= 1;
            self.touch_latched
        } else {
            None
        }
    }

    fn step_frame(&mut self) {
        let message = self
            .opts
            .message_active
            .as_ref()
            .is_some_and(|f| f(&self.nds));
        self.pad.set_message(message);
        self.pad.set_shake(
            self.opts
                .shake_active
                .as_ref()
                .is_some_and(|f| f(&self.nds)),
        );
        let train_ctx = self
            .opts
            .train_active
            .as_ref()
            .is_some_and(|f| f(&self.nds));
        let pad = self.pad.poll(
            !self.nds.touch_screen_is_3d(),
            self.nds.touch_screen_is_banner(),
            train_ctx,
        );
        let pad = if self.focused {
            pad
        } else {
            PadOutput::default()
        };
        self.pad_cursor = pad.cursor;
        self.focus = pad.focus;
        if let (Some(id), Some(f)) = (pad.activate, self.opts.activate.as_mut()) {
            f(&mut self.nds, id);
        }
        if let (Some(cmd), Some(f)) = (pad.train.as_ref(), self.opts.train.as_mut()) {
            f(&mut self.nds, cmd);
        }
        let t = match self.opts.pen.as_mut() {
            Some(pen) => {
                pen(&mut self.nds, pad.touch);
                self.touch()
            }
            None => self.touch().or(pad.touch),
        };
        if let Some(at) = self
            .opts
            .item
            .as_mut()
            .and_then(|f| f(&mut self.nds, &pad.item))
        {
            self.pad_cursor = Some(at);
        }
        self.nds.set_input(self.keys | pad.keys, t);
        self.nds.set_mic_blow(pad.blow);
        self.nds.run_frame();
        if let Some(p) = self.opts.hotspots.as_mut() {
            let spots = p(&mut self.nds);
            self.pad.set_hotspots(&spots);
        }
        if let Some(p) = self.opts.link.as_mut() {
            let at = p(&self.nds);
            self.link_at = at;
            self.pad.set_link(at);
        }
        if self.opts.pad.block_arrows {
            let oam = self.nds.debug_peek(nds::CpuId::Arm9, 0x0700_0000, 0x400);
            self.arrows = crate::arrows::detect(&oam, self.link_at);
            self.pad.set_arrows(&self.arrows);
            if self.arrow_debug && self.total_frames % 30 == 0 && !self.arrows.is_empty() {
                eprintln!(
                    "arrows: {:?}",
                    self.arrows
                        .iter()
                        .map(|a| (a.dir, a.rect.x0, a.rect.y0, a.rect.x1, a.rect.y1))
                        .collect::<Vec<_>>()
                );
            }
        }
        self.abuf.clear();
        self.nds.drain_audio(&mut self.abuf);
        if let Some(a) = &self.audio {
            a.push(&self.abuf);
        }
        self.stat_frames += 1;
        self.total_frames += 1;
        if self.rwatch_summary && self.total_frames % 300 == 0 {
            self.rwatch_report();
        }
    }

    /// Per-(cpu, pc, lr) read counts of the watched range since the last report (NDS_RWATCH), top 30.
    fn rwatch_report(&mut self) {
        let Some(w) = self.nds.bus.rwatch.as_mut() else {
            return;
        };
        let mut counts: std::collections::HashMap<(u8, u32, u32), u32> = Default::default();
        for h in w.log.drain(..) {
            *counts.entry((h.cpu as u8, h.pc, h.lr)).or_default() += 1;
        }
        let mut v: Vec<_> = counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let line: Vec<String> = v
            .iter()
            .take(30)
            .map(|((c, pc, lr), n)| format!("{c}:{pc:08x}:{lr:08x}x{n}"))
            .collect();
        eprintln!("rwatch@frame {}: {}", self.total_frames, line.join(" "));
    }

    fn flush_save(&mut self) {
        if let Some(w) = &self.save_writer {
            if let Some(d) = self.nds.take_save() {
                w.submit(d);
            }
        }
    }

    fn draw(&mut self) {
        let (Some(win), Some(surface)) = (&self.window, &mut self.surface) else {
            return;
        };
        let sz = win.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(sz.width), NonZeroU32::new(sz.height)) else {
            return;
        };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buf) = surface.buffer_mut() else {
            return;
        };
        let fb = self.nds.framebuffer();
        if fb.len() < FB_W * FB_H {
            return;
        }
        let l = Layout::new(sz.width, sz.height);
        let (ww, wh) = (sz.width as usize, sz.height as usize);
        buf.fill(0);
        let (ox, oy, lw, lh) = (l.ox as usize, l.oy as usize, l.w as usize, l.h as usize);
        let xmap: Vec<u16> = (0..lw)
            .map(|x| ((x as f64 / l.scale) as usize).min(FB_W - 1) as u16)
            .collect();
        for y in 0..lh.min(wh.saturating_sub(oy)) {
            let sy = ((y as f64 / l.scale) as usize).min(FB_H - 1);
            let src = &fb[sy * FB_W..sy * FB_W + FB_W];
            let dst = &mut buf[(oy + y) * ww + ox..(oy + y) * ww + ww];
            for (d, &sx) in dst.iter_mut().zip(&xmap) {
                *d = src[sx as usize] & 0x00FF_FFFF;
            }
        }
        if let Some(h) = self.focus {
            let s = l.scale;
            let (x0, y0) = (
                ox as f64 + h.x0 as f64 * s,
                oy as f64 + (192.0 + h.y0 as f64) * s,
            );
            let (x1, y1) = (
                ox as f64 + (h.x1 as f64 + 1.0) * s,
                oy as f64 + (192.0 + h.y1 as f64 + 1.0) * s,
            );
            draw_rect(
                &mut buf[..],
                ww,
                wh,
                (x0 as i32, y0 as i32, x1 as i32, y1 as i32),
                (s * 1.5).max(3.0) as i32,
            );
        }
        if self.arrow_debug {
            let s = l.scale;
            for a in &self.arrows {
                let col = match a.dir {
                    crate::arrows::ArrowDir::Left => 0x00FF_2020,
                    crate::arrows::ArrowDir::Right => 0x0030_60FF,
                    crate::arrows::ArrowDir::Up => 0x00FF_E020,
                    crate::arrows::ArrowDir::Down => 0x0020_E040,
                };
                let (x0, y0) = (
                    (ox as f64 + a.rect.x0 as f64 * s) as i32,
                    (oy as f64 + (192.0 + a.rect.y0 as f64) * s) as i32,
                );
                let (x1, y1) = (
                    (ox as f64 + (a.rect.x1 as f64 + 1.0) * s) as i32,
                    (oy as f64 + (192.0 + a.rect.y1 as f64 + 1.0) * s) as i32,
                );
                for k in 0..3 {
                    for x in x0 + k..x1 - k {
                        for y in [y0 + k, y1 - 1 - k] {
                            if x >= 0 && y >= 0 && (x as usize) < ww && (y as usize) < wh {
                                buf[y as usize * ww + x as usize] = col;
                            }
                        }
                    }
                    for y in y0 + k..y1 - k {
                        for x in [x0 + k, x1 - 1 - k] {
                            if x >= 0 && y >= 0 && (x as usize) < ww && (y as usize) < wh {
                                buf[y as usize * ww + x as usize] = col;
                            }
                        }
                    }
                }
            }
        }
        if let Some((cx, cy)) = self.pad_cursor {
            let x = ox as f64 + (cx as f64 + 0.5) * l.scale;
            let y = oy as f64 + (192.0 + cy as f64 + 0.5) * l.scale;
            draw_cross(
                &mut buf[..],
                ww,
                wh,
                x as i32,
                y as i32,
                (l.scale * 4.0).max(5.0) as i32,
            );
        }
        let _ = buf.present();
    }
}

/// Plus-shaped cursor with a black outline, clipped to the buffer.
fn draw_cross(buf: &mut [u32], w: usize, h: usize, x: i32, y: i32, arm: i32) {
    let mut put = |px: i32, py: i32, c: u32| {
        if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
            buf[py as usize * w + px as usize] = c;
        }
    };
    for d in -arm..=arm {
        for t in -1..=1 {
            put(x + d, y + t, 0x000000);
            put(x + t, y + d, 0x000000);
        }
    }
    for d in -arm..=arm {
        put(x + d, y, 0xFFFFFF);
        put(x, y + d, 0xFFFFFF);
    }
}

/// Focus outline: a white frame with a dark rim, `t` pixels thick, drawn just inside `r` = (x0, y0, x1, y1).
fn draw_rect(buf: &mut [u32], w: usize, h: usize, r: (i32, i32, i32, i32), t: i32) {
    let mut put = |x: i32, y: i32, c: u32| {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            buf[y as usize * w + x as usize] = c;
        }
    };
    for k in 0..t + 2 {
        let c = if k == 0 || k == t + 1 {
            0x0000_0000
        } else {
            0x00FF_FFFF
        };
        let (x0, y0, x1, y1) = (r.0 + k, r.1 + k, r.2 - 1 - k, r.3 - 1 - k);
        for x in x0..=x1 {
            put(x, y0, c);
            put(x, y1, c);
        }
        for y in y0..=y1 {
            put(x0, y, c);
            put(x1, y, c);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let s = self.opts.scale.max(1) as f64;
        let attrs = Window::default_attributes()
            .with_title(self.opts.title.clone())
            .with_inner_size(LogicalSize::new(256.0 * s, 384.0 * s))
            .with_min_inner_size(LogicalSize::new(256.0, 384.0));
        let win = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("cannot create window: {e}");
                el.exit();
                return;
            }
        };
        if self.opts.fullscreen {
            win.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let ctx = match softbuffer::Context::new(win.clone()) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("softbuffer context: {e}");
                el.exit();
                return;
            }
        };
        match softbuffer::Surface::new(&ctx, win.clone()) {
            Ok(s) => self.surface = Some(s),
            Err(e) => {
                eprintln!("softbuffer surface: {e}");
                el.exit();
                return;
            }
        }
        self.ctx = Some(ctx);
        self.window = Some(win);
        self.next_frame = Instant::now();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => {
                self.flush_save();
                el.exit();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Focused(f) => self.focused = f,
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                let pressed = event.state == ElementState::Pressed;
                if code == KeyCode::F11 && pressed && !event.repeat {
                    if let Some(w) = &self.window {
                        let fs = if w.fullscreen().is_some() {
                            None
                        } else {
                            Some(Fullscreen::Borderless(None))
                        };
                        w.set_fullscreen(fs);
                    }
                    return;
                }
                let bit = map_key(code);
                if pressed {
                    self.keys |= bit;
                } else {
                    self.keys &= !bit;
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.mouse = position,
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state == ElementState::Pressed {
                    if let Some(w) = &self.window {
                        let sz = w.inner_size();
                        let l = Layout::new(sz.width, sz.height);
                        self.touching =
                            window_to_touch(&l, self.mouse.x, self.mouse.y, true).is_some();
                        if self.touching {
                            self.touch_hold = MIN_TAP_FRAMES;
                        }
                    }
                } else {
                    self.touching = false;
                }
            }
            WindowEvent::CursorLeft { .. } => {}
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() {
            return;
        }
        let period = Duration::from_secs_f64(1.0 / FPS);
        let now = Instant::now();
        if now >= self.next_frame {
            // Audio-aware pacing: when the queue is running low, emulate an extra frame.
            let low = self
                .audio
                .as_ref()
                .map(|a| a.queued() < 1100)
                .unwrap_or(false);
            self.step_frame();
            self.next_frame += period;
            if low && now + period < self.next_frame + period {
                self.step_frame();
                self.next_frame += period;
            }
            // Too far behind (e.g. slow emulation or suspended): resync instead of spiralling.
            let now2 = Instant::now();
            if now2 > self.next_frame + Duration::from_millis(100) {
                self.next_frame = now2;
            }
            // Audio queue overfull (clock drift): hold the next frame a little.
            if let Some(a) = &self.audio {
                if a.queued() > 6000 {
                    self.next_frame += period / 2;
                }
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        if now.duration_since(self.last_save_check) >= Duration::from_millis(500) {
            self.last_save_check = now;
            self.flush_save();
        }
        if now.duration_since(self.stat_t) >= Duration::from_secs(1) {
            if self.opts.stats {
                let fps = self.stat_frames as f64 / now.duration_since(self.stat_t).as_secs_f64();
                eprintln!("{fps:.1} fps");
            }
            self.stat_t = now;
            self.stat_frames = 0;
        }
        el.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.flush_save();
    }
}

pub fn run_windowed(mut nds: nds::Nds, opts: WindowOpts) -> Result<(), String> {
    // Debug aid: NDS_RWATCH=addr:len (hex or decimal) logs which guest code reads that range and prints a
    // per-pc summary to stderr every 300 frames (see App::rwatch_report).
    if let Some(v) = std::env::var_os("NDS_RWATCH") {
        let v = v.to_string_lossy().into_owned();
        let num = |s: &str| {
            let s = s.trim();
            match s.strip_prefix("0x") {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => s.parse().ok(),
            }
        };
        if let Some((Some(addr), Some(len))) = v.split_once(':').map(|(a, l)| (num(a), num(l))) {
            nds.bus.rwatch = Some(Box::new(nds::bus::Watch {
                addr,
                len,
                pc: [0; 2],
                lr: [0; 2],
                sp: [0; 2],
                log: Vec::new(),
            }));
            eprintln!("rwatch: {addr:#x}+{len:#x}");
        } else {
            eprintln!("NDS_RWATCH expects addr:len, got {v:?}");
        }
    }
    let audio = if opts.no_audio { None } else { AudioOut::new() };
    let el = EventLoop::new().map_err(|e| e.to_string())?;
    el.set_control_flow(ControlFlow::Poll);
    let now = Instant::now();
    let save_writer = opts.save_path.clone().map(SaveWriter::new);
    let mut pad = Gamepad::new(opts.pad);
    if opts.plain_pad {
        pad.set_plain();
    }
    let mut app = App {
        nds,
        opts,
        window: None,
        surface: None,
        ctx: None,
        audio,
        keys: 0,
        pad,
        pad_cursor: None,
        focus: None,
        link_at: None,
        arrows: Vec::new(),
        arrow_debug: std::env::var_os("NDS_ARROW_DEBUG").is_some(),
        focused: true,
        mouse: PhysicalPosition::new(0.0, 0.0),
        touching: false,
        touch_hold: 0,
        touch_latched: None,
        next_frame: now,
        last_save_check: now,
        save_writer,
        stat_t: now,
        stat_frames: 0,
        total_frames: 0,
        rwatch_summary: std::env::var_os("NDS_RWATCH").is_some(),
        abuf: Vec::new(),
    };
    el.run_app(&mut app).map_err(|e| e.to_string())?;
    app.flush_save();
    drop(app.save_writer.take()); // joins: pending image is written before returning
    Ok(())
}
