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
- Keyboard keys: hit test at 0x020b8918 (key records via 0x02018240 / layout id s16 [this+0xc], index range u16 +0x12..+0x14);
  table lookup chain (0x02019558 -> 0x0201c174 ...) not decoded: ST keyboard keys are NOT in the hotspot list.

## Back
`mark_back_corner`: hotspot touching the bottom-left corner (x0<=8, y1>=184).

## Verified (overlays checked against PNGs)
PH: file select (3), file options Copy/Erase/Start/back (5), mode select (5), name entry (tabs, 49 keys, Cancel, OK).
ST: file select (2), file options (5), mode select (5), name entry tabs/Cancel/OK (no keys), in-game HUD Menu (1) and menu bar (5).
Not covered: PH in-game menus/dialogue choices (never reached a controllable state), ST dialogue choices, custom screens (sea chart, items, shops).
