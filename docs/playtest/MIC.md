# Microphone / blow (PH, same engine code in ST)

## Feed (nds-core)
- The ARM7 reads the mic through the SPI touch-screen ADC channel 6 and the game records it into an 8-bit ring (PH `0x020ee800`, 1 KB, `ADC >> 4`, centre 0x80). While the pad's blow
  button is held (`PadOutput::blow` -> `Nds::set_mic_blow` every frame, headless `pad ... x` and `windowed.rs` alike) every conversion returns heavily clipped white noise
  (xorshift32, +-4000 clipped to +-0x7F0 around 0x800); released = flat 0x800 at once.
- Why noise: the games do not only take a level. The SDK blow classifier (PH `0x02015740`, run every frame by `0x020d6a44`, result byte at `0x020eec01`, read by Link's blow code `0x020b03b8`: <10 none,
  >=150 full strength) counts rising crossings of the mid level in the 1 KB ring and the spread of their spacing. The former full-scale square wave (period 16) was a perfect level for `0x020d863c` but
  classified as NOT a blow: the byte stayed 0, Link never blew, nothing reacted. Measured with the game's own classifier on a ring poked with candidates: square wave 0; weak or low-passed noise 20..190, flaky;
  clipped white noise 255 in 60 of 60 windows.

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

## Candles at the Temple of Fire door (Isle of Ember): verified with the real path
- The two candles are map objects of overlay 20 (vtable `0x02178d9c`, 0x104 bytes, constructor `0x02174f64` starts the recorder `0x020d6a98` -> counter at `0x020eec00+2`, not `0x020eeccc`), at world (5.5, 2.4, 3.5) and (8.5, 2.4, 3.5)
  in front of the door (Link stands at about (6.3..7.1, 2.8, 3.9)). State at `+8` (1 lit, 2 going out, 3 out), counters `+0x64`/`+0x66`.
- Their update asks `0x020bc4c0(world, candle+0x18)` = blow effect at that point: Link's blow strength (`link+0xc`, from the classifier byte), the blow reach, and Link's FACING (a cone) all go into it; the candle goes out above 0x96.
  So Link must face the candle and be close; the pad does not touch facing (X is only the mic, the stick is free: walk toward a candle to turn, then hold X).
- Before (square wave): volume byte 0, candle state stays 1 forever. After (headless, copy of the NDS save, no pokes except refilling hearts against the fire creatures): facing the right candle `0x020bc4c0` = 0xFD and the state goes 1 -> 2 -> 3 in ~12 frames
  of X (flame gone on screen); after turning to the left candle the same (0xFF), both at state 3, the stone door opens (a fire creature comes out).

## Voice call (`ACOV`, overlay 14, counter `0x020eeccc`)
- Voice-call spots ("say something into the Mic", e.g. area 16): X makes Link shout, the game shows "HEY!". Same feed, level 16129 on the old signal; the new noise gives a mean square of about 10000.

## Not verified
- The flames of the Temple of Fire interior ("Blow out the flames to illuminate the path ahead", classes in other overlays); they use the same feed and classifier.
