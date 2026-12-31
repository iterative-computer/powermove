//! The client's side of the editor: the viewer plays the very video they
//! watched, and the timeline shows the edit it was made from. It is for
//! looking. The editor's own edit stands as they left it, and nothing here
//! writes to it: no undo step, no save, no other selection or playhead.
use gpui::Context;
use pm_cloud_client::wire::{Uuid, reviews::{Review, ReviewVideo}};
use crate::session::Controller;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    Loading,
    There,
    /// Its bytes were removed: only the notes' pictures are left.
    Gone,
    /// Not on this Mac, and the cloud is out of reach.
    Away,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Flip {
    pub review: Uuid,
    pub video: Uuid,
    pub picture: Picture,
    /// This Mac has the edit the video was made from. Without it the timeline
    /// is the video's length and nothing in it.
    pub edit: bool,
    /// The frame of the video that shows.
    pub frame: u32,
    pub plays: bool,
}
pub fn state(_controller: &Controller) -> Option<Flip> {
    None
}
/// Turns to the client's side, at `frame`. From another video it goes there.
pub fn enter(_controller: &mut Controller, _review: &Review, _video: &ReviewVideo, _frame: Option<u32>, _cx: &mut Context<Controller>) {}
pub fn go(_controller: &mut Controller, _frame: u32, _cx: &mut Context<Controller>) {}
/// Back to the editor's own edit, just as it was left.
pub fn leave(_controller: &mut Controller, _cx: &mut Context<Controller>) {}
/// Where a frame of `video` is in the composition, in seconds.
pub fn moment(video: &ReviewVideo, frame: u32) -> f64 {
    video.range.start as f64 / pm_protocol::common::TICKS_PER_SECOND as f64 + video.film.frame_rate.seconds(frame)
}
