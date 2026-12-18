# Phantom Hourglass items with the pad (HUD button focus, RT use, RB swap)

Pen-free like everything else in the pad: the pad's pen is the in-game pen (`PenFn`, `crates/runtime/src/pen.rs` of tetra-rapt-recomp), `touch` of the real controller is always `None`.
Code: `crates/runtime/src/item.rs` (driver), `hotspots.rs` (`Hud`), `link.rs` (Link + facing projection) in tetra-rapt-recomp; `ItemCmd` / `ItemFn` / `Hotspot::hud` in nds-frontend.
Headless: `pad N keys lx ly [rt] [rb] [sel] [rs=X,Y]` (`NDS_ITEM_DEBUG=1` prints the sequence steps). Recipe: file NDS -> Adventure (Temple of Fire 1F), then grant the items (CHEATS.md, "PH live inventory"):
`poke 0x21ba604 0xff 1` (bits: 2 boomerang, 3 shovel, 4 bombs, 5 bow, 6 hookshot, 7 bombchu), counts at `0x21ba678..` (u16 each, `0x0909` is enough), equip with `poke 0x21ba4fc 20 2` then `poke 0x21ba4dc 2`
(the first equip; later changes go through the game's bar). Refill hearts with `poke u16 [[0x27e0f90]+0xa] 12` while testing (lava).

## Memory map (USA ROM, item manager `M = [0x027e0fb4]` = 0x021ba4dc in the runs)
| Field | Meaning |
|---|---|
| `M+0` | the ONE equipped item: inventory id, -1 none (2 boomerang, 3 shovel, 4 bombs, 5 bow, 6 hookshot, 7 bombchu, 8 hammer) |
| `M+4` | the previously equipped item (the equip function stores it) |
| `M+0x20` (u16) | state: 2 right after an equip (the manager loads the tool); 20 for the first equip |
| `M+0x200` | mode word: 0 idle, 4 = the tool is out (icon turned into "Put Away") for the boomerang, shovel, hookshot, bombs, bow, bombchu (hammer: tool object not built in a granted-by-poke run) |
| `M+0x128` bit bytes `0x021ba604/5` | owned items (bit per inventory id, `0x21ba605` bit 0 = hammer) |
| player `[0x027e0fd4]+0x20/0x24/0x28` | position (20.12), `+0xa0` u16 facing angle (0 = +z, 0x4000 = +x, 0x8000 = -z, 0xc000 = -x; verified by pressing the four D-pad directions) |

## Does PH have several items in the quick access? No: one equipped item.
- The state is a single word (`M+0`), shown by one HUD icon at the top right of the touch screen; the bottom right "Items" button opens the item bar: one slot per OWNED item (widgets of vtable `0x02158bdc`, item id at `widget+0x18`,
  buttons 22 px wide on a row at y 167..189). Tapping a slot runs the slot handler (`0x0213c6cc`): click sound (`0x020d7784(.., 6)`), the equip function `0x020ae348(M, id)` (`M+4 = M+0; M+0 = id; M+0x20 = 2`), bar object byte `+0x14c = id`, then closes the bar.
  The only "second" item word is `M+4` (the previous one), used by nothing visible. There is no hold-to-swap or multi-slot quick access; the hypothesis (one equipped item, changed from the bar) is what exists.
- The bar order (the game's own, left to right) is not by id: in the test save `2 boomerang, 4 bombs, 5 bow, 7 bombchu, 6 hookshot, 3 shovel`.

## 1. Focus stays on Link (HUD item button)
Cause (headless, boomerang equipped): the game lists the HUD item icon (`(228,0)-(255,28)`, shape 11 user id 2) and, after the bar was used once, the Items button `(201,165)-(255,191)` (shape 3 id 12) as widgets of the SAME class as the menu bar (`0x020e893c`), which
`hotspots.rs` flags `modal` (the menu bar slides over the live world and must take the stick). With only the icon listed `hotspots` printed `228,0,255,28,modal,id=21db94c`: not the Menu button, so `hud_only` was false, the modal widget forced the menu context,
the stick moved a focus on the icon and no D-pad key was pressed. (This is the earlier "Menu button still modal" bug for two more widgets.)
Fix: `Hotspot::hud` (new): a HUD button over the live world; the mapper counts it like the Menu button (`hud_only`), never navigable, never modal. The PH provider marks `(shape, id)` = `(11, 2)` and `(3, 12)` of that class as `hud`; the bar's own buttons (shape 4 / 12, ids 4..11, close arrow `(3, 13)`) stay `modal`.
Verified: boomerang equipped, hotspots `228,0,255,28,id=21db94c` (no `modal`), `pad 20 0 1.0 0.0` -> `keys=0x10 focus=None cursor=None` (up: `0x40`); after opening and closing the bar (Menu + Items + icon listed) still `keys=0x10`.
Tests: `hud_item_buttons_never_take_the_stick`. Not reproduced: the item-get cut scene itself (no way to trigger it headless); the lists above are what the game shows in the equipped state it leaves behind.

## 2. RT = use the equipped item
RT (not in the train / sea context, in the world, not while LT's free pen is down) runs `item::driver`, a sequence of in-game pen samples:
1. tap the HUD icon (the pad finds it from the game's widget, fallback `(241,14)`) unless the mode word already says the tool is out; wait until `M+0x200 != 0` (45 frame limit, then the sequence is abandoned);
2. act from Link's projected screen position `P` (`link.rs`: same camera projection as the whirlwind) along the right stick (`ItemCmd::aim`, dead zone applied), reach = `min + tilt * (max - min)`, a neutral stick uses Link's facing (`+0xa0` projected through the camera, default reach):
   - boomerang (2) and bombchu (7): draw a line `P -> P + dir * reach` (14 frames, reach 28..110 px, neutral 70), pen up = the throw;
   - bombs (4), shovel (3), hookshot (6), hammer (8): a 9 frame tap at `P + dir * reach` (reach 22..96, neutral 42);
   - bow (5): pen held 14 frames at the aim point, then released.
Evidence (headless, user save copy, `touch=None` in every frame; in-game pen state `0x027e0d78`):
- boomerang, neutral stick, Link facing down: pen (241,14) tap, `M+0x200` 0 -> 2 -> 4 (out), pen path (128,99) -> (128,164) in the game's touch state, release; `M+0x200` 4 -> 2 -> 0 (thrown and back); frames show the blue line and the boomerang flying down.
- stick right at 0.6: path ends (197,94) (reach 69); stick up-left full tilt: ends (51,17) (reach 110); pen state agrees.
- bombchu: path (128,87) -> (128,4) with the stick up; the game then goes to its bombchu map view (bottom screen shows the map with the chu; its buttons are modal widgets, so the stick drives their focus: that is the game's own control mode).
- bombs: Link takes the bomb (carried over his head); bow: Link aims; hookshot: the hook line is drawn; shovel: Link digs (frames checked).
Regression checks in the same session: LB whirlwind still draws the 24 point circle around Link (pen samples (139,60) ... ), LT + right stick free pen moves the cursor pen (146,96) -> (255,96), the left stick still gives `keys=0x10` with an item equipped.
Limits: the equipped item's behaviour for taps / aim items other than the boomerang and bombchu was only checked as far as the game accepts the pen (item out, Link's pose, line drawn), not damage / targets; reach constants are guesses tuned on the boomerang. A press during a running sequence (swap, use) is ignored.

## 3. RB = next item, Select + RB = previous (quick swap through the game's own bar)
The equipped word cannot simply be poked: with `M+0 = id; M+4 = old; M+0x20 = 2` (what the equip function does) the HUD item icon changes but the big "Put Away" icon of a tool taken out afterwards still shows the old item
(the bar's selection event, `0x0213c75c` slot 2 call with 3, redraws it; the cause of the stale sprite was not found). So the pad plays the same taps a stylus would, only with the in-game pen and no pause of the game:
1. (a tool still out, e.g. the bow stays aimed after a shot, is put away first with the icon tap);
2. tap the Items button (listed widget else `(228,178)`, mirrored when the Menu button is on the right);
3. wait until the slots are listed and have stood still 3 frames (the bar slides in), pick the next / previous one of the equippable items in BAR order (wrapping; the first / last when the equipped item is not in the bar), tap it for 9 frames;
4. wait until the bar is gone (a close arrow tap after 45 frames otherwise).
The game then runs its own equip: click sound, HUD icons, `M+0` / `M+4` / `M+0x20`. About 50 frames (~0.8 s) with the bar visible on the bottom screen.
Evidence (`touch=None`): six presses `2 -> 4 -> 5 -> 7`, then Select + RB `7 -> 5 -> 4 -> 2 -> 3` (wrap), RB `3 -> 2`; each run logs `bar open: a -> b`, `bar closed, equipped b`. After swapping the tool came out with the right big icon: bombs (carried bomb), bow, hookshot, shovel, bombchu.
Limits: RB / Select + RB do nothing while a menu, a message or LT's pen is active, in the train / sea context (RT / RB are the lever / jump there), or while another item sequence runs; a first equip from "nothing equipped" is not handled (the bar is only reachable with an item). Select and L3 are otherwise unused; the D-pad cannot be used (it walks).
