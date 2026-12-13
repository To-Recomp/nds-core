# Phantom Hourglass sailing with the pad (Go / Stop, direct steering, camera orbit)

All commands act on guest state (`crates/runtime/src/sea.rs` of tetra-rapt-recomp); the pen is never used. Mapper side: the generic train plumbing of
TRAIN.md (`TrainActiveFn` / `TrainFn`, `TrainCmd`), PH only fills the callbacks. New in `TrainCmd`: `steer` (left stick level, zero while a menu focus or a message owns the stick).

## Context (no screen heuristics)
- Ship object update `0x0213a104(ship, ..)` (sea overlay, ARM) runs once per frame while the sea scene is up. The runtime records `r0` at each entry (the `Bus::trace` closure shared with the hotspot
  provider) and reports "sailing" while it ran within 3 frames and the course manager exists. Ship in the first sailing: `0x021f9fec`.
- Ship fields: `+0x2c` state machine (0..6, 0 = sailing, handlers `0x021358c8 / 0x021354d8 / - / 0x02137d74 / 0x02141478 / 0x021458b8 / 0x02154684`), `+0x14` position (3 x 20.12, x / y up / z),
  `+0x8c` the heading it faces (u16, 0x10000 = 360 deg; turns toward the course by at most ~125 per frame), `+0x9a` the heading to the next course point, `+0x84` speed, `+0x26e` byte: "may be sailed"
  (recomputed every update from the scene mode `0x027e077c == 1`, ... ; 0 in the first sailing's tutorial, where the course must be drawn first).
- Angles: heading 0 = +z, 0x4000 = +x, 0x8000 = -z, 0xc000 = -x (position moves by `(sin h, cos h)`); clockwise seen from above.

## Go / Stop (RT = Go, LT = Stop; LT is not the pen while sailing)
- The course manager `R = [0x0218ee9c]` (singleton, `0x021f8f74`) owns the lever panel (the turquoise "Go" over the orange "Stop"). `R+0x1c` = lever: **0 Stop, 1 slow notch, 2 Go**; `R+0x20` = value the panel
  animation follows; `R+0x38` drag timer. The pen path is `0x0213d7fc(R)`: a tap on the panel toggles, a drag up sets 2 and down 0 (`+0x1c = +0x20 = n`, click SE `0x42`). The ship's speed target `0x02136658` is a function of `R+0x1c`
  (0 -> 0, 1 -> 0x7b, 2 -> full). `set_lever` writes `+0x1c`, `+0x20`, `+0x38 = 0` (the click is not replayed).
- Evidence (headless, `NDS_SEA_FORCE=1`, a two point course 80 units ahead written like a drawn line, `touch=None` throughout): lever 0 -> v 0 and the position frozen; RT: lever 2, speed 986 / 1909 / 2833 and the ship moves;
  LT: lever 0, speed 1109 -> 0 and the ship stops; RT again: moves again.

## Direct steering with the left stick (bonus)
- The course is a list at `R+4` of 12 byte points (x, y, z 20.12), one distance word per point at `R+8`, `R+0xc` (u16) the count, `R+0xe` (s16) the index of the point being sailed to (-1 none).
  The chart overlay (`0x0212...`, pen -> `0x02079240` chart to world -> `0x0213d38c(R, &p, 1)`) appends the drawn points (spacing checked, 0x100 at most).
- While the stick is tilted (and `ship+0x26e != 0`, no message, no menu focus) `steer` writes a two point course every frame: `{ship position, ship position + 16 units at (facing + stick_x * 4600)}`, count 2, index 1, lever Go (slow
  notch below 0.55 tilt). A lead bigger than ~25 degrees made the ship slow to a halt while turning (its own turn limit is ~125 units per frame), so the target is always relative to the actual facing. Stick right = counter-clockwise (inverted at the user's request; the first version was clockwise).
  The sideways part goes through a straight-ahead zone (`straight_zone`: 0.15 + 0.2 x forward tilt, so up to 0.35 of sideways drift at full forward counts as zero; the rest is rescaled, a full sideways tilt is still a full turn).
  Pulling the stick back (`dy < -0.3`) or pressing LT drops the course and sets Stop (LT wins until the stick has been neutral); stick back to neutral does the same for the course the stick wrote (a course drawn with the mouse is untouched
  unless the stick is tilted while it exists: then the stick course replaces it).
- Evidence: forward: speed 801 -> 3572 and the ship moves 12 units; sideways (1.0, 0.5): the ship runs a clockwise arc (facing 0xc000 -> 0x0a3d over 360 frames, speed 4081 the whole time, 8 units); LT while steering: lever 0, cnt 0, speed 3249 -> 15
  and stays stopped while the stick is held; neutral then forward again moves; release: lever 0, cnt 0, speed 0. `touch=None` in every frame.

## Camera orbit (right stick)
- The pen does not move the sea camera: a drag on the 3D view only aims the ship's cannon (`ship+0x90/0x94` change with pen x). The view is rebuilt every frame by the camera controller, which sets eye / target / up of the camera object's data block
  (`[cam+4]+0x260 / +0x26c / +0x278`, 20.12) with setters (`0x02090ad8` ...) and then calls the look-at `0x02005dcc` at `0x0209d658`; its angles are outputs (a poke is overwritten the same frame), there is no yaw offset state.
- `nds::bus::EntryHook` (new in nds-core: a persistent callback at a code entry with `&mut Bus`, one `is_empty()` check per block like `entry_writes`) is registered at `0x0209d640` (the return of the last setter, before the look-at):
  the eye is moved around the target by the orbit offset (yaw about the vertical axis, elevation raised by the pitch offset, clamped 0.02..1.2 rad). The offset is integrated from the right stick (`TrainCmd::camera`, 0.04 rad per frame at full tilt),
  persists, and resets when the ship scene ends. In the sailing context the right stick is not the free cursor.
- Evidence (`NDS_SEA_DEBUG=1` prints `sea-camera:`): eye 1 unit behind the target at orbit 0; stick right 60 frames: orbit 0.84 rad, the ship seen from the side; 120 frames: seen from the other side; stick up: the view from above.

## Jump / boost (RB)
- The round arrow button at the bottom centre of the sailing view (touch layout with the 3D view on the bottom screen, next to Menu / Route) is the ship's jump: a leap with a speed burst. It is not a widget (not in the hotspot list); the course manager
  hit-tests it (`0x0213db38(R)`: box id `0x10` index 1 via `0x02034b4c`), a press and a release inside it sets the byte `R+0x40` for that frame (the manager clears it at the start of its next update). The per-frame boost function `0x021371f8(ship)`
  (called from the sailing update `0x02136c84` of the state-0 handler) reads it through the getter `0x0213dc38(R)` and answers: `ship+0x27c = 1` (speed fixed to `ship+0x7c`, ~1.13 x the target speed), cooldown `ship+0x270 = 0x14`,
  `+0x274 = 8`, the wake effect, a speed kick. Found by diffing the code that reads the pen state for a tap on the button against taps elsewhere (`rwatch 0x027e0d78`): only `0x0213dbbc` ran for the button.
- Pad: RB (an edge, one jump per press; `TrainCmd::whistle` level in the mapper) asks for a boost; an `EntryHook` at the entry of `0x021371f8` writes `R+0x40 = 1` just before the function reads it, so the game's own code does the rest (cooldown and state checks included).
  Writing the flag at the getter's first call was not enough: other callers use the same getter earlier in the frame and the manager clears the byte before the next frame's boost function.
- Evidence (`NDS_SEA_FORCE=1`, stick forward, `touch=None`): before: `ship+0x27c = 0`, y -0.24, speed target 192; RB: `+0x27c = 1`, `+0x270 = 20`, `+0x274 = 8`, then the height rises -0.24 -> +0.23 within 12 frames and falls to -0.30 after ~30 frames (the leap),
  `+0x27c` back to 0 at the landing, forward speed 196 -> 266 (the full-speed value); without RB the height stays -0.21 (flat).
- **Height**: the leap's vertical impulse is a function of the ship's speed (`ship+0x78` forward speed, turned into the factor `+0x84` inside the boost function and clamped to the lever's speed). Measured amplitude (peak y minus y at takeoff,
  20.12 units) before: 0.24 (slow / turning / low speed), 0.39 (speed 2649), 0.58 (3295), 0.62 (4096 + wave); the pen player taps at full speed. The pad jump now takes off at the full Go speed: the entry hook of `0x021371f8` writes the Go lever
  (`R+0x1c = R+0x20 = 2`) and `ship+0x78` = the literal of `0x021366c4` (266) when the ship is moving (`+0x78 > 20`; a ship standing still is not set going). After: 0.88-0.90 in every case (full tilt, partial 0.5, both turns, diagonal, press during the cooldown
  window of the previous jump (+10 frames), press right at the landing (+24), early press at speed 1355).
- Limits: the first sailing's story lock (`ship+0x26e`) is lifted only by the debug switch; the cooldown (20 frames) and the game's own state checks still apply, so RB during a cut scene or the cooldown does nothing; the click sound of the pen path is not replayed.

## Notifications while sailing, stick + RB
- "May the player sail now" comes from the game: `ship+0x26e` (gates incl. scene mode) and `ship+0x4f1` = the result of `0x0213a4f0(ship)` stored every update (an event / dialogue the game runs over the ship, state 3..6 = blocked). `sea::free` = `+0x26e != 0 && +0x4f1 == 0`.
  PH's message probe (`0x02039438`, text window drawn) is now `!sea::free && probe`: a text box over a ship that the game keeps sailing is a notification, not a dialogue; a blocking dialogue (ship blocked) still takes A / B and the stick.
- Mapper: in a driving context (`PadInput::train`) a touch screen with no widget but the HUD button is the cockpit, whatever the 3D-view heuristic says: a box or an effect over the view no longer turns the stick into a menu cursor / focus (`menu_screen` is
  cleared); steering, RT / LT / RB and the camera keep working. Steering is only written while `free`.
- A stick course is dropped after 3 frames without a stick command (was 1) so a single dropped frame cannot stop the ship.
- Not reproduced: a stop at the landing with stick + RB (headless, forced lock: 500 frame fuzz with RB every 23 frames at several tilts / turns; lever, count, index and speed stay put across the landing; RT / RB / RB+RT while steering keep speed >= 3511).
  The candidates that fit "stops when it lands, needs a neutral stick": a notification at the landing taking the stick (fixed above) and `ship+0x26e` flipping at the landing (the forced runs pin it to 1). The trap notification itself could not be triggered headless (the
  tutorial boxes are not the text window class and `+0x4f1` stayed 0 for them and for the chart screens); the blocked case (`+0x4f1 = 1`) was not observed live.

## Reaching the sea headless
- On the user's save copy (`NDS_ROM` = the D-pad patched dump): file Link -> Adventure, then before the load finishes `poke 0x20eaaa4 0` (save mirror area word 0) puts Link on the ship at the open sea (area words 1..5 load nothing).
  The first sailing's tutorial keeps the ship locked (`+0x26e = 0`, scene mode `0x027e077c = 0x11`, camera mode state machine `0x021162e4`) until a course is drawn; the chart ("feather pen") screen did not accept a drawn line headless
  (a pen down on the ship icon shows its name label, a drag draws nothing), so the runs use `NDS_SEA_FORCE=1` (an `EntryWrite` at `0x0213a17c` sets `ship+0x26e = 1`; verification aid only). `NDS_SEA_DEBUG=1` prints ship / course / camera state.
- Not verified: sailing after the tutorial in the real game (the lock is the only difference found), drawing with the mouse next to the pad (the chart overlay appends points exactly as before; only a tilted stick rewrites the list), docking / other UI while sailing
  (steering is off with `+0x26e == 0`, a message, or a menu focus), the lifted (recompiled) build (the hook sits at a block entry like `entry_writes`).
