//! What a client's note and the switch to their video say, and what can be
//! pressed there. Who draws them is each system's own: [`crate::note_card`]
//! and [`crate::note_switch`].
use crate::avatar::Person;
use std::path::PathBuf;

/// The client's pen.
pub const PEN: u32 = 0xfa6310;

/// Something was pressed, or the card was moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Back,
    Next,
    Close,
    /// What the client saw.
    Picture,
    /// Before (false) or after.
    Side(bool),
    Tick(usize),
    /// By its place in the foot.
    Button(usize),
    /// Another one of the last button's menu.
    Other(usize),
    Moved(f32, f32),
    /// The hand that moved it let go.
    Placed,
    /// It went, and is on the screen no more.
    Gone,
}
/// What stands before the title.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Lead {
    #[default]
    None,
    Face(Person, Mark),
    /// All is seen to.
    Check,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Done,
    Dismissed,
}
/// The picture somebody wrote on, and what they drew on it in parts of its
/// sides.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub picture: PathBuf,
    /// Width over height.
    pub ratio: f64,
    pub ink: Vec<Vec<[f64; 2]>>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Button {
    pub title: String,
    pub leads: bool,
    /// What stands in its place at other times: it has room for either, so
    /// that nothing beside it moves.
    pub or: &'static str,
    /// What else it can be, in a menu of its own.
    pub others: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Foot {
    /// Somebody is at work on it.
    pub works: Option<String>,
    /// What came of it, and what changed, a line each.
    pub says: String,
    pub changes: Vec<String>,
    /// Which of the two shows, where there is a before and an after.
    pub after: Option<bool>,
    pub buttons: Vec<Button>,
}
/// What stands on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub lead: Lead,
    pub title: String,
    pub detail: String,
    /// Which one it is, and of how many: with the way to the others.
    pub count: Option<(usize, usize)>,
    pub closes: bool,
    pub seen: Option<Seen>,
    pub text: String,
    pub replies: Vec<(Person, String)>,
    pub ticks: Vec<(String, bool)>,
    pub foot: Foot,
}
impl Card {
    /// What is said is the same, whatever is ticked.
    pub(crate) fn said_as(&self, other: &Self) -> bool {
        let texts = |card: &Self| card.ticks.iter().map(|(text, _)| text.clone()).collect::<Vec<_>>();
        (&self.seen, &self.text, &self.replies) == (&other.seen, &other.text, &other.replies) && texts(self) == texts(other)
    }
    /// Its foot is the same, whichever of before and after shows.
    pub(crate) fn stands_as(&self, other: &Self) -> bool {
        let plain = |foot: &Foot| Foot { after: foot.after.map(|_| true), ..foot.clone() };
        plain(&self.foot) == plain(&other.foot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turned {
    /// To the link (true), or back.
    Theirs(bool),
    /// To another video, by its place in the rows.
    To(usize),
}
/// One line of the menu: a link's name over its videos, or a video.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Link(String),
    Video { title: String, open: u32, looked_at: bool },
}
