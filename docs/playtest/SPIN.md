# Spin attack (circle) and Link's screen position (PH / ST, USA)

Findings (PH patched dump, headless, `pad ... lb` and raw touches):
- The sword spin is recognised from a pen circle that closes (about 1 turn, <= ~40 frames; 0.75 turns or 48 frames fail), radius >= ~28 px
  (10-20 px fail), either rotation sense, any start angle.
- The circle must be centred on the position the GAME believes Link has on the touch screen (tolerance ~ +-20 px; a circle of R=36
  centred 32 px away from it does not fire). That position is the projection of Link's world position with the gameplay camera, which is NOT
  the screen centre in rooms with a fixed camera: Oshus' house puts Link at (128,133) / (92,110) while the old fixed centre (128,96) never
  fired (swoosh pixels 0 vs 1709 with the Link-centred circle). On open ground the camera follows Link, so (128,94) was fine there.
  The game's own projection also disagrees with where the model is drawn in that room (drawn ~30 px higher); the recogniser follows the
  projection (a circle around the drawn model fails, around the projected point works).
- Facing / stick direction do not matter for the spin (4 facings tested, spin fired each time).

PH projection (read side-effect free by `crates/runtime/src/link.rs`):
- player struct = word at 0x027e0fd4, Link world position = three 20.12 words at +0x20 (x, y, z);
- camera = object at (word at 0x027e0f64) + 4 or +8 (byte 0x02056ba0[word at 0x027e077c] & 1), 3x4 view matrix of 20.12 words at +0x1c
  (column per input axis, then translation), focal length +0x8c / 32; screen = (128 + f*vx/-vz, 96 - f*vy/-vz). Matches the game's own
  function 0x01ffe468 (callers: pen walk 0x020b7970 etc.) to < 1 px; the Link controller object is 0x021ba368 (+0x58 speed, +0x6a target
  angle, +0x476 facing angle: 0 down, 0x4000 right, 0x8000 up, 0xc000 left).
ST: not done (the same mechanism is expected; `link` is None there, the spin uses the screen centre).
