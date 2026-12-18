# Walking Link without the stylus (PH / ST, USA)

The retail games move Link only by pen: the player controller turns the touch position into a target direction and
speed. The pad mapper must never fake that pen (gestures need a pen-up state), so walking goes through DS keys, which
only the community **D-Pad patched** dumps understand. Config: `config/rom.sha1` accepts both dumps (`original`, `dpad`);
the variant `dpad` makes `PadProfile::walk_keys` true (left stick -> D-pad keys, see gamepad.rs).

| Game | Dump | SHA-1 |
|---|---|---|
| PH | original (variant `original`) | 4c8f52dd719918bbcd46e73a8bae8628139c1b85 |
| PH | `..._USA_DPAD-Patch.nds` (variant `dpad`) | 7e0d26d143992f1eee182b24f1abb9e7f038eacf |
| ST | original (variant `original`) | b020c929e76c4dbfee0554fd2003d69815d13abf |
| ST | `..._USA-D-Pad-Patched.nds` (variant `dpad`) | e9686a3c8ac52babd7d955c9e2ed2dc86e576969 |

Select the dump in the game repo's `config/local.toml` (`rom = "..."`) or one-off with `NDS_ROM=/path/x.nds`.

## What the patch changes (decompressed ARM9 + overlays diffed against the originals; the layout does not move)
Both patches only add ~650 bytes of code in the padding between the ARM9 code and its autoload block (PH `0x02058608..0x02058894`,
ST `0x02044b00..0x02044d78`) and redirect a handful of `bl`/compare sites to it (PH: ARM9 2, ov0 5, ov9 3, ov14 1;
ST: ov0 2, ov17 4, ov24 3, ov93 1). Everything else (ARM7, all other overlays, every address of the original layout) is
byte-identical, so the hotspot readers and all other addresses documented here work unchanged on the patched dumps.

Input source: the game's processed key object. PH: DTCM `0x027e05f8` = `{u16 held, u16 pressed(edge), u16 released}` (hardware
bit layout: A=1 B=2 Select=4 Start=8 Right=0x10 Left=0x20 Up=0x40 Down=0x80 R/L=0x100/0x200 X=0x400 Y=0x800; verified live).
ST: `[0x0204a0f0]+0xdec` = input object, `+0x120` held, `+0x122` pressed.

- **Walking = game-level injection, no pen.** Patched call in the Link controller (PH `0x020b79b0`, ST ov17 `0x020be550`):
  after the normal touch update the cave code looks at `held & 0xf0`; if it is one of the 8 direction combinations (table of
  `{keys, angle}` pairs: down=0, right=0x4000, up=0x8000, left=0xc000, diagonals between) and **Select is not held** it writes into
  the Link actor: speed word (PH `+0x58`, ST `+0x3c`) = `0x5f0000` (or `0x60000` with **Y** held: a very slow creep, measured ~6 % of
  the normal speed), target angle (PH `+0x6a`, ST `+0x44/+0x46`) = table angle + camera yaw (so Up is screen-up), and clears the
  touch-walk fields. Binary speed, 4 + 4 diagonal directions, no analog.
- **A** (no D-pad held): fakes a software touch (writes the game's touch struct, not the hardware) ~30 px in front of Link, i.e. "tap in front
  of Link" (talk / read / open / lift / throw). **B**: roll (`2`; `3` with a direction held) written into the controller's tap-state word.
  A + direction sets an extra flag (ST `+0x4c |= 2`; PH patched return value 1) [INFERENCE: dash / attack-while-walking].
  The pad never forwards DS A/B, so these are only reachable by feeding the keys (`pad N 0x1 ...` uses KEY bits in the 2nd argument).
- **Menus**: sites that originally read D-pad/B/Y/Select edges (PH ov9 sea chart/item screens `0x0211b130/0x0211b214/0x0211b2b0`, ov14 `0x02144148`;
  ST ov24 `0x020c5980/a04/b18`, ov93 `0x0217600c`) now require **Select held + the key**, so D-pad walking does not also drive those menus.
  PH ARM9 `0x0203a474` makes A/B count like a touch on the title "Touch the screen!"; `0x0202adec` forces a branch (skips a call).
- Stylus stays fully functional: slashes, circles, taps, the Menu button; the key walk wins over a pen-walk only for the movement words.

## Verified headless (patched dumps, interpreter and `lifted` with a reduced block set)
- PH: file select -> Adventure -> Mercay beach; `run N 0x40/0x10/0x80/0x50` walks Link up/right/down/diagonal (PNG + map marker moved).
- ST: house -> `poke 0x2366480/0x2392060 25` -> hold Down (0x80) walks out of the door into the Forest Temple (`Floor 2`), all 8 directions in the house.
- Pad: with the stick held (`pad 40 0 0 1.0`) the pen stays up (`touch=None`); `lb` (spin) and `y` (Menu) then draw
  complete strokes starting from pen-up while the D-pad key stays down: PH touch struct `0x027e0d84` (`{down, y, x}`) shows the full 24-point
  circle sampled every other frame while `0x027e05f8` held = 0x40; ST: `y` opened the Menu bar while Link kept walking.
- Hotspot providers work unchanged on both patched dumps (PH file select, mode select, Menu bar; ST HUD and menu bar).
- `lifted` (reduced build, `NDS_LIFT_MAX_BLOCKS=3000`, lifted from the patched dump): PH framebuffer hash after 4000 boot frames equals the
  interpreter's on both the patched and the original ROM (pages whose hash differs run on the interpreter). ST boots the intro on the patched
  dump with lifted and interpreter alike (the frame hashes at 4000 differ: cutscene timing, not compared further).

## Not covered by the patch
No analog speed (binary walk), no key for sword strokes (pen only). Items: the pad's RT / RB draw the pen inside the game (ITEMS.md), nothing needs the controller.

## Original dumps
No walking without the pen (the pad deliberately never fakes it). A game-level injection for the retail ROMs would need a `Bus` hook with
guest-memory write access (the existing `Bus::trace` is read-only) at the same two spots; it was not done because the patched dumps already
provide the mechanism and keep the layout (all addresses) identical.

## Room-name banner (area / room title) must not stop the stick
- Entering a room shows a banner of sprites over the live world (Hyrule Castle cave: `objpx` = 14337 for ~190 frames). `Nds::touch_screen_is_3d` counts >= 11000 px of sprites as a menu
  / dialogue, so the pad mapper switched to cursor mode and no walk keys were pressed (headless `pad 10 0 0 1.0`: `keys=0x40` before the banner, `keys=0x0` with it, Link frozen for the whole banner;
  the pen path was unaffected because it ignores the context).
- `Nds::touch_screen_is_banner` (coverage in 11000..20000 px; dialogue boxes are 25k+) feeds `PadInput::banner`; when the only hotspot is the HUD Menu button and no message box is up the mapper
  keeps the world context. Menus (own widgets), message boxes and dialogue-sized overlays are unchanged. Verified headless after entering the cave: `keys=0x40` throughout and Link's y goes 92 -> 89 -> 88 -> 84
  while `objpx` is still 14337 (before the fix y stayed 94 for 175 frames).
- Follow-up: the HUD Menu button disappears while Link walks under it (bottom-left; hotspot list empty for ~40+ frames, e.g. walking down in the Tunnel to the Tower room, also after a roll that ends there).
  The first banner rule required that button, so under a banner the mapper fell back to cursor mode and the walk keys dropped for ~1 s (27 frames, debounce included). The rule now only needs "no widget other than
  the Menu button, no message box". Headless trace, down-walk under the banner: 47-69 frames with empty hotspots, frames without the Down key 27 before, 0 after (with and without a roll).
