//! Where Link is on the touch screen, supplied by the game (the RAM layout lives in the game repository):
//! the pad's spin attack draws its circle around him, and the game only recognises the stroke when the
//! circle encloses Link's own (camera projected) position, which is not the screen centre in rooms with a
//! fixed camera or at the edge of a map.

/// Screen position of Link in bottom-screen pixels (0..=255 x 0..=191), `None` when unknown (no 3D
/// world on the touch screen, Link not loaded). Called once per emulated frame, after `run_frame`.
pub type LinkProvider = Box<dyn FnMut(&nds::Nds) -> Option<(u8, u8)>>;
