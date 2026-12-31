//! What a push sends, a pull or a merge brings, the branches and the history,
//! as the panel for them is told.
use crate::avatar::Person;

/// A drawn frame, a PNG.
#[derive(Clone)]
pub struct Picture(pub std::sync::Arc<Vec<u8>>);
impl Picture {
    /// Width over height, as its header says it.
    pub fn ratio(&self) -> Option<f64> {
        let side = |at: usize| Some(f64::from(u32::from_be_bytes(self.0.get(at..at + 4)?.try_into().ok()?)));
        Some(side(16)? / side(20).filter(|h| *h > 0.)?)
    }
}
impl PartialEq for Picture {
    pub(super) fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Picture({} bytes)", self.0.len())
    }
}
/// A layer in one version as the timeline has it, along the stretch of time
/// both versions are shown on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strip {
    pub name: String,
    /// Its colour in the timeline.
    pub fill: u32,
    /// From where to where it runs, in parts of the stretch; it may go on past
    /// either end.
    pub runs: [f64; 2],
    /// Of a sound: how high it stands, 0 to 1, two columns to a point over what
    /// of it is shown, one after another by side. Empty while it isn't known.
    pub wave: Option<Vec<Vec<f32>>>,
    /// Where the line of its loudness stands, 0 at the foot.
    pub level: Option<f64>,
    pub muted: bool,
    /// Of a video: its frames, from where to where in the stretch.
    pub film: Vec<([f64; 2], Picture)>,
}
/// What a side shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Shown {
    /// It is still drawn.
    #[default]
    Nothing,
    /// A frame.
    Picture(Picture),
    /// The layer in the timeline; `None` where this version doesn't have it.
    Strip(Option<Strip>),
    /// What it is, where no picture shows it.
    Words(String),
    /// Why there is nothing to show.
    Missing(String),
}
/// One side: what it is, and how it looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub caption: String,
    /// What the picture lacks.
    pub note: String,
    pub shown: Shown,
    /// Of two to choose from: whether it is the one kept.
    pub kept: Option<bool>,
}
/// What changed on one layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub icon: String,
    pub name: String,
    pub detail: String,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// Said where there are more people than one.
    pub heading: Option<String>,
    /// Whose it is, that in words, and when they did the last of it.
    pub people: Vec<Person>,
    pub name: String,
    pub when: String,
    /// What all of it comes to: "6 clips, 3 titles".
    pub about: String,
    pub rows: Vec<Row>,
}
/// One of several to look at: a branch, or a version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Said above it: the day a version is of.
    pub heading: Option<String>,
    pub name: String,
    /// Who worked on it last and when.
    pub about: String,
    /// How much of it isn't in Main, or when it was made.
    pub aside: String,
    /// The one this Mac is on.
    pub current: bool,
    pub picture: Option<Picture>,
}
/// What the panel is of, and with that the command it speaks by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Sync,
    Branches,
    History,
}
impl Kind {
    pub(super) fn command(self) -> &'static str {
        match self {
            Self::Sync => "sync.panel",
            Self::Branches => "sync.branches",
            Self::History => "sync.history",
        }
    }
    /// It is a list, and one of them once that is pressed.
    pub(super) fn listed(self) -> bool {
        self != Self::Sync
    }
    /// The way back to that list.
    pub(super) fn all(self) -> &'static str {
        if self == Self::History { "All Versions" } else { "All Branches" }
    }
    /// What writing a name in it does.
    pub(super) fn names(self) -> &'static str {
        if self == Self::History { "Name" } else { "Rename" }
    }
    pub(super) fn said(self) -> &'static str {
        match self {
            Self::Sync => "Versions",
            Self::Branches => "Branches",
            Self::History => "Project History",
        }
    }
}
/// What the sides are pictures of, as it is played over them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Film {
    /// In seconds, as every time here.
    pub length: f64,
    /// Where the playhead stands.
    pub at: f64,
    pub plays: bool,
    /// It is seen itself, and the pictures aren't.
    pub live: bool,
    /// What changed in it, along its time or not.
    pub marks: Vec<Mark>,
    /// The one that is picked.
    pub lit: Option<usize>,
}
/// Where a change is seen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    pub at: f64,
    /// From when to when what changed is there.
    pub runs: [f64; 2],
    pub name: String,
    /// Its colour in the timeline.
    pub fill: u32,
}
/// Which of the two buttons has to wait for a choice, or be held down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Waits {
    #[default]
    No,
    Button,
    Other,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    /// Whose changes they are, and that in words.
    pub people: Vec<Person>,
    pub title: String,
    /// Under it, where there is something to say.
    pub note: String,
    /// One when there is nothing to compare.
    pub sides: Vec<Side>,
    /// Width over height of the composition's frame.
    pub ratio: f64,
    /// `None` where there is nothing to play, or two to choose from.
    pub film: Option<Film>,
    pub groups: Vec<Group>,
    /// The change picked, counted through all groups.
    pub lit: Option<usize>,
    /// What it does about it, and what else can be done.
    pub button: Option<String>,
    pub other: Option<String>,
    /// What that does, in more words.
    pub other_help: String,
    /// Some of it is chosen by its pictures, and one of the two waits for that.
    pub choices: bool,
    pub waits: Waits,
    /// The one that can't be done by accident, and whether it takes the whole
    /// branch away.
    pub held: Waits,
    pub deletes: bool,
    /// What there is to pick from: a list, until one of them is picked.
    pub entries: Vec<Entry>,
    pub at: usize,
    /// The last row of that list, which is no entry.
    pub more: Option<String>,
    /// The entry whose name is being written; one past them is a new one's, in
    /// that last row.
    pub naming: Option<usize>,
    /// It comes from the branch's name, where it was asked for.
    pub of_branch: bool,
    /// The picked entry has a menu of what else can be done with it.
    pub menu: bool,
}
impl Spec {
    pub(super) fn rows(&self) -> usize {
        self.groups.iter().map(|group| group.rows.len()).sum()
    }
    /// The film is what one sees, and none of the pictures.
    pub(super) fn live(&self) -> bool {
        self.film.as_ref().is_some_and(|film| film.live)
    }
    /// It is a clip on its track, both times.
    pub(super) fn timed(&self) -> bool {
        !self.live() && !self.sides.is_empty() && self.sides.iter().all(|side| matches!(side.shown, Shown::Strip(_)))
    }
    /// Whether the picture of `other` is this one's.
    pub(super) fn drawn_as(&self, other: &Self) -> bool {
        self.live() == other.live() && (self.live() || self.sides == other.sides)
    }
    pub(super) fn ratio(&self) -> f64 {
        if self.ratio > 0. { self.ratio.clamp(0.4, 2.4) } else { 16. / 9. }
    }
}
