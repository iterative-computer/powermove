//! Sends the edit as it is to a client: draws it once, on this Mac, and brings
//! it to their link. It goes on where it was after a quit.
use gpui::{App, Context, Window};
use pm_cloud_client::wire::Uuid;
use crate::session::Controller;

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Waits,
    /// How much is drawn, 0 to 1.
    Draws(f32),
    Sends { sent: u64, of: u64 },
    /// The cloud looks at the file.
    Checks,
    /// Why it stopped. It can be tried again.
    Stopped(String),
}
/// A video on its way.
#[derive(Clone, Debug, PartialEq)]
pub struct Sending {
    pub review: Uuid,
    pub video: Uuid,
    pub number: u32,
    pub client: String,
    pub stage: Stage,
}
pub fn under_way(_document: &str, _cx: &App) -> Vec<Sending> {
    vec![]
}
/// The export sheet, set to a review link: to `review`, or to choose.
pub fn open(_controller: &mut Controller, _review: Option<Uuid>, _window: &mut Window, _cx: &mut Context<Controller>) {}
