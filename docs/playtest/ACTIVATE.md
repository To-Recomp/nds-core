# Direct activation (no pen) of UI elements

Design rule: the pad never clicks a screen position when the game has a logic-level hook. Pen strokes stay only for drawn
gestures (the spin circle, slashes). Everything else is activated in the game's own state, from the runtime crate of each game;
`nds-core` only carries the generic mechanism.

## Generic mechanism (nds-core)
- `Hotspot::id: u32` (0 = none): opaque handle the game runtime put into the hotspot it lists.
- `nds_frontend::ActivateFn = Box<dyn FnMut(&mut Nds, u32)>` (`WindowOpts::activate`, `HeadlessOpts::activate`): called between
  frames when the pad output says `PadOutput::activate = Some(id)`. The pen is not touched (`touch = None`).
- `Bus::entry_writes` (`nds::bus::EntryWrite {cpu, pc, r0: Option, addr_reg: Option, addr, value, until}`): one-shot guest write performed when `cpu` enters
  `pc` with `r0 == r0` (checked once per block entry; a single `is_empty()` test when unused). It lets a runtime inject an event at the
  exact point of the guest frame where it is consumed (writes between frames are wiped by the guest's frame-start clearing). Entries
  expire after `until` (bus cycles; ~2.24 M per frame).
- `PadMapper`: A on the focused hotspot / B on the back hotspot / Y on the HUD Menu hotspot -> `activate` when the hotspot has an id,
  else the old pen tap. The HUD Menu button is found from the hotspot list (`hotspot::is_menu_button`: 36..70 px wide, <= 34 high,
  bottom edge, touching the left or right screen edge, so it follows the handedness setting); `PadProfile::menu` is only the fallback
  when no such hotspot is listed. The ST menu bar's own corner toggle (28..70 wide) is flagged `back` by `mark_back_corner`.
- Dialogue boxes (`PadProfile::dialogue_keys`): when the touch screen is a menu whose only hotspot is the Menu button, A/B are forwarded
  as the DS keys (no text-box tap, no focus navigation), so A can never press the Menu button over a dialogue.

## Spirit Tracks
- Widget update `0x02062cc0(widget, ctx)`: a tap = pen down inside (`ctx` slot A, input object `+0x148`, := widget id `+0x10`, state
  `+0x28 = 1`), pen up inside (slot B, input object `+0x14c`, := the id; `0x02062d60`). Input object = `[0x0204a0f0 + 0xdec]`
  (`0x0225fe40` in the runs). The owner polls slot B each frame through `0x01ff9b50` (returns the s16 id); the frame start clears B
  (`0x0201865c`) and A (`0x020c5880`).
- Activation = `EntryWrite{pc: 0x02062cc0, r0: widget, addr: input+0x14c, value: id}`: B is set right after the frame-start clear, as the
  widget's update is entered. Id = widget address (also the hotspot id).
- Verified headless on the D-pad patched dump (`touch=None` in every step): Y opens the menu bar, A on Collection opens it, B / Y close the
  menu bar, A on file 1 of Select File starts the name entry.
- Name-entry keyboard keys (id `0x80000000 | key`): the handler `0x020b9600(this, touch)` calls the hit-test update, then reads `this+0x1c`
  (key hit) / `this+0x18` (key) and the touch struct flags `touch+0x20` (bit 1 = pen released) before acting. The runtime records `(this, touch)`
  from the trace of the handler entry and injects, at `0x020b9614` (return of the update, any r0), `this+0x18 = key`, `this+0x1c = 1`,
  `touch+0x20 |= 2` (three `EntryWrite`s). No pen involved.
- Dialogue / prompt choice rows (class `0x020a248c(this, touch)`, `touch` = the static input struct `0x020b5066`, 2-byte aligned: `+0xc` touching,
  `+0xe/+0x10` pen-down x/y, `+0x14/+0x16` release x/y, `+0x20` flags: bit0 down edge, bit1 release): hotspot id `0x40000000 | row << 24 | (this - 0x02000000)`.
  While any choice list is alive ONLY its rows are listed (modal; keyboard keys / widgets under the prompt dropped, focus lands on the first row, B = last row).
  Activation replays a real tap over `CHOICE_TAP_STEPS` = 8 frames from the hotspot provider (one `EntryWrite` batch per frame, 16-bit writes relative to the
  handler's r1 via `EntryWrite::{addr_reg, half}`): frame 0 flags = 1 + down position (handler sets `this+0x174 = row`), frames 1-5 touching + position
  (handler sets `this+0x178 = 1`), frame 6 flags = 2 + release position (handler stores `this+0x172 = count - row - 1` and runs `0x020a1d8c(this, 1)`).
  If the list is still alive 14 frames later the rows lose their ids (pen tap fallback on the next press) until the list is gone.
  Verified headless with `touch=None` on the name-entry prompt: A on Yes -> "right or left hand?" prompt, B -> back to the keyboard.
  (Writing 32-bit words at r1+off silently hit the wrong address: the struct is not word aligned. Calling the finish function between frames froze the game.)

## Message boxes over live hotspots (ST)
- Detection (`MessageActiveFn`, `WindowOpts::message_active` / `HeadlessOpts::message_active`, `PadInput::message`): the text box class (vtable
  `0x020b49dc`) has a per-frame update `0x020a442c` (vtable slot 3, `this` = r0) that runs only while a box is open (printing, waiting with the orange
  arrow, turning the page; checked with `rwatch` on the vtable slot: 6 calls in 6 frames while "Save complete." is up, 0 once dismissed). The
  runtime records `(this, frame)` from the trace and reports "message up" when it ran within 3 frames and no choice list is alive (a Yes/No prompt is
  also drawn in a message box; its rows keep the focus). The state byte `this+0x10` is NOT usable (0 while "Save complete." waits).
- Mapper: with `message` up, focus navigation is off (no outline, A/B not captured as focus clicks) and, with `PadProfile::dialogue_keys` (ST), A/B are
  forwarded as DS keys. When the box disappears the focus is re-acquired. PH reports its boxes too (below).
- Verified headless: name entry -> Yes / right-handed -> "Saving..." then "Save complete." over the live keyboard: `focus=None` for the whole box,
  A gives `keys=0x1, touch=None, activate=None` (no key clicked) and the game continues to Select File; the focus is back on the keyboard
  / prompt rows when no box is up. Gap: on the frames between a prompt closing and the next box opening nothing is up yet, so a press there still
  hits the focused element.

## Phantom Hourglass dialogue boxes and choice prompts (pen-free)
- PH's text window class (vtable base `0x02057d8c`, subclass for choice prompts overrides slot 0 at `0x0203cc24`) has the per-frame update in vtable slot 0, `0x02038efc(this)`: it runs about every
  other frame while a box is printing / waiting / turning the page and not at all otherwise (found by diffing the block-entry sets of a "Welcome, shopper!" box against the same room without a box; 29 calls in 60
  frames with the box, 0 without). The runtime (`tetra-rapt-recomp/crates/runtime/src/hotspots.rs`) records `(this, frame)` and reports "message up" when it ran within 3 frames and no choice row was updated lately,
  exactly like ST (`MessageActiveFn`).
- The game takes the DS A key for a plain box natively (A advances / closes it; it ignores the D-pad and A for choice rows, which are touch widgets). The mapper therefore forwards A / B as keys whenever
  `PadInput::message` is up, whatever the profile flag and wherever the free cursor is (before, a moved cursor made A click the cursor instead). The old pen tap on the text box remains only for
  menu-context screens that report no message and have no widgets (e.g. the title screen).
- Choice rows (vtable `0x020e8958`, widget update `0x020d0610`, state byte `+0xd`: 1 idle, 2 pressed, 4 held, 8 clicked): the prompt loop (`0x0203cc24`) updates the 4 rows and, for a row whose update returns state 8,
  stores the answer (`0x0203bd48(this, row index)` -> `this+0x576`). The row reaches 8 when the pen state struct (`0x027e0d78`: `+0xc` touching, `+0x10/+0x14` down position, `+0x24/+0x28` release position,
  `+0x34` flags 5 = down edge / 2 = release edge) shows a press and a release inside it. Row hotspots carry id = widget address; `ActivateFn` queues 4 steps of `EntryWrite`s on that struct, each fired at the entry of that
  row's own update (`r0 = row`), then waits for the row's next update: down edge, two held frames, release. It is a replay of the pen state inside the game, the touch controller and the screen are never touched
  (headless `touch=None` throughout). Calling `0x0203bd48` directly was not tried (its sound call stalls the game when made between frames in ST).
- Verified headless on a copy of the user's save (Mercay, shop NPC): cursor sent to the top of the screen with the right stick, A on "Welcome, shopper! ..." -> `keys=0x1 touch=None`, the shop opens (without A it
  stays); Menu -> Save -> "Save your progress?": A on the focused Yes -> `activate=0x21b24e8 touch=None keys=0x0`, "Saving..."; B -> `activate=0x21b24d8` (No), the prompt closes without saving.

## Phantom Hourglass menus, shops and the in-game pen (no pen on the controller)
- **Widgets** (menu bar 0x020e893c, choice rows 0x020e8958, map / chart / collection back arrows and Memo / Erase): every widget hotspot has `id = widget address`; the pad activates it with the same
  pen-state replay at the widget's own update (`hotspots.rs`, 4 steps through the DTCM touch state `0x027e0d78`). The menu bar slides over the live 3D world, so its hotspots are `modal`
  (`Hotspot::modal`): the mapper treats the screen as a menu (stick = focus, A / B = confirm / back) while one is alive. Verified headless: Y opens the bar, stick right moves the focus, A on Collection / Sea chart / Map
  gives `activate=<widget> touch=None`, B on the map's back arrow closes it.
- **Everything else** (item / collection slots, shop items and Buy / Quit, sea chart cells, 3D taps on NPCs and objects, drawing) is read by the game from its touch sample. `PenFn` (`WindowOpts::pen` /
  `HeadlessOpts::pen`, PH `crates/runtime/src/pen.rs`): the game polls the controller into a stack sample `{x, y, touching, flags}` and hands it to `0x0207ad30(state, sample, ..)`; the runtime overwrites that sample
  (`EntryWrite` on `r1`, flags 0 = fresh) with the pad's pen position, so the pad's cursor / click / drag gestures are drawn **inside the game**; the touch controller and the screen are never touched
  (the mapper's `touch` output only feeds `PenFn`; the real mouse still goes through the controller). Verified: shop (cursor on the bombs, A -> "So that's 10 bombs, yes?", cursor on Buy, A -> purchase answer),
  item screen B (`PadProfile::back_tap` = the bottom-left back arrow, custom code without hotspots), Y opening the menu bar.
- **Message probe**: PH's text window update `0x02038efc` also runs for an idle object in the world; the usable signal is `0x02039438` (the box's bounds, asked every frame while a box is drawn). The shop's standing
  prompt ("If there's something you want, tap it!") is the same class but its mode word `+0x15c` has bit 16 clear, so only dialogues count as a message and the shop keeps its cursor / click.
- **Not done**: shop items and buttons, item slots and chart cells have no focus hotspots (cursor + A instead). Probing the shop items' 3D hit test between frames (`0x0202b8e0` via `debug_call9`) to get their rectangles
  breaks talking to the shopkeeper afterwards (the call has side effects), so it was dropped.
