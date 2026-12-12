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
- Dialogue / prompt choice rows: modal list + focus work (verified), direct activation is NOT finished: rows are listed without id, so A/B use the pen tap fallback. Attempted design (code kept in `activate_choice`, disabled): (class `0x020a248c(this, touch)`; id `0x40000000 | row << 24 | (this - 0x02000000)`): the provider lists the
  rows (last one = `back`) and, while any choice list is alive, ONLY the rows (modal: keyboard keys and widgets under the prompt are dropped, so the
  focus lands on the first row). Activation writes, as the handler is entered, `this+0x174 = row`, `touch+0x20 = 2` (pen released) and `touch+0x14 = {x, y}`
  of the row centre, with the touch addresses relative to the handler's r1 (`EntryWrite::addr_reg`, the touch argument is a per-frame stack copy); the
  handler then stores `this+0x172 = count - row - 1` and calls `0x020a1d8c(this, 1)` itself. (Calling that finish function directly between frames
  froze the game: do not.)
