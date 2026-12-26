//! Several people's pictures as one stack: two of them at most, each over the
//! end of the one before, and after them how many more there are.

/// The most faces it shows.
pub const FACES: usize = 2;
/// How far the next one covers the one before, of its side.
pub const OVERLAP: f64 = 0.15;
/// How many squares `people` stand in: the last may say how many more.
pub fn squares(people: usize) -> usize {
    people.min(FACES + 1)
}
/// How wide the stack of `people` is at `side` points.
pub fn width(people: usize, side: f64) -> f64 {
    side + squares(people).saturating_sub(1) as f64 * side * (1. - OVERLAP)
}
