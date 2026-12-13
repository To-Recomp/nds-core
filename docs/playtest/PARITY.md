# Pad parity: Spirit Tracks (ST) vs Phantom Hourglass (PH)

"Pen-free" means the pad never touches the DS touch controller or the screen for the feature: the runtime either writes the state a tap would have produced (widget / row activation by id, DS keys) or
draws the pad's pen **inside the game** (`PenFn`: the touch sample the game's own input code reads is overwritten, see ACTIVATE.md). The real mouse still uses the controller.
Verified = reproduced headless on a copy of the user's save with `touch=None` / `activate=<id>` in the `pad` trace (this repo's interactive driver) or by a screenshot; "unit" = only mapper unit tests;
"-" = not checked.

| Feature | ST | PH | Pen-free | Verified |
|---|---|---|---|---|
| Walk (stick / D-pad) | D-pad keys (patched dump) | D-pad keys (patched dump) | keys | ST + PH headless (keys=0x40 etc.) |
| Walk under a room-name banner / HUD button hidden | world context kept (`banner` rule) | same generic rule (PH world has no widgets) | keys | ST headless before/after; PH not seen with a banner |
| Interact / attack (A) | DS A key | DS A key | keys | ST, PH (A advances boxes) |
| Roll (B) | DS B key | DS B key | keys | ST headless (roll under banner); PH `-` |
| Spin attack / whirlwind (LB) | circle around Link (Link position provider) | same (`link.rs`) | in-game pen | unit + earlier headless per game; not re-run after `PenFn` |
| Menu open (Y) | Menu widget id | Menu widget id when listed, else in-game pen at the HUD button | yes | ST earlier; PH: bar opened with `touch` going only to `PenFn` |
| Menu bar navigation / confirm / back | stick focus, A = widget id, B = back widget | same; bar hotspots are `modal` (bar slides over the live world) | yes (id) | ST earlier; PH: Y, stick, A on Collection / Sea chart / Map gave `activate=<widget> touch=None` |
| Message boxes (A / B advance) | probe `0x020a442c` | probe `0x02039438` + mode word `+0x15c` bit 16 | keys | ST earlier; PH headless (cursor far from the box) |
| Yes / No / choice rows (A = focused, B = last row) | `0x020a248c` list, pen-state replay at the list's handler | rows are widgets, same replay at the widget's update | yes (state replay) | both headless (`touch=None`) |
| Save prompt | Menu -> Save -> Yes/No rows | Menu -> Save -> Yes/No rows | yes | PH headless (Yes saves, B = No); ST earlier |
| Name entry keyboard | key rects asked from the game, id per key, injected at the key handler | keyboard keys are hotspots without id | ST id; PH in-game pen | ST earlier; PH `-` |
| Shops | `-` (not looked at) | items / Buy / Quit are custom 3D / shape tests: cursor + A via in-game pen, no focus hotspots | in-game pen | PH headless: bombs selected, Buy answered |
| Inventory / collection / item slots | widget hotspots, focus | Items screen has no hotspots (custom code): cursor + A (in-game pen), B = back arrow tap (`back_tap`) | ST id; PH in-game pen | PH: screen opens by widget id, B closes it |
| Map / sea chart screens | widgets | map: widgets (Memo, Erase, back); chart: quadrant widget + back arrow; cells by cursor | id / in-game pen | PH: A opens, B closes the map |
| Free pen: drawing / dragging / aiming | LT + right stick = pen at cursor | same | in-game pen | PH: LT held on the floor moved Link 128,130 -> 92,141 in 40 frames, `touch` only to `PenFn`; ST: LT on the Menu button opened it |
| Boomerang path / bow / bombchu aim (PH), boomerang / whip / whirlwind aim, Phantom path (ST) | by LT + right stick drawing | by LT + right stick drawing | in-game pen | the pen works (above); no item-specific run; no stick-only aim / auto path (limit) |
| Push / pull block arrows | `-` (not looked at) | OBJ cluster detect, stick taps the arrow (id 0 -> in-game pen) | in-game pen | PH earlier (BLOCKS.md) |
| Rail switch | stick / D-pad left-right writes the state + junction node | n/a | state | ST headless (top map follows) |
| Train lever / whistle / camera | RT/LT, RB, right stick | n/a | state | ST headless |
| Camera / right stick | train camera look | free cursor | - | ST |
| Microphone blow | X (`blow`) | X (`blow`) | mic flag | `-` (not re-run) |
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
- Free-form pen items (boomerang path, bow / bombchu aim, sea chart notes, Phantom paths, whip aim) work through LT + right stick drawing, which is a pen driven by the stick, not an aim assist. No game-specific
  stick-only aim (e.g. aim with the stick and release to throw) exists in either game.
- The in-game pen replaces the controller only for the pad; the touch screen sample is still sampled once per game poll, so very fast strokes are limited to the poll rate (about every other frame in ST).
- ST pen: only the raw sample is overwritten; code that reads the PXI shared word directly (not seen) would not see the pad's pen.
- Not re-verified after the `PenFn` change: spin / whirlwind, name-entry keyboard on PH, microphone blow, PH roll (B), PH block arrows.
