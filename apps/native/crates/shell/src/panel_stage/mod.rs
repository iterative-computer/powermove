//! What a panel drag shows: the panel itself in the hand, and every other
//! panel gliding aside so the place it would take stands open.
//!
//! The panels here are pictures of the window's own, on Core Animation layers
//! in a window over it that no event reaches. The workspace under it is laid
//! out once, on release, so nothing in a panel is drawn while it travels and
//! the motion keeps its pace whatever the app is doing. Every move is a
//! spring added to the ones under way, so a change of mind bends the motion
//! and never restarts it.
use crate::layout::Rect;
use std::time::Duration;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::{Stage, closed_hand, number};
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::{Stage, closed_hand, number};

/// Everything has landed this long after the release.
pub const LANDED: Duration = Duration::from_millis(380);
/// Cross-fades: a panel's new picture, the stage leaving.
pub const FADE: f64 = 0.16;

/// How a panel stands while the drag shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Plain,
    /// Not a picture: the live panel shows through (its tabs make room).
    Live,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// A tab of its stack that stays put.
    pub key: String,
    pub rect: Rect,
    pub look: Look,
}
/// The workspace a drag shows now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub cards: Vec<Card>,
    /// The place the panel in the hand would take.
    pub place: Option<Rect>,
    /// The panel it opens in, by one of its tabs.
    pub over: Option<String>,
    /// It has taken it, and is on its way there.
    pub taken: bool,
}
/// A panel as it stands when it is picked up.
pub struct Home {
    pub key: String,
    pub rect: Rect,
    pub viewer: bool,
    /// The strip it is torn from, and its title as its own tab.
    pub tab: Option<Tab>,
    /// The tabs a torn one leaves.
    pub tear: Option<Tear>,
}
/// A strip a tab was torn from, and the tabs that stay in it.
pub struct Tear {
    pub strip: Rect,
    pub ground: u32,
    pub tabs: Vec<Staying>,
}
/// A tab that stays: where the picture shows it, and its left edge now and
/// once the strip has closed up.
pub struct Staying {
    pub pictured: Rect,
    pub from: f32,
    pub to: f32,
}
pub struct Tab {
    pub strip: Rect,
    pub title: String,
    pub width: f32,
    pub size: f32,
    pub radius: f32,
    pub ground: u32,
    pub ink: u32,
}
/// Where a drag left the workspace.
pub struct Landing {
    /// The panel let go, and all that were in the hand.
    pub id: String,
    pub moving: Vec<String>,
    /// It was let go in a strip, as a tab.
    pub strip: bool,
    /// It joined a stack, from its strip or from over it.
    pub joins: bool,
}
