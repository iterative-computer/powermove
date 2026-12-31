//! What the cloud says of a project's links and their notes, read again when
//! it changes and kept on this Mac, so that it is there offline.
use gpui::App;
use pm_cloud_client::wire::{Uuid, reviews::{Review, ReviewNote}};

/// The links of the project whose own id is `document`, newest first.
pub fn of(_document: &str, _cx: &App) -> Vec<Review> {
    vec![]
}
pub fn notes(_review: &Uuid, _cx: &App) -> Vec<ReviewNote> {
    vec![]
}
/// What a call answered, newer than what was read.
pub fn put(_review: Review, _cx: &mut App) {}
/// Asks the cloud again.
pub fn look(_document: &str, _cx: &mut App) {}
