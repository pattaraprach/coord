//! Pure rules shared by Coord intake operations.
mod coverage;
mod passages;
pub use coverage::{Gap, gaps_for};
pub use passages::{ByteRange, match_passages, unresolved_segments};
