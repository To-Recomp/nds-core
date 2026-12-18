# Touch hotspots in guest RAM (PH / ST, USA)

Provider code: `tetra-rapt-recomp/crates/runtime/src/hotspots.rs`, `choo-choo-recomp/crates/runtime/src/hotspots.rs`
(installs `Bus::trace` on the widget update function; list = widgets updated in the last 8 frames).
Harness: `NDS_INTERACTIVE=1 <game-bin> --headless 1` (set `NDS_SAVE=/tmp/x.sav`): `hotspots`, `hshot PATH [focus]`,
`pad N keys lx ly [a b l3 rt]` (real PadMapper + focus). `NDS_HOTSPOT_DEBUG=1` logs widgets every 30 frames.

## PH
- Widget update `0x020d0610` (ARM; r0=widget, r1/r2 = x/y offset of its layout). Widget: +0 vptr, +8 s16 shape id,
  +0xa user id, +0xc u8 record index (0xff = none), +0xd state, +0xf enabled. Hit test = vtable slot 2
  (0x020d0908 / 0x020cffa0): pen inside shape record `idx` + offset.
- Shape record = `{u16 x, u16 y, u8 w, u8 h}`; x/y: signed 12 bit, bits 12-13 anchor (0 start, 1 centre, 2 end); inclusive test.
  Bank lookup: table pointer literal at 0x020344a8 (per-bank id range at +0xc/+0x10), bank objects array at [0x027e0cbc+4],
  entry = [obj+0xc] + ((id - min - 1) << 4), records at [entry+8]+8.
- Name-entry keyboard keys are not widgets: object = [[0x021021e8]], shape id +0x234, key record range from list at +0x178 (+8..+0xc).
- Touch state: DTCM object 0x027e0d78 (+0xc down, +0x10 x, +0x14 y).

## ST
- Widget update `0x02062cc0` (ARM; r0=widget): rect = four s16 {x,y,w,h} at +0x18 (hit x<=px<x+w), +0x2a enabled.
- Name-entry keyboard (static object, `0x020bb1ac` in the runs; update `0x020b88c8(this)`, handler `0x020b9600(this, touch)`): layout id s16
  `this+0xc` (145 for every tab), keys `this+0x12 ..= this+0x14` (0..=48). The runtime asks the game for each key rectangle with
  `0x02018240(out, layout, key)` (four s16 `{x, y, w, h}`; 19x19 keys on a 20 px grid: digits y 54, qwerty y 74, asdf y 94, zxcv y 114, ';' space '[' ']' y 134,
  special keys 0 backspace, 1 caps, 2 shift, 3 space) through `Nds::debug_call9` (cached per layout) and lists them as hotspots; see ACTIVATE.md for the press.
- Dialogue choice rows (`0x020a248c`): press on row i sets `this+0x174 = i`, release over the same row sets `this+0x172 = count - i - 1` and calls
  `0x020a1d8c(this, 1)`; still pen taps (id 0).

## Visibility
Enabled widgets are not always drawn (empty slot of the PH menu bar, the unused rows of a choice list, a hidden
third button on PH mode select), and nothing in the 16-byte widget header tells (state/flags/enable are identical).
So the providers filter on the touch-screen framebuffer (`hotspot::looks_empty`: interior matches the 3-pixel ring
around it; `hotspot::mostly_white` for PH choice rows, which are white bubbles over the 3D scene).

## PH dialogue choices
Choice rows are widgets of vtable 0x020e8958 (shape 30, record idx 0..3, one per row, idx 0 = bottom row, offset (0,22)).
All 4 rows are enabled even for a 2-answer prompt; only rows with a bubble are reported. B = the bottom row (No).
Reach a controllable PH state fast: file 1 -> Start -> Adventure, then right after the Adventure tap
`poke 0x20eaaa4 0xb` (area word of the save mirror) lands on the Mercay beach (Menu button (10,184); Menu -> Save (44,177) -> Yes/No).

## PH menu bar
Back arrow (0,162)-(18,191), Save, Collection, (empty slot), Map: class 0x020e893c widgets, shape 4/12, ids 4..11.

## Back
Choice prompt: the bottom choice. Otherwise `mark_back_corner`: hotspot touching the bottom-left corner (x0<=8, y1>=184).

## Pad (gamepad.rs)
Layout (printed letters): LB = spin attack (circle around Link), LT = pen at the free cursor (right stick), Y = Menu tap,
X = microphone blow, A / B = the game's A / B keys (sword slashes, interact / roll on the D-pad patch) and, in a menu with hotspots,
confirm / back, R3 = cursor mode, Start = Start; RT = use the equipped item and RB = next item, Select + RB = previous item (PH, ITEMS.md; RT / RB / LT are the train / sea controls there); the other keys are not
forwarded. In gameplay the left stick never touches the pen: on the D-pad patched dumps (variant `dpad`, `PadProfile::walk_keys`) it presses
the D-pad keys (8 directions), on the retail ROMs it does nothing (docs/playtest/WALK.md). Any stroke starting while the pen is down is
preceded by 4 pen-up frames; a stroke from pen-up starts at once, also while a walk key is held. In focus mode the crosshair is hidden unless
the free cursor is used.
Dialogue boxes: while a dialogue is up the touch screen is a "menu" (3D world gone) and the HUD's Menu button widget stays alive (ST; PH has
no hotspot at all). A screen whose only hotspots are the Menu button (`PadProfile::menu`) is NOT navigated by focus: A taps the text box
(128,150) only when the game reports no message box (PH / ST both report their boxes now and get the A / B keys, see ACTIVATE.md) and the DS A key is withheld then (no double advance). Once the free cursor was moved
A clicks the cursor instead. Before this, A clicked the focused Menu button (opened the Menu over the dialogue) and masked the DS A key.
Spin: the circle is centred on Link's screen position when the game crate supplies it (`WindowOpts::link` / `HeadlessOpts::link`, PH:
`crates/runtime/src/link.rs`, see SPIN.md), else on the screen centre; it ignores the free cursor.
Interactive `pad N keys lx ly [a b y lb lt r3]` mirrors that layout (edge-triggered like on the real pad; `a` / `b` also press the DS keys);
interactive `link` prints the provider's value.

## Verified (overlays checked against PNGs)
PH: file select (3), file options Copy/Erase/Start/back (5), mode select (5), name entry (tabs, 49 keys, Cancel, OK).
ST: file select (2), file options (5), mode select (5), name entry tabs/Cancel/OK (no keys), in-game HUD Menu (1) and menu bar (5).
Not covered: PH in-game menus/dialogue choices (never reached a controllable state), ST dialogue choices, custom screens (sea chart, items, shops).
