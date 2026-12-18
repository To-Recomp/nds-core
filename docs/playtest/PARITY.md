# Pad parity: Spirit Tracks (ST) vs Phantom Hourglass (PH)

"Pen-free" means the pad never touches the DS touch controller or the screen for the feature: the runtime either writes the state a tap would have produced (widget / row activation by id, DS keys) or
draws the pad's pen **inside the game** (`PenFn`: the touch sample the game's own input code reads is overwritten, see ACTIVATE.md). The real mouse still uses the controller.
Verified = reproduced headless on a copy of the user's save with `touch=None` / `activate=<id>` in the `pad` trace (this repo's interactive driver) or by a screenshot; "unit" = only mapper unit tests;
"-" = not checked.

| Feature | ST | PH | Pen-free | Verified |
|---|---|---|---|---|
| Walk (stick / D-pad) | D-pad keys (patched dump) | D-pad keys (patched dump) | keys | ST + PH headless (keys=0x40 etc.) |
| Walk under a room-name banner / HUD button hidden | world context kept (`banner` rule) | same generic rule (PH world has no widgets) | keys | ST headless before/after; PH: floor banner "1F" (Mountain Passage, 9.3-9.6k px, below the 11k menu threshold) walked 260 frames with `keys=0x80`, never dropped (verified after `PenFn`); a PH banner over 11k px was not met (no room / area title found in Mercay or the passage) |
| Interact / attack (A) | DS A key | DS A key | keys | ST, PH (A advances boxes); after `PenFn`: PH A next to an NPC opened the box (`keys=0x1 touch=None`), enemy attack not seen (no enemy) |
| Roll (B) | DS B key | DS B key | keys | ST headless (roll under banner); PH after `PenFn`: B + stick = `keys=0x42 touch=None`, Link rolls (dust frames) |
| Spin attack / whirlwind (LB) | circle around Link (Link position provider) | same (`link.rs`) | in-game pen | **verified after `PenFn`**, both games: 24-point circle centred on Link (PH (196,94), ST (128,94)), only `PenFn` gets it (PH touch state 0x027e0d78 shows the circle), Link spins with the swoosh |
| Menu open (Y) | Menu widget id | Menu widget id when listed, else in-game pen at the HUD button | yes | ST earlier; PH: bar opened with `touch` going only to `PenFn` |
| Menu bar navigation / confirm / back | stick focus, A = widget id, B = back widget | same; bar hotspots are `modal` (bar slides over the live world) | yes (id) | ST earlier; PH: Y, stick, A on Collection / Sea chart / Map gave `activate=<widget> touch=None` |
| Message boxes (A / B advance) | probe `0x020a442c` | probe `0x02039438` + mode word `+0x15c` bit 16 | keys | ST earlier; PH headless (cursor far from the box) |
| Yes / No / choice rows (A = focused, B = last row) | `0x020a248c` list, pen-state replay at the list's handler | rows are widgets, same replay at the widget's update | yes (state replay) | both headless (`touch=None`) |
| Save prompt | Menu -> Save -> Yes/No rows | Menu -> Save -> Yes/No rows | yes | PH headless (Yes saves, B = No); ST earlier |
| Name entry keyboard | key rects asked from the game, id per key, injected at the key handler | keyboard keys are hotspots without id | ST id; PH in-game pen | ST earlier; PH **verified after `PenFn`** (new game flow): stick moves the focus key by key, A types (`touch` only for `PenFn`, name `NDSes/`), OK = `activate=<id>` then Yes -> file named |
| Shops | `-` (not looked at) | items / Buy / Quit are custom 3D / shape tests: cursor + A via in-game pen, no focus hotspots | in-game pen | PH headless: bombs selected, Buy answered |
| Inventory / collection / item slots | widget hotspots, focus | Items screen has no hotspots (custom code): cursor + A (in-game pen), B = back arrow tap (`back_tap`) | ST id; PH in-game pen | PH: screen opens by widget id, B closes it |
| Map / sea chart screens | widgets | map: widgets (Memo, Erase, back); chart: quadrant widget + back arrow; cells by cursor | id / in-game pen | PH: A opens, B closes the map |
| Free pen: drawing / dragging / aiming | LT + right stick = pen at cursor | same | in-game pen | PH: LT held on the floor moved Link 128,130 -> 92,141 in 40 frames, `touch` only to `PenFn`; ST: LT on the Menu button opened it |
| Boomerang path / bow / bombchu aim (PH), boomerang / whip / whirlwind aim, Phantom path (ST) | by LT + right stick drawing | by LT + right stick drawing | in-game pen | LT drawing works (above). PH only: RT = use the equipped item, hold to draw (ITEMS.md): in-game pen taps the HUD icon, then the pen starts on Link and follows the right stick (free cursor speed) while RT is held (boomerang, bombchu, bow aim; 480 px line limit), RT released = throw / shoot; tap items (bombs, hookshot, shovel, hammer) tap at the pen position on release; a quick RT tap with a neutral stick throws straight along Link's facing | | **verified headless** (boomerang: `touch=None`, curved path right then up-left drawn and thrown, quick tap throws straight; bombs tap at the steered spot; other items as far as the game accepts the pen) |
| Equipped item swap (PH) | n/a | RB = next owned item, Select + RB = previous (the game's own item bar played with the in-game pen, ITEMS.md); PH has ONE equipped item, no multi-slot quick access | in-game pen | **verified headless**: `2 -> 4 -> 5 -> 7`, back `7 -> 5 -> 4 -> 2 -> 3`, tool out with the right icon afterwards |
| HUD item buttons (PH item icon, Items button) | n/a | listed as `hud` widgets: never modal, never focus, the stick keeps walking | keys | **verified headless** (boomerang equipped: `keys=0x10`, no focus; bar opened and closed: same), unit test |
| Push / pull block arrows | `-` (not looked at) | OBJ cluster detect, stick taps the arrow (id 0 -> in-game pen) | in-game pen | **not re-verified live**: the block room is behind the locked key door (no key, bombs need the pen to place), warping to other entrances loads only 1F / 2F; unit tests only. The tap goes through the same `PenFn` path verified for the shop / keyboard |
| Rail switch | stick / D-pad left-right writes the state + junction node | n/a | state | ST headless (top map follows) |
| Train lever / whistle / camera | RT/LT, RB, right stick | n/a | state | ST headless |
| Camera / right stick | train camera look | free cursor | - | ST |
| Sailing (PH): Go / Stop | n/a | RT = Go, LT = Stop (lever `R+0x1c`), LT is not the pen while sailing | state | headless with the tutorial lock lifted (`NDS_SEA_FORCE`): ship accelerates on RT, stops on LT, `touch=None` (SEA.md) |
| Sailing (PH): left stick steering | n/a | two point course ahead of the ship rewritten each frame + Go; neutral / back / LT = Stop | state | headless (forced): arcs, stops, resumes (SEA.md); mouse drawing next to it not verified |
| Sailing (PH): jump | n/a | RB = the ship's jump button (`R+0x40` event, game's own boost code), always at full Go speed | state | headless (forced): amplitude 0.88-0.90 in every case (was 0.24-0.62), `touch=None` (SEA.md) |
| Sailing (PH): camera | train camera (right stick) | right stick orbits the camera (`EntryHook` before the look-at) | state | headless: side and top views (SEA.md); the pen never rotated the sea camera (it aims the cannon) |
| Microphone blow | X (`blow`) | X (`blow`) | mic flag | **verified after `PenFn`** (headless `pad ... x` now sets the mic): with X the game's mic buffer (PH 0x20ee800, ST 0x21abce0, 1 KB) holds noise 16..239 instead of flat 0x80 |
| Cursor mode (R3) | left stick = cursor | same | in-game pen | unit |

## Gaps closed in this pass
- **PH menus, bar and choice rows** now activate by widget id (pen-state replay); the bar is `modal`.
- **ST and PH pad pen is drawn inside the game** (`PenFn`): PH at the touch update `0x0207ad30`, ST at `TP_GetLatestRawPoint` `0x0202ea5c`. Every tap / drag the pad makes for hotspots without id, spin, free cursor, drawing and 3D object taps
  no longer reaches the touch controller (ST verified: LT at the Menu button opened the Menu; PH verified: pen movement, shop, Items back arrow).
- **PH message probe** corrected (`0x02038efc` also runs in the plain world) and PH's shop prompt no longer counts as a dialogue.
- **Banner rule** (ST) already generic; works for any game that reports a banner-sized overlay.

## Remaining limits
- PH shop items / Buy / Quit, PH item slots and chart cells, ST shops (not looked at), have no focus hotspots; the free cursor + A is used. Probing the shop item 3D hit test (`0x0202b8e0`) between frames to get
  rectangles broke talking to the shopkeeper afterwards, so it was dropped.
- Free-form pen items (sea chart notes, Phantom paths, whip aim, ST boomerang) work through LT + right stick drawing, which is a pen driven by the stick, not an aim assist. PH's equipped item has a stick-only aim on RT (ITEMS.md);
  ST has none.
- The in-game pen replaces the controller only for the pad; the touch screen sample is still sampled once per game poll, so very fast strokes are limited to the poll rate (about every other frame in ST).
- ST pen: only the raw sample is overwritten; code that reads the PXI shared word directly (not seen) would not see the pad's pen.
- Not re-verified live after the `PenFn` change: PH block arrows (see the table), a PH room banner over 11k px, enemy attack with A.

## Regression pass after `PenFn` (headless, copy of the user's saves, `touch` real controller always None)
| Item | Result |
|---|---|
| Whirlwind PH / ST | verified, no regression |
| PH name-entry keyboard | verified, no regression |
| Microphone blow PH / ST | verified, no regression |
| PH roll (B), interact (A) | verified, no regression |
| PH block push / pull | not verifiable headless (room unreachable) |
| PH banner walk | verified for the floor banner (no stall); big banner not met |
| **Phantom pen at the end of a conversation** | **regressed, fixed**: see below |

### Phantom pen after a conversation / chest
Symptom: Link walked toward a point of the screen with no input, at the end of a conversation. Cause: PH has no `dialogue_keys`; between two boxes of a conversation, after a Yes / No answer
(the choice rows disappear) and while the next box is not yet reported, the message probe is false while the touch screen still looks like a menu (`objpx` 29k..41k), so a pressed A took the
"screen without known buttons" branch and tapped `DIALOGUE_TAP` (128,150): the pad's pen, now drawn inside the game by `PenFn`, then walked Link to that point ([INFERENCE] before `PenFn` the same tap went to the touch controller
and the game ignored it on the dialogue). Trace (Link's house NPC, A mashed): 40 frames of `touch=Some((128,150))` with `message=false`, Link 148 -> 82; after the fix 0 pen frames, Link stays.
Fix (`gamepad.rs`): `PadMapper::quiet` counts frames since the last world frame, message box or widget (`QUIET_FRAMES` = 180); while it is within that window on a menu-looking screen whose cursor was not moved, A / B are the game's keys
(no tap). The text-box tap stays for a screen the player never left a world / dialogue for (title screen). Chest opening was not reproduced (no reachable chest); the same screen state (no message, menu-looking touch screen) is covered by the rule.

### PH menu bar closed, stick took the stylus (second regression)
Repro (user's 21:04 save, headless: the dream intro plays, A skips it, Link stands in front of a hut in Mercay at (128,94)): Y opens the bar, B closes it, hold the stick: `keys=0x0`, the cursor crosshair slides across the screen, Link never walks.
Cause: after the bar closed the game keeps listing its HUD Menu button `(0,165)-(56,191)` as the same widget class as the bar (`MENU_BAR_VT`), which `hotspots.rs` flags `modal`; `modal` forced the mapper's menu context for good, so the stick drove the free cursor (pen).
ST has no modal widgets, which is why it worked.
Fix (`gamepad.rs`, no per-game code): a modal widget only keeps the menu context while something other than the HUD Menu button is listed (`!hud_only`); leaving the menu for the world needs 3 frames of world (`CONTEXT_EXIT_FRAMES`, entering a menu keeps the 10 frame debounce) and clears the menu crosshair.
Test: `the_menu_button_left_after_the_bar_closed_does_not_keep_the_cursor_mode`. Trace after the fix: bar closed -> stick gives `keys=0x10`, `touch=None`, no cursor after the 3 frame exit; ST same trace: `keys=0x10` straight away, `touch=None`.
Remaining difference: while the bar slides out (about 20 frames, its widgets are still listed) the stick moves the bar focus in both games; headless `hotspots` now prints `modal`.

### Pen drawing offset and weak blow (fixes)
- **Drawing placed away from the visible cursor (PH / ST pad pen).** The pad's cursor overlay and its in-game pen come from one place (`PadOutput::cursor` / `touch`, DS coordinates; no window transform is involved, the mouse's `window_to_touch` reads
  `inner_size()` on every call), so a stale window scale cannot move the pad pen. Root cause found instead in `Bus::run_entry_writes`: the pen queues one sample (x, y, touching, flags) per frame as four `EntryWrite`s at the game's touch update, the game polls
  about every other frame, so two samples wait; the queue was drained with `swap_remove`, which scrambles the order, and the OLDER sample's y (or x) could be written last: the game saw a mix of old and new coordinates. Frame hitches (window focus changes, alt-tab)
  make more samples wait, so the offset grows and vanishes again when pacing recovers. Fixes: the queue keeps its order (oldest first, newest wins; test `queued_entry_writes_fire_oldest_first_so_the_newest_value_wins`, which failed before), and both games' `pen.rs`
  now keep only the newest sample pending and drop it on pen-up (no stale sample after the release, tests `only_the_newest_sample_waits_and_a_pen_up_drops_it`). Pen-down writes a fresh sample (flags 0) at the cursor, so there is no drag from the previous point.
  Headless check: LB circle: the game's pen state follows the pad's samples, 23 down frames, clean pen-up afterwards.
- **Blow (X).** The games measure the mean square of the last 128 8-bit mic samples about 0x80 (`0x020d863c`, stored at `0x020eeccc+2` in PH) and a flame blows out when it is above 3000 (`0x0214bf74`). The old host signal was uniform noise of +-0x700 (ADC units): level 3546..4877
  (average 4166), only 18 % above the threshold at worst. Now a full-scale square wave (`MIC_BLOW_AMPLITUDE` 0x7F0 around 0x800, 8 conversions up / 8 down, continuous while the button is held, no randomness, no gaps): the 8-bit samples are 0xFF / 0x01 and the level is
  16129 in every one of 115 frames measured (5.4 x the threshold). The level is 0 again as soon as the button is released. Unit tests `blow_is_a_continuous_square_wave_far_above_the_games_threshold`, `microphone_blow_returns_loud_noise_around_mid_scale`.
  Not verified: an actual flame going out (none reachable headless; the detection level was read with the mic detector enabled by a poke, `0x020eeccc` = 1).
- **Blow, end to end (second pass).** The detector is enabled by the blowable actor's own constructor (reference counter `0x020eeccc`), not by a flag the pad could set; with a natural actor in the room and X held, the game's level is 16129 every frame and the actor's check
  function is reached; the check also needs Link in the flame's zone, life > 0 and `+0x158 == 0` (MIC.md). Windowed and headless share `Nds::set_mic_blow(PadOutput::blow)`. A flame actually going out was NOT reproduced (no reachable blowable flame; see MIC.md).
- **Blow, root cause found (third pass).** The game classifies the mic with the SDK blow detector (zero-crossing statistics over the 1 KB ring), not only a level: the square wave was rejected (volume byte 0), so Link never blew and the Temple of Fire door candles
  never reacted. The feed is now clipped white noise (classified 255 in 60/60 windows). Headless on the NDS save: facing each candle with X held takes it 1 -> 3 (out) in ~12 frames and the door opens; candles need Link close and FACING them (MIC.md).

## Shaking off the Gels (PH Temple of Fire 3F): right stick - done, verified headless
Reproduced headless (copy of the user's save): 2F stairs-down door record `0x22548ac` (`+0x12` = 2, `+0x13` = 0) loads map 2 = **3F** with three `GELL` actors (vtable `0x02185a34`, overlay 32). A sword slash across a big Gel splits it; the small ones cling to Link (walk speed about 30 %) and the touch screen shows the "RUB!" bubble. The red Chuchu (2F, by the lava) only knocks back; `FreeA.nsbca` is unused.
- **Grabbed signal (game state, no pixels):** Link's cling state object (overlay 5, per-frame update `0x02107f40`, runs every other frame while the state exists; add `0x02107e00`) keeps the clinging actors in 8 slots `{actor id, handle}` at `+0x44` (`-1` = free). Grabbed = the update ran lately and any slot is not -1 (`tetra-rapt-recomp/crates/runtime/src/shake.rs`, recorded by the trace at the update entry, fed to the pad as `PadInput::shake`, `WindowOpts/HeadlessOpts::shake_active`). The slots follow the real clinging (cling at frame 28, re-cling at 54 / 74 after the split; the bubble itself lingers ~26 frames after the last slot empties, so the Gel actor mode word `+0x29c` and the bubble pixels were not usable).
- **What the game accepts** (measured by the slot count, real touch, 1 frame steps; a bubble test is misleading because the bubble expires on its own): random jitter (even +-10 px) and a bow tie sweep free Link, slots 2 -> 1 -> 0 in about 45 frames; a pure left-right line (any period / width), x-only or y-only noise, a square or a circle do NOT. The scribble must change direction in both axes.
- **Pad mapping** (`gamepad.rs`, `SHAKE_*`): while grabbed the right stick is not the free cursor; the pen goes down inside the game (PenFn, `touch=None` on the controller) while the stick is tilted, x = 150 + stick x * 70 px, y = 70 +- 15 px of per-frame pseudo random wobble (the game needs the y direction changes); neutral stick = pen up. Headless verification (`pad N 0 0 0 rs=1,0` / `rs=-1,0` alternating): idle stays clung (2 slots for 400 frames); flicks every 3 / 4 / 6 / 8 frames free Link (2 -> 0 slots) after 51 / 56 / 54 / 72 frames (5 frames: 125); outside the grab the right stick moves the cursor as before. Unit test `while_shaking_the_right_stick_sweeps_the_pen_sideways_with_a_wobble_and_is_not_the_cursor`.
- **Recommended gesture:** flick the right stick fully left-right-left-right, one flick every 4-6 frames (about 8 per second) for about a second; the Gels fall off and Link is at full speed (they can cling again when they reach him).
- Debug tool: interactive `blog 1` / `blogdump` / `blog 0` (ARM9 block-entry histogram).
- Repro route (deterministic, ~25 s headless): boot 500 frames, taps (128,100) (128,100) (128,70) (205,177) (130,80) with 300 frames after each, 600 frames, walk up (keys 0x40) 14 x 40 frames to 2F, poke `0x22548ac+0x12 = 2`, `+0x13 = 0`, walk down (0x80) until `0x21b2e20+0x12 == 2`, walk up 5 x 20, slash across the Gel (drag of 11 touches, 8 px apart) until a 4th GELL actor appears.
- Other scribble / tap-repeatedly mechanics (webs, ice, wake-up in PH; ST) were not scanned: gap. Anything that reuses the same cling-slot state object would already work.
