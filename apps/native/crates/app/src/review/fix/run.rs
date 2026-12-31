//! One note's run, off the main thread: what the agent is given, the draft it
//! works in, and what is left when it ends. Nothing of it reaches the project.
use super::{
    apart::{CLOSED, Draft, Made},
    words::{self, About, Then},
};
use crate::{review::flip::moment, versions::{State, Versions, Want}};
use pm_builtins::agent_held;
use pm_cloud_client::wire::reviews::{ReviewNote, ReviewVideo};
use pm_kernel::{KernelHandle, project_changes};
use pm_protocol::common::TICKS_PER_SECOND;
use std::{
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

/// An agent that says nothing for this long won't any more.
const SILENT: Duration = Duration::from_secs(600);
/// Of what changed since the video was sent, the lines a run is told.
const LINES: usize = 40;

/// What a run starts with.
pub struct Given {
    pub id: String,
    /// All it can reach.
    pub draft: String,
    pub prompt: String,
    pub picture: Option<Vec<u8>>,
    /// Where it looks first, in seconds.
    pub time: f64,
}
pub enum Heard {
    Nothing,
    /// It works.
    Something,
    Ended(Result<String, String>),
}
/// A run under way; it ends when this goes.
pub trait Running {
    fn hear(&self) -> Heard;
    fn stop(&self);
}
/// Starts an agent.
pub type Starts = Arc<dyn Fn(&Given) -> Result<Box<dyn Running>, String> + Send + Sync>;

pub fn starts(starter: agent_held::Starter) -> Starts {
    Arc::new(move |given| {
        let run = starter.start(&given.id, &given.draft, &given.prompt, given.picture.as_slice(), given.time)?;
        Ok(Box::new(run) as Box<dyn Running>)
    })
}
impl Running for agent_held::Run {
    fn hear(&self) -> Heard {
        let mut heard = Heard::Nothing;
        let ended = self.ended(|_| heard = Heard::Something);
        ended.map_or(heard, Heard::Ended)
    }
    fn stop(&self) {
        agent_held::Run::stop(self);
    }
}

pub struct Job {
    pub kernel: KernelHandle,
    /// The open project's session.
    pub project: String,
    /// `None` for a project that keeps none.
    pub versions: Option<Versions>,
    pub starts: Starts,
    pub note: ReviewNote,
    pub video: ReviewVideo,
    /// The frame it was written on, as this Mac or the cloud has it.
    pub picture: Option<Vec<u8>>,
}
#[derive(Debug)]
pub enum End {
    Nothing { says: String, at: Option<f64> },
    Ready { says: String, changes: Vec<String>, at: Option<f64>, made: Made },
}

impl Job {
    /// `Ok(None)` when it was stopped.
    pub fn work(self, stop: &AtomicBool) -> Result<Option<End>, String> {
        let stopped = || stop.load(Ordering::Relaxed);
        let document = self.kernel.published(&self.project).ok_or(CLOSED)?.snapshot.doc_id;
        let draft = Draft::open(&self.kernel, &self.project)?;
        let given = self.given(&draft, &stopped)?;
        if stopped() {
            return Ok(None);
        }
        let run = (self.starts)(&given)?;
        let mut heard = Instant::now();
        let says = loop {
            if stopped() {
                run.stop();
                return Ok(None);
            }
            if self.kernel.published(&self.project).is_none_or(|now| now.snapshot.doc_id != document) {
                return Err(CLOSED.into());
            }
            match run.hear() {
                Heard::Ended(says) => break says?,
                Heard::Something => heard = Instant::now(),
                Heard::Nothing if heard.elapsed() > SILENT => return Err("The agent stopped answering.".into()),
                Heard::Nothing => std::thread::sleep(Duration::from_millis(30)),
            }
        };
        let made = draft.made()?;
        drop(run);
        self.end(&says, made).map(Some)
    }
    fn range(&self) -> [f64; 2] {
        [self.video.range.start, self.video.range.end].map(|at| at as f64 / TICKS_PER_SECOND as f64)
    }
    fn moment(&self) -> Option<f64> {
        self.note.frame.map(|frame| moment(&self.video, frame))
    }
    fn given(&self, draft: &Draft, stopped: &(dyn Fn() -> bool + Sync)) -> Result<Given, String> {
        let (moment, range) = (self.moment(), self.range());
        // Only versions this Mac has can be read.
        let sent = self.video.commit.zip(self.versions.as_ref());
        let sent = sent.map(|(commit, versions)| (State::Version(commit.0), versions));
        let was = sent.as_ref().and_then(|(state, versions)| versions.files(state).ok());
        let then = match &was {
            None => Then::Away,
            Some(was) => {
                let mut was = (**was).clone();
                was.retain(|path, _| !path.starts_with("comments/") && !path.ends_with(".lock"));
                let since = project_changes::between(&was, draft.base()).map_err(|e| e.to_string())?;
                Then::Here {
                    layers: moment.map_or(serde_json::Value::Null, |at| words::layers_at(&was, &self.video.comp, at)),
                    since: project_changes::lines(&since, LINES),
                }
            }
        };
        let drawn = |at: f64| {
            let (state, versions) = sent.as_ref().filter(|_| was.is_some())?;
            let want = Want { state: state.clone(), composition: Some(self.video.comp.clone()), time: at, longest: words::LONGEST };
            Some(versions.frame(&want, stopped).ok()?.png.to_vec())
        };
        let picture = moment.and_then(|at| self.picture.clone().or_else(|| drawn(at)));
        let picture = picture.and_then(|picture| words::drawn(&picture, &self.note.ink).ok());
        let about = About {
            note: &self.note,
            number: self.video.number,
            comp: &self.video.comp,
            moment,
            range,
            picture: picture.is_some(),
            then,
        };
        Ok(Given {
            id: pm_kernel::new_id("fix-run"),
            draft: draft.id.clone(),
            prompt: words::prompt(&about),
            picture,
            time: moment.unwrap_or(range[0]),
        })
    }
    fn end(&self, text: &str, made: Option<Made>) -> Result<End, String> {
        let (says, look) = words::ending(text);
        let Some(made) = made else {
            let says = if says.is_empty() { "It changed nothing and didn’t say why.".into() } else { says };
            return Ok(End::Nothing { says, at: look.or(self.moment()) });
        };
        let changes = made.changes()?;
        let places = changes.iter().filter_map(|change| change.place.as_ref());
        let place = places.filter(|place| place.composition == self.video.comp).map(|place| place.at).next();
        Ok(End::Ready {
            says: if says.is_empty() { "It made a change.".into() } else { says },
            at: place.or(look).or(self.moment()),
            changes: made.unseen(&changes, &self.video.comp, self.range()),
            made,
        })
    }
}
