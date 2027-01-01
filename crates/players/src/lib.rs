//! Finds out what is playing, from Spotifast's command line and from Windows media sessions.

pub mod smtc;
pub mod source;
pub mod spin;
pub mod spotifast;
pub mod track;

pub use source::{Choice, Command, Event, PlayerSource, Players, Reading, SourceId, select};
pub use track::{Art, PlayState, Snapshot, Track};
