# Spirit Tracks train controls with the pad: STATUS = NOT DONE (findings only)

Reached the train headless: from `snap house` poke the exit door record to course 9 (`poke 0x2366480 9`, `poke 0x2392060 9`), hold touch (128,185) ~900 frames.
The train drives immediately on rails (the scene starts rolling by itself).

Observed (D-pad patched dump):
- Touch screen = forward 3D view (`touch3d=true`, objpx 4-8k), top screen = map. HUD: Menu widget (the only hotspot, `201,166,255,191`), the whistle
  cord hanging at the top right (~ (240,8), a pen pull makes a ~15k audio burst), the rail-switch arrows (left (107,177), right (147,177)) and an orange
  lever knob in the cab (~ (152,150)). None of them is a widget (hotspot list contains only Menu), they are custom pen handlers.
- Select+Down (0x84) swaps to the map-edit screen (Memo / Erase / back), not a lever screen.
- Train position words (20.12) decrease ~86 per frame along -x at 0x2263bfc/0x2263c08 (camera target copies) and in the car actors (0x22cf25c...);
  the drive code writing them is 0x020780bc (camera) / 0x020ef4cc (cars). A pen drag on the lever knob did not change the speed within 20 frames
  (-1728 vs -1920 per 20 frames is just curve geometry).
- Not found: the throttle / gear variable, the whistle request flag, the switch request. The generic pen tracker at 0x020f490c..0x020f4b40 (object
  at 0x022cf18c: down position +0x3e/+0x40, state +0x38, swipe vector +0x08/+0x0a) is what the HUD gestures read, it is not train specific.
- Next step to finish: watch writes while pulling the cord (audio burst frame) with `watch` restricted to 0x200000-sized windows (the 20000-hit cap
  is hit by the stack), find the whistle flag and its consumer, then inject it with an `EntryWrite` like ACTIVATE.md; same for the lever.
