# Spirit Tracks train controls with the pad: STATUS = NOT IMPLEMENTED (reverse-engineering notes)

## Reaching a driveable train headless (D-pad patched dump)
- From `snap house` (replay_house.py): `poke 0x2366480 8` and `poke 0x2392060 8` (course 8 = the exam train t_tutorial, `15` = dark-realm train,
  `9` = overworld train), hold touch (128,185) ~1000 frames, +200 idle. Course 8 starts with a dialogue: answer "Yes." with a pen tap at (203,94)
  twice, then raw DS A key presses (4 frames down, 45 up) x30; the exam clock then counts down (266, 265, ...). Take a `snap` there.
- Course 9 (overworld) rolls at a constant speed by itself in this state: drags on the knob / lever area did not change the train speed
  (position words 0x2263bfc/0x2263c08 move -1728 per 20 frames whatever the pen does), so the exam course is the one to study.

## Train HUD (exam course, touch screen = 3D view)
- Lever: a multi-notch lever drawn on the right edge (x ~ 215..256, y ~ 66..150). Pen drag (243,93)->(243,140) moves the handle down, (243,140)->(243,60)
  moves it to the top; it STAYS where it is dropped (3D redraw follows, the train speeds up/changes, clock keeps running). Verified by PNG.
- Whistle cord: top right, x ~ 240, y ~ 0..50 (a pen pull gives a ~15k audio burst against ~6k).
- Rail switches: two arrow buttons under the cab (left ~ (107,177), right ~ (147,177)) on the overworld view.
- None of these are widgets (hotspot list = Menu only).
- HUD object: magic `0x52544b44` at `0x02141900`, vtable ptr `0x02178ea8` at +0xc, object base `0x02141918`; it exists in courses 8 / 9 / 15 and not in
  the house or the Forest Temple (candidate "train context" test: `[0x02141900] == 0x52544b44 && [0x0214190c] == 0x02178ea8`).
  While the pen drags the lever: `+0x1c` = 2 idle / 3 / 1 (drag zone), `+0x20/+0x24` = pen coordinates, `+0x2c` = 2 idle / 0 / 3, `+0x30` ~ handle value
  (376207 idle, ~280000 while dragging). Writing `+0x1c` by poke is overwritten every frame (derived from the pen).
- Latched words `0x022d1c68` / `0x022d1c9c` = `(zone << 16) | 6` (zone 2 after a low drop, 6 after a high one): poking them changes nothing
  visible, they are not the lever state.
- NOT found: the throttle / notch variable the train code reads, the whistle request flag, the switch choice variable. Next steps: put a `watch` on
  `0x02141918..0x02141a00` and on the heap actor of the train while dragging in `snap exam2`, follow the readers of the `+0x30` value with `rwatch`
  (the speed integration is near 0x020780bc/0x020ef4cc for camera/cars), then inject with `Bus::entry_writes` as in ACTIVATE.md.

## Pad design (not implemented)
RT / LT = lever up / down one notch (edge, repeat after a delay), RB = whistle, stick / D-pad left-right = rail switch, active only in the train
context above; `PadOutput::train: Option<TrainCmd { lever: i8, whistle: bool, switch: Option<Dir> }>` with a runtime callback like `ActivateFn`.

## Pad plumbing (TrainPlumb)

- `nds-frontend`: `PadInput { train, lever_up (RT), lever_down (LT), whistle (RB) }`; `PadMapper::train_cmd` makes `PadOutput.train: Option<TrainCmd { lever, whistle, switch }>` only while `train` is true. RT/LT: edge, then repeat after 25 frames and every 12 while held. RB: edge. Left stick (|x| >= 0.6 and horizontal) / D-pad left-right: edge on direction change. In train context LT is not the pen and the stick presses no walk keys.
- `train_active: Option<TrainActiveFn>` / `train: Option<TrainFn>` in `WindowOpts` / `HeadlessOpts` (PH leaves them `None`; `Gamepad::poll(menu_screen, train)`). Headless `pad N keys lx ly rt lt rb ...` prints `train=...`.
- ST runtime `train.rs`: `active()` = HUD magic 0x52544b44 @0x02141900 && vtable 0x02178ea8 @0x0214190c; `dispatch()` calls `train_lever::step`, `train_whistle::blow`, `train_switch::set`.
- Verified: `cargo test -p nds -p nds-frontend` (mapper unit tests), `cargo build --release` of both game repos. Not verified: live driving on the ROM.

## Throttle lever (TrainLever): `train_lever::step(nds, ±1)` - FOUND, works headless via the pad (rt/lt)
- The lever is a 4-notch gear. Train actor (class vtable `0x02138f7c`, exam course: `0x022d1ccc`, reached as `[[[0x027e0ce0]+0x38]+0x58]`,
  `0x020da448` reads it the same way) holds the **gear at `actor+0x1fc`** (`0x022d1ec8`): 0 = reverse, 1 = stop, 2 = start notch (115), 3 = full (193).
- Pen path: lever UI update `0x020d9e8c` hit-tests the 4 notch rects (`0x020da3e0`, rects at `ui+0x1b4+8*n`), and for a different notch calls
  SetGear `0x020e6f50` (`actor+0x1fc = n`), SE `0x9015` (`0x206db24`), and sets byte `+0x4d` of the object behind pointer `0x0213f554` to 1.
  The actor update `0x020e8704` reads the gear every frame: table at `0x20e6c1c(actor)` = `0x02135fcc` (8 bytes/gear `{speed, accel}`):
  | gear | target speed | accel |
  |---|---|---|
  | 0 | -143 (reverse; the train first brakes to 0, then the reverse flag `actor+0x1e4 bit0` flips the target) | 50 |
  | 1 | 0 (brake) | 0 |
  | 2 | 115 | 50 |
  | 3 | 193 | 20 |
  The speed controller is `actor+0x10` (`0x22d1cdc`: `[0]` target, `[4]` current*16, `[8]/[0xc]` accel/decel; `0x020ee308` moves current toward target
  by accel per frame, `0x020fa860` sets target/accel); the HUD object `0x02141918+8` just copies `speed>>4`.
- Implementation `crates/runtime/src/train_lever.rs`: clamp gear+-1 into 0..3, write the word (+ the `0x4d` flag). A plain write between frames sticks (it is
  game state, not a per-frame input) and the 3D lever handle redraws from the same word. The click SE is NOT replayed: `debug_call9(0x206db24,..)`
  between frames stalls the train logic (speed freezes), so it is omitted.
- Evidence (`train_lever_pad.png`, 11 pad steps, speed = `[0x22d1ce0]>>4` 45 frames after each press): rt,rt,rt: gear 3, speed 146/177/193; lt: gear 2, 174 (decays
  toward 115); lt: gear 1, 155 (toward 0); lt: gear 0, 79, then 1; rt: gear 1 (0), rt: gear 2 (75 rising to 115), rt: gear 3 (106, 137 ...). Poke test: gear 0
  for 120 frames: speed 0 then -250, -750 (reverse engaged, target -143).
- Unverified: the click sound and whether `+0x4d` matters (unknown consumer); other courses (9/15) have different gear tables (`0x20e6c1c` selects by course type) but
  the same 0..3 gears; the overworld train rolled constantly in earlier notes, gear may be ignored there while no pen is held.

## Rail switch (TrainSwitch): `train_switch::set(nds, Dir::{Left,Right})` - FOUND, works headless via the pad stick
- The "rail switch" is the two-position handle (teal left arrow / orange right arrow, bottom centre of the touch screen) that slides in when a fork
  comes up ("lever appears at every intersection"). It is a **drag handle, not two tap buttons**: taps on the arrows (107,177) / (147,177) do nothing (no
  state change in a full RAM diff); a pen drag of the handle `(150,168)->(100,178)` moves it left, back to the right moves it right. This is why the user's taps never chose a branch.
- State = word at **train actor `+0x4c`** (actor = `[[[0x027e0ce0]+0x38]+0x58]`: `0x022cf208` in course 9 here, `0x022d1ccc` in the exam; same
  object as the gear at `+0x1fc`): **1 = right branch (default, handle right), 3 = left branch (handle left, rails ahead turn red on the left)**.
  The pen drag ends in `0x020ee9f8` (`state = (state+2)&3`, called from the actor update at `0x020db538`). Writers seen: `0x020fa79c` (fork code `0x020fa75c`
  stores the default 1/3 when a fork appears), `0x02028c9c` (stores 0 after the fork was passed). 0 = no fork pending (course 9 before the first fork);
  the exam course holds 3 from the start. Readers: the HUD handle (`0x020fa71c` resyncs the handle sprite to the state), the overlay object calling
  `0x020e7f94` from `0x02169a24` each frame, and the 3D rail colouring.
- Effect on the train (poke at the fork, course 9 `snap` 580 frames after the course-9 warp, actor lateral offset words `+0x5c/+0x8c/+0x218` flip sign
  when the train reaches the junction): state 3 -> `+0x218` grows 0 -> +3, +25, +44 ... +75 (left branch), state 1 -> 0 -> -3, -25, -44 ... -75 (right branch).
  Screens: `train_switch_pad.png` (rows: no input = right default, stick left, stick right; 3 frames each after the junction).
- Exam course (8): same field, starts at 3 (left). `train_switch_exam.png`: row 1 state 3 (default, left) ends head-on in front of the rival train at the
  fork (frame 6), row 2 state 1 (right) takes the other branch. The exam tutorial says "Slide the handle in the direction you want to go" and the map shows the
  rival's route with cyan arrows; the choice is therefore the player's (the pad only sets it, it does not solve the exam).
  Getting to the fork headless: warp to course 8 per above, answer "Yes." twice (tap (203,94)), A x30, then poke gear `actor+0x1fc = 3` every ~100 frames
  (the animal event forces gear 1) for ~1300 frames: "See how there's a fork in the tracks ahead?" tutorial dialogue (A to advance, "Yep." tap (203,94)).
- **Top-screen map**: the pen drag does not only toggle the word, `0x020db534..0x020db53c` also calls `0x020fa900(actor + 0x10)`, which stores the branch into the rail
  graph's junction node (node object byte `+0xe` goes 1 -> 3; node = `[grid + 0x3c*x + 4*y + 0x480]`, `grid = [[[0x027e0ce0]+0x34]+0x20]`, `(x, y)` = fork table entry `[sub+0x1c4]` of the
  sub-object `actor + 0x10`). The top map's orange dotted route (and the lit rails) is drawn from that node; the 3D view and the HUD handle follow the actor word. A bare word write therefore
  changed the bottom screen only. `train_switch::set` now calls `0x020fa900` through `debug_call9` after writing the word.
  Evidence `train_switch_map.png` (exam course at the first fork, junction crop of the top screen after 40 frames: start (left branch), stylus drag to the right, pad right with the fix, word write only = the old
  behaviour, route still on the left branch). Stylus and pad frames differ only by animation phase.
- Implementation `crates/runtime/src/train_switch.rs`: `set()` finds the actor, requires state in {1,3} (otherwise false: no fork pending, the game would overwrite the
  choice with its default when the fork comes up), writes 1 (Right) or 3 (Left); the handle follows by itself.
- Verified through the real pad mapper (`pad 3 0 -1.0 0` = stick left, headless on the dpad dump): state 1 -> 3, train takes the left branch; `pad 3 0 1.0 0` keeps 1.
- Unverified: left-handed layout (the handle component mirrors itself with `[sub+0x1d4] bit0`; whether the logical 1/3 meaning flips was not tested), other forks than
  course 9's first and the exam's, the click sound of the pen path (not replayed).

## Whistle (TrainWhistle): `train_whistle::blow(nds)` - FOUND, works headless (exam course 8 and overworld course 9)
- Pen path: the cord is a 3D object drawn by the static widget `CORD = 0x020badc0` (update `0x020da81c(this, ctx)`, vtable method, every frame). While the pen drags the cord it keeps
  `+0x46e` (s16 pull length: idle 8 = `+0x46a`, full 0x20) and `+0x458` (phase: 0 idle, 1 pulled, 2 retracting by 4 per logic frame). The strength (0 idle, 5 on the first pulled frame, then 8)
  is computed from the length and the update always ends with `set_whistle(T, strength)` (`0x020e79d4`; the call returns into `0x020dada0`). The whistle fires as soon as the pull
  passes ~50 px (pen y 32 -> 85); nothing happens on release other than the sound releasing.
- `T` = the train actor (same object as the lever's: `[[[0x027e0ce0]+0x38]+0x58]`, `0x022d1ccc` in the exam, `0x022cf208` in course 9). `set_whistle` stores `T+0x33c = strength` and counts
  `T+0x338` (ticks pulled, `> 0` = whistle active; +1 per logic frame, 150 -> -1 = locked until released); strength <= 0 zeroes the tick word. The game logic runs every second frame
  and `set_whistle` is the first thing of its frame.
- Readers (found with `rwatch 0x22d2004 8`): the predicate `whistle_active(T)` = `0x020e7d80` (`T+0x338 > 0`, also false while paused/cut-scene) and, behind it,
  1. the sound: `0x020e7210` -> `0x0212f71c(hud 0x02141918, min(strength, 7))` -> `0x0206f408` = start/refresh of SE `0x9403` in the SE pool (`0x020b51f4`) ->
     NNS player (`0x02004ae0` StartSeq, SEQ 0x25 on player 0xa; commands `PREPARE_SEQ`/`START_PREPARED` queued in the SND ring `0x0204f6xx`, the ARM9 -> ARM7 IPC word
     `PXI tag 7` only carries the queue pointer). The SE needs a refresh every logic frame, else it just rings out through its release (~30 frames);
  2. `heard_whistle(pos, range, min_strength)` = `0x02131f78` (true when `T+0x33c > min_strength` and the train is within `range`): every animal on the rails calls it per logic
     frame (`0x021172b0` with range 0x8000 / min 0, `0x02128ad0` with range 0x4000 / min 7 in the exam); this is the only gameplay effect found (scaring animals, nothing else reads the words).
- Injection (`crates/runtime/src/train_whistle.rs`, `blow(nds)`): four `Bus::entry_writes` (`until` = 8 M cycles): at the first `whistle_active(T)` entry (`0x020e7d80`, `r0 = T`) of the next logic
  frame, after that frame's `set_whistle(T, 0)`, write `T+0x33c = 8`, `T+0x338 = 1` (the state a pull leaves), and at the next cord update (`0x020da81c`, `r0 = CORD`) the cord's pull
  length `0x20` and phase 1 (the game then retracts the cord by its own animation, so the 3D cord is seen pulled and snapping back). Context check = `train::active`; returns false outside.
  `TrainCmd.whistle` is a LEVEL (true on every frame RB is held, `PadMapper::train_cmd`; the old edge made one press = one 0.5 s toot), so `dispatch` calls `blow` every frame while RB is held: the whistle rings continuously and stops with its release tail when RB is let go. The game's own 150-logic-frame cap of a pull is deliberately not mimicked.
- Evidence (headless, `NDS_INTERACTIVE`, snapshot of the exam after the intro; audio = RMS of (run with the whistle - the same run without), per frame, 32768 Hz stereo):
  pen pull (hold 6 frames): onset frame 14, RMS 4.5k, ~25 frame tail; `blow`: state `T+0x338/0x33c` = 1/8 at the logic frame, RMS 5.2k two frames later, tail ~30 frames; 40 frames of
  `blow` per frame: sustained RMS 6.0-7.2k for 41 frames, then the release tail. Course 9: pen strength 5 -> 3.8k, `blow` -> 5.5k. Cord pictured at frames 4..12 in `train_whistle_cord.png`
  (cord elongated and retracting while the HUD stays untouched). Absolute WAV peaks are dominated by the music (~29k clipping both with and without), so only the difference signal is meaningful.
- Not verified: animals reacting visibly (nothing within range in either course: the animal object memory is byte-identical after 90 frames with the pen pull and with `blow`, so the effect
  is the same as the pen's, but the reaction itself was not seen); the 0x9403 sound id may differ per train type (the same `0x212f71c` picks it from the pool call); the real pad path RB -> `blow`
  (only `blow` itself was driven, through an interactive command in a private nds-run copy); lifted (recompiled) code, where `entry_writes` fire at the same block entries by construction.
- Whistle as a level, verified through the real pad path (game binary, `NDS_INTERACTIVE`, `pad 1 0 0 0 rb` for 120 frames then released, 240 frames): `T+0x338` non-zero on exactly the 120 held frames
  (after the logic-frame latency) and 0 afterwards; audio difference RMS (per 4 frames) 6.0-7.8k throughout the hold, then 3.9k/1.9k/1.2k... a release tail of ~30 frames. The interactive `pad` command now records audio (`wavstart`/`wavstop`).

## Camera look with the right stick (TrainLever): `train_camera::look(nds, dx, dy)` - works headless via the pad
- The pen steers the train camera like a joystick, not a drag: camera object (vtable `0x02138c50`, exam course `0x02263e5c`, heap) is updated by
  `0x02130670(cam, touch)` every frame the pen is down: `cam+0x66` (pitch target, s16) += `(y-96)*5`, clamped to `[cam+0x2c, cam+0x2e]` = `[0, 4000]`
  (rest value 4000 = lowest view); `cam+0x68` (yaw target) += `-(x-128)*5` (clamp `cam+0x60 +- cam+0x30` only when `+0x30 != 0`; it is 0 here, so
  free, s16 wrap). The shown angles `+0x62/+0x64` ease toward the targets (`0x02130908`, <= 0x800 per frame). A second contributor (`0x021305c0`) adds the
  track's curve to `+0x68`. The pen tracker `0x22d1c4c` (dx/dy/velocity) is NOT what the camera reads.
- **The view does not recentre after the pen is released** (verified: 320 frames unchanged), so the stick does not recentre either.
- `train_camera::look` writes the same two targets: yaw -= dx*360, pitch -= dy*160 per frame (dx right, dy up; pen at the screen edge = 640), clamped
  with the game's own limits. Camera address: found once by scanning 0x2200000..0x2400000 for the vtable, cached, re-verified each call.
- Mapper: `TrainCmd::camera: (f32, f32)` (right stick, dead zone 0.2 rescaled, level per frame); in the train context the right stick no longer moves
  the free cursor. Headless `pad N keys lx ly rs=X,Y [rt lt rb ...]` drives the right stick. Dispatched in `train.rs`.
- Evidence (`train_camera_pad.png`, real pad path, 30 frames each): neutral; stick right (yaw -695 -> -11495, view orbits to the train's left side);
  left x60 (yaw 10105, other side); right x30 (back at -695, centred view); up (pitch 4000 -> 0, horizon/sky); down (back to 4000, default). Lever and
  camera at once: `rt rs=0.8,0` -> gear 3 and the yaw moves.
- Unverified: the overworld courses (9/15) camera object (same class expected); behaviour on the real windowed pad (the `poll()` path reads
  `RightStickX/Y` into `cursor` exactly as before, the train branch is in `PadMapper::frame`).
