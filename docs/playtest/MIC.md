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

## End-to-end proof through the real path (no poke)
- The `ACOV` actor is the voice call ("Are you just going to leave without calling out? ... say something into the Mic!"): in area 16 (Isle with the lost sign at world (6.4, 1.6, 18.6)) standing in its zone and holding X (blow) makes Link shout, the game shows the "HEY!" box
  and the counter drops to 0 (actor consumed). Level 16129 every frame while held. This is the whole chain: feed -> ARM7 sampling -> ring buffer -> `0x020d863c` -> actor check -> game event. It is NOT the flame class.

## Flames are a different class
- The Isle of Ember door (user's "NDS" file, world ~(8, 2.8, 4.3), two lit pedestal braziers beside a stone door) loads overlay 20; none of the overlays that raise the mic counter is loaded there (only overlay 14 which holds `ACOV`, and no `ACOV` actor
  exists in that room: counter 0, no read of the ring or of the level while X is held for 80 frames in front of the braziers). The text that asks the player to blow out flames ("Blow out the flames to illuminate the path ahead", Spirit of Power) belongs to the temple itself.
- Mic-counter classes by overlay: 14 `ACOV` (voice call), 21 `VSLP`, 25 `1SBC` (area 41, counter 1 at load), 28 (blow accumulator: threshold counter, area 19/20/22-26), 31, 10. Areas where the overlay is loaded: 28 in areas 19,20,22,23,25,26; 21 in area 30 and 12(?); 25 in area 41.

## Not verified
- A flame going out. The flame/brazier class has not been identified: reaching it needs the temple rooms, not the cave entrance braziers.
