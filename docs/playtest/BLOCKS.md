# Push/pull block arrows (PH) - analysis status

The arrows are not menu widgets (only the HUD widget 021dbc8c is alive in the hotspot log). Static analysis of the ARM9 binary:
- `0x0202b87c` (pen test used by actors) calls the hit test `0x0202b8e0(r0 = world position vector (x,y,z 20.12), r1 = radius, r2/r3 = pen x/y)`
  only while the pen is down (struct 0x027e0d78: +0xc down, +0x10/+0x14 pen) or on the release edge (+0x34 bit 1, +0x1c/+0x20). It projects the
  vector with the gameplay camera (same as `link.rs`) and compares with the pen; so a tap on a 3D object is a world point + radius, not a rectangle.
- `0x020c2fa4` is the generic "actor touched" method (position = actor+0x48, vertical offset = actor+0x88, radius 8); `0x02085100` is
  "pick the tappable actor under the pen": it walks the actor grid (cells via virtual call `grid+4 -> vtable+0x78`), keeps actors with
  `actor+4 & 4`, position = actor+0x18/+0x1c/+0x20 (+ vtable slot 0x60), radius = vtable slot 0x5c, and tests them with `0x0202b8cc`.
  Both only run while the pen interacts, so the arrow positions are NOT visible passively from calls.
- The arrows' world positions/radii are therefore only observable (a) when the pen taps near them (hit tests), or (b) from the OBJ sprites.

Debug aid: run the windowed game with `NDS_ARROW_DEBUG=1`; stderr then shows every 3D pen hit test (`vec@addr=(x,y,z) radius pen lr`) and, every
30 frames when it changed, the on-screen OBJ sprites of the touch screen engine. Stand next to the block with the arrows visible, tap an arrow,
and send the log: the sprites give the arrow rectangles/direction (tile, flips), the hit test gives world position + radius + caller (the block's push code).

NOT DONE: arrow hotspots with direction and the stick -> arrow tap mapping (needs the arrow geometry above; I could not reach a block room
headless: the Mountain Passage key door could not be opened, see ph_mountain_driver/README.md).
