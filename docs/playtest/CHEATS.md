
## Headless debug helpers (nds-run --headless, env-gated, no cost in core hot paths)
- `NDS_POKE="frame:addr:value[:bytes],..."` writes guest memory (ARM9 view, bytes 1/2/4, default 4) before running that frame.
- `NDS_PEEK="frame:addr:len,..."` prints guest memory as hex to stderr before that frame.
- `NDS_INTERACTIVE=1` reads commands from stdin so a live machine can be played step by step:
  `run N keys_hex [x y]`, `shot PATH.png`, `poke ADDR VAL [BYTES]`, `peek ADDR LEN`, `save PATH`, `quit` (each answers `ok`/hex).
  Drive it from Python (subprocess, text pipes); touch coordinates are bottom-screen pixels.
- Interactive extras (cont.): `dump PATH` writes both engines' regs, OAM and the last 3D frame's polygon list; `spu` prints SOUNDCNT/BIAS and every active channel on one line (`;`-separated); `--wav FILE` is honoured in interactive mode (written on `quit`), so a whole session can be recorded and checked for DC/clipping.
- `dump PATH` (interactive) / `NDS_DUMP="frame:path,..."` (batch) writes a text dump: both 2D engines (DISPCNT decoded, BLDCNT, BG regs, every on-screen OAM entry) and the polygon list of the last swapped 3D frame (DISP3DCNT, clear/fog regs, per polygon: attr alpha/id/mode/cull, TEXIMAGE_PARAM fmt/size/addr, PLTT_BASE, post-clip screen vertices with z and w) plus how many polygons were submitted and dropped (overflow / far plane / clipped away / culled). `polytex IDX PATH.ppm` decodes the texture of polygon IDX of that list (alpha pre-multiplied on black). The 3D frame is only kept when one of these is enabled (interactive mode always enables it), so normal runs pay nothing.
- `NDS_NOCACHE=1` disables the ARM9 cache timing model (flat main-RAM costs) for timing comparisons.

## Spirit Tracks notes
- Input scripts are timing-sensitive: changing the CPU timing model changes which story beat a fixed frame lands on.
- Choice bubbles: tap the bubble centre (screenshot y - 192 = touch y), e.g. (204,108) for the lower answer.
- Train: gear lever on the right of the bottom screen, drag handle (243,93) -> (243,140) to start moving; whistle rope at top right; Down key swaps screens.
- Interactive extras: `regs` prints ARM9/ARM7 pc/cpsr/halted/crashed; `snap NAME` / `restore NAME` fork-based in-memory snapshots (FIFO in /tmp/nds_snap_NAME; restore replies `ok snap NAME`, frame counter included). Use them to avoid replaying ~8000 boot frames.
- `watch ADDR LEN` logs every ARM9/ARM7 interpreter store into the range (cap 20000); `watchlog` prints `cpu:pc:addr:value:size:cycles;...` and clears; `unwatch`. pc is the interpreter r15 (insn+4 Thumb / +8 ARM). `callfn ADDR [r0..r3]` runs a guest function on the ARM9 interpreter until return (debug; crashed on the course-change handler, so prefer patching data).
- Input values for `run` are decimal unless 0x-prefixed (`run 10 0x10` = Right; plain `10` = B+Start, which opens the pause menu).

## Spirit Tracks RAM notes (USA, found while playing)
- Course table: pointer array at 0x22616e0 (index -> entry, name string at entry start): 8 t_tutorial (exam train), 25 d_forest, 47 f_first (Aboda), 19 d_main.
- Course state struct at 0x2261640: word0 = current course index; word at +0x14 = copy used as "next" (+0xa map, +0xb/+0xd flags set on a door exit). Poking the next course alone does NOT warp; the real request goes through code/flags not yet identified.
- Poking the t_tutorial entry name to "d_forest" before the train starts hangs the load (white screen): names select per-type file sets, so only same-type courses can be swapped.
- Aboda route (touch only, D-pad Down swaps screens): house exit mat at bottom; walk cobbles east then north; go to the stairs' middle cobbles (not the rail side) to trigger "You're late!"; tap the conductor, answer Yeah / Yes; train exam: lever up (243,93->55); at the fork neither right nor left switch avoided "Wrong wrong wrong!" collisions (rival train) - not solved.

## Forest Temple warp (Spirit Tracks USA) - works
Walking through a door runs the game's own loader with the destination record embedded in the door actor ({course u32 index, ..., map u8 at +0xa}). In Link's house (after docs/playtest/st_driver/replay_house.py) the exit door's record lives at 0x2366480 and 0x2392060: `poke 0x2366480 25` / `poke 0x2392060 25` (25 = d_forest) then hold touch (128,185) ~260 frames. Forest Temple floor 2 loads, Link is controllable (stairs, floors, Malice drains hearts). See st_driver/forest_warp.py. Addresses are per-run heap addresses (verified deterministic with the replay).
The course-change setter is Thumb code at 0x2070d14 (writes the `next` copy at 0x2261654 from the record at [[0x2261640+0x58]+0x78]).

## Phantom Hourglass notes (USA)
- Driver: `docs/playtest/ph_driver.py` (python class over NDS_INTERACTIVE; keep one process alive so `snap`/`restore` work). Route: ph_route.txt.
- Taps: a single tap right after a restore/previous tap is sometimes ignored by the game (first Adventure tap, first sea-chart tap); repeating the tap works. Touch state is visible for the whole press in the emulation (EXTKEYIN pen bit + ADC), so this looks like game-side debouncing, not an emulation bug.
- Dialogue boxes advance with a tap on the text box; taps elsewhere WALK Link (touch-walk). "Not that way, NDS!" = invisible story boundary (Ciela), not a bug. Earthquake text boxes trigger by position/time while the bridge is broken.
- Barrel blocking the Mercay cave: stand below the barrel, tap it to lift, tap the ground to throw/smash, walk north into the cave.
- RAM: the save file is mirrored in RAM at 0x20e9db8 + file offset (e.g. position triple at 0xd04 -> 0x20eaabc, area word at 0xcec -> 0x20eaaa4). Current location record at 0x21b2e20 (u32 area, u32 room, 0, -2 ...): area 0xb = Mercay, room 0 = Oshus' house, 0xb = outside, 0xc = cave. Area-table pointer array at 0x21b2f9c (names isle_*, dngn_*, boss_*, debug maps seatest/roomtest/eventtest...).
- Editing the RAM save mirror right after the file-select tap makes the game fall back to the harbour dock (Linebeck "set sail?") or the open sea; sea sailing works: Route button -> drag from the boat icon -> GO. Direct warp to a dungeon was not achieved (save checksum at 0x13fe/0x27fe is not a plain sum/CRC16).

## Phantom Hourglass warp recipe (works)
- Exit table in RAM (inside Oshus' house, before stepping on the door): entries of 0x18 bytes at 0x225dde0.. each = {u32 area, u32 room, u32 ?, i32 dir(-2), ...}; the house door entry is at 0x225ddf8 = {0xb, 0xb, 0, -2}, the cave mouth is {0xb, 0xc}. The transition code (thumb, ~0x207b4fc / 0x2101240) copies the record into the live location record at 0x21b2e20 (found with `watch 0x21b2e20 16` during one door transition).
- Overwrite the door record, then walk through the door: `poke 0x225ddf8 AREA; poke 0x225ddfc ROOM`. AREA = name-table index + 10 (table at 0x21b2f9c, strings isle_*, dngn_*, boss_*): 0xb Mercay; 11..27 isles/sea/fishing; 28 Temple of Fire; 33 Temple of Wisdom; 37 = dngn_main (Temple of the Ocean King, starts with the "...Hey!" intro and Linebeck behind spikes; the room number is ignored by the intro script); 38 = dngn_main_f (entry hall with skull keese); 39 = dngn_first (cave with locked door); 42..47 bosses (Cyclok, Eox...). Scanning 0..47 with room 0 loads a different, correctly rendered scene for each.
- Story gate: Ciela's "Not that way / Let's talk to my grandpa first" at the Mercay cave is NOT a missing-flag bug: it clears after the broken-bridge woman's dialogue (save byte 0xcd8 2->3), not after Oshus (0xcc4 1->3).
- A dialogue choice's first tap (e.g. "Sure") is often ignored; a second tap works. Plain 2-frame taps on UI buttons (Menu) always register, so touch input itself is fine.

## Spirit Tracks: any course via the house door (works)
The same door-record poke as for d_forest accepts every course index of the table at 0x22616e0 (hold touch (128,185) ~900 frames after `poke 0x2366480 IDX 4` / `poke 0x2392060 IDX 4` from `snap house`): 26 d_snow, 27 d_water, 28 d_flame, 29 d_sand, 19 d_main, 30 b_forest (Stagnox), 40/41 Hyrule castle town, 9/15 train overworld areas, 47 Aboda. In dungeons Menu (225,182) -> Save (28,174) -> Yes (205,108) saves through the game's own code ("Save complete." after ~400 frames); `save PATH` then dumps the .sav, which survives a reboot (file 2 shows up in Select File).
Audio: record with `--wav`; the reverb capture units (SOUNDCAPxCNT) are paced by channel 1/3's timer and record the mix without channels 1/3 (see spu tests), otherwise the Forest Temple reverb latched a +-26000 DC offset.
Microphone: SPI touchscreen channel 6 (AUX) returns the silent mid-scale 0x800.

## Phantom Hourglass: Link hidden after falling in the river (not an emulation bug)
- From the Mercay river (area 0xb room 0xb) walk off the east bank into the water with the stylus held: Link takes half a heart, a splash plays, Link vanishes ~84 frames after the fall and reappears (poof) at ~120 frames *only if the stylus is down outside the central dead zone at that time*. With the stylus released at the fall, the 3D list simply contains no Link polygons (`dump` shows the game submits ~190 fewer polygons, Link actor not drawn), Ciela, the woman NPC, the top-map marker and the Menu button stay. A touch near the left/right screen edge (x<=~30 or >=~225, y 50..170) revives him later at any time; centre touches, D-pad and buttons do not. The game logic runs normally (ARM9 and ARM7 both idle/halting, 30 Hz logic frames), the touch struct at 0x21ba368.. changes exactly as for a normal walk, so this is the game's own post-fall state machine waiting for a stylus drag, not missing hardware behaviour.
- Reproduce: river.sav + /tmp/ph/s3.txt to frame 16300, then touch (128,10) x120, (20,40) x60, (250,150) x100 (frames), release.

## Phantom Hourglass: Temple of the Ocean King (stage 0x25 = area 37)
- The warp (door records at 0x225ddf8.. poked to area 37) lands on room 9 ("B9") whatever room is written; walking onto the up stairs goes to B8 where a Phantom guards the arrival stairs and after ~26 frames of the arrival iris the game takes the stairs back down (iris out, back to B9). Link's input is ignored during that time. This repeats forever. Without the hourglass item the sand timer variables are unset, so this is probably the game's timeout/ejection path (not verified: item/sand RAM addresses of the Archipelago client do NOT match this ROM's RAM layout).
- Area 38 (dngn_main_f) from the same save hangs: the ARM9 spins in a chunk-table loop at 0x2101a5c-0x2101b28 with a NULL model pointer ([sp]=0) - the resource for that area was not loaded (not investigated further).
- Door record layout (0x18 bytes): u32 area, u32 room, u32 0, i32 -2, s16 at +0x10, bytes +0x12..+0x15 (+0x14 = door id); poke area/room only, keeping the rest.
