# Microphone / blow (PH, same engine code in ST)

## Feed (nds-core)
- The ARM7 reads the mic through the SPI touch-screen ADC channel 6 and the game records it into an 8-bit ring (PH `0x020ee800`, 1 KB, `ADC >> 4`, centre 0x80). While the pad's blow
  button is held (`PadOutput::blow` -> `Nds::set_mic_blow` every frame, headless `pad ... x` and `windowed.rs` alike) every conversion returns the full-scale square wave of
  `MIC_BLOW_AMPLITUDE` (8 conversions up, 8 down): continuous, no gaps, no ramp, no timeout; released = flat 0x800 at once.

## What the game does with it
- Per-frame input manager (`0x020d64a0` calls `0x020d863c`): if `obj[0] > 0` (a counter, `obj = 0x020eeccc`) and the recorder flag (`0x020ee7c0+2`) is set, `obj[+2]` = mean square of the last 128 samples about 0x80 (max 16129).
- `obj[0]` is a reference count: the constructors of the blowable actor (tag `ACOV`, ctor `0x0214be64`, vtable `0x02159dcc`, overlay 14) call `0x020d86b8` (+1), their destructors `0x020d86c8` (-1). Other classes with the same pattern live in overlays
  10 (`0x02112cc0`, `0x02114604`), 21 (tag `VSLP`), 25 (tag `1SBC`), 28, 31.
- The actor's check (`0x0214bf74`, vtable slot 46, called by its per-frame update `0x0214c070`) is true only when ALL hold: `actor+0x158 == 0`; the player's life (`[0x027e0f90]+0xa`) > 0; `0x0208367c(world, actor+0x20, 0)` (Link stands inside zone number `actor+0x20` of the room);
  `actor+0x2a == 0` or `0x020c1b9c(actor, 0)`; and the level above 3000. Then the update runs `0x020c1bc0` / `0x020c3120` (set its event flag, remove the actor).
- Measured (headless, no poke of the detector, a natural `ACOV` actor in the room of area word 16 at its entrance, counter 1): X held -> level 16129 on every frame, 0 on release. Old feed: 3546..4877.

## Not verified
- An actual flame going out. The torches by the Isle of Ember door (the user's file "NDS": two lit braziers beside a stone door, a red fire creature after A) are not `ACOV` actors (counter stays 0 beside them: blowing does nothing there by design). The only `ACOV` actor reached
  (area 16, entrance) fails the zone gate until Link stands in its zone, and the cut scene that starts there removes the actor. Whatever flame the user could not blow out must satisfy the gates above; the likely culprit in real play is the zone gate (stand next to the flame), not the signal.
