//! What a run changed, apart from the project: what it started from and what
//! it made of it. It meets the project as that is when somebody looks at it
//! or keeps it, so the editor can go on working meanwhile.
use pm_kernel::{KernelHandle, OpenSource, Published, project_changes::{self, About, Change, Kind, Shows}, project_merge::{self, Choice}};
use pm_model::{Value, shared_tree::{self, Files, encode_name}};
use std::{collections::BTreeMap, sync::Arc, time::{Duration, Instant}};

/// Said when the project closed meanwhile.
pub const CLOSED: &str = "The project was closed.";
/// Said when nothing of what the run did is left to keep.
pub const OVERTAKEN: &str = "You changed the same things meanwhile, and yours stay.";

/// The project worked on beside itself; closed when this goes, with all that
/// was done in it.
pub struct Draft {
    kernel: KernelHandle,
    pub id: String,
    of: Arc<Published>,
    base: Files,
}
impl Draft {
    pub fn open(kernel: &KernelHandle, project: &str) -> Result<Self, String> {
        let id = pm_kernel::new_id("fix");
        let opened = kernel.open(&id, OpenSource::Draft { of: project.into() }).wait().ok_or(CLOSED)?;
        opened.map_err(|e| e.to_string())?;
        // From here on it is closed again, whatever goes wrong.
        let mut draft = Self { kernel: kernel.clone(), of: kernel.published(project).ok_or(CLOSED)?, id, base: Files::new() };
        draft.of = kernel.published(&draft.id).ok_or(CLOSED)?;
        draft.base = files(&draft.of)?;
        Ok(draft)
    }
    pub fn base(&self) -> &Files {
        &self.base
    }
    /// What was made of it, once no edit is under way in it. `None`: nothing.
    pub fn made(&self) -> Result<Option<Made>, String> {
        let began = Instant::now();
        let is = loop {
            let is = self.kernel.published(&self.id).ok_or(CLOSED)?;
            if is.entry.is_none() {
                break is;
            }
            if began.elapsed() > Duration::from_secs(10) {
                return Err("The agent stopped in the middle of an edit.".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let theirs = files(&is)?;
        let made = Made { base: self.base.clone(), theirs };
        Ok((made.base != made.theirs).then_some(made))
    }
}
impl Drop for Draft {
    fn drop(&mut self) {
        drop(self.kernel.close(&self.id));
    }
}

/// The project as versions hold it, without its comments: a run writes none.
fn files(of: &Published) -> Result<Files, String> {
    let project = of.snapshot.root().ok_or("The project is empty.")?.to_value();
    let mut files = shared_tree::split(&project).map_err(|e| e.to_string())?.files;
    files.retain(|path, _| !path.starts_with("comments/"));
    Ok(files)
}

/// What a run made of the project it was given.
#[derive(Debug)]
pub struct Made {
    base: Files,
    theirs: Files,
}
impl Made {
    pub fn changes(&self) -> Result<Vec<Change>, String> {
        project_changes::between(&self.base, &self.theirs).map_err(|e| e.to_string())
    }
    /// The open project with this in it. Where the editor changed the same
    /// value meanwhile, theirs stays. `None` when nothing of this is left.
    pub fn in_project(&self, now: &Published) -> Result<Option<Value>, String> {
        let said = |e: &dyn std::fmt::Display| e.to_string();
        let was = now.snapshot.root().ok_or("The project is empty.")?.to_value();
        let mut split = shared_tree::split(&was).map_err(|e| said(&e))?;
        let comments: Files = split.files.iter().filter(|(path, _)| path.starts_with("comments/")).map(|(p, b)| (p.clone(), b.clone())).collect();
        split.files.retain(|path, _| !path.starts_with("comments/"));
        let merge = |choices: &_| project_merge::merge(&self.base, &split.files, &self.theirs, choices).map_err(|e| said(&e));
        let mut merged = merge(&BTreeMap::new())?;
        if !merged.conflicts.is_empty() {
            let choices = merged.conflicts.iter().map(|one| (one.id.clone(), Choice::Ours)).collect();
            merged = merge(&choices)?;
        }
        if merged.files == split.files {
            return Ok(None);
        }
        merged.files.extend(comments);
        shared_tree::join(&merged.files, &split.local).map(Some).map_err(|e| said(&e))
    }
    /// The lines for what somebody who looks at the picture wouldn't see: they
    /// keep nothing they weren't told of. `comp` and `shown` are what was sent.
    pub fn unseen(&self, changes: &[Change], comp: &str, shown: [f64; 2]) -> Vec<String> {
        changes.iter().filter_map(|change| self.unseen_line(change, comp, shown)).collect()
    }
    fn unseen_line(&self, change: &Change, comp: &str, shown: [f64; 2]) -> Option<String> {
        let line = if change.parts.iter().any(|part| part.name == "Name") && !change.line.contains("name") {
            format!("{}, renamed", change.line)
        } else {
            change.line.clone()
        };
        let Some(place) = change.place.as_ref().filter(|_| change.about == About::Layer) else { return Some(line) };
        if place.composition != comp {
            return Some(format!("{line}, in {}", place.composition_name));
        }
        if place.to <= shown[0] || place.from >= shown[1] {
            return Some(format!("{line}, at {}", clock(place.from)));
        }
        if self.hidden(change) {
            return Some(if line.contains("hidden") { line } else { format!("{line}, hidden") });
        }
        let unseen = |part: &project_changes::Part| {
            part.name == "Name" || part.values.iter().flatten().any(|value| value == "An expression")
        };
        let told = change.kind != Kind::Changed
            || change.shows == Shows::Clip
            || self.partly_unseen(change)
            || change.said.is_empty()
            || line.contains("expression")
            || change.parts.iter().any(unseen);
        told.then_some(line)
    }
    /// Some of what changed in the layer is nothing its picture shows.
    fn partly_unseen(&self, change: &Change) -> bool {
        let Some(file) = layer_file(change) else { return false };
        let read = |files: &Files| pm_model::json::parse(std::str::from_utf8(files.get(&file)?).ok()?).ok();
        // What can't be compared is told.
        read(&self.base).zip(read(&self.theirs)).is_none_or(|(was, is)| project_changes::unseen(&was, &is))
    }
    /// The layer is off, or can't be seen through and through.
    fn hidden(&self, change: &Change) -> bool {
        let Some(file) = layer_file(change) else { return false };
        let layer = self.theirs.get(&file).and_then(|file| serde_json::from_slice::<serde_json::Value>(file).ok());
        layer.is_some_and(|layer| {
            let opacity = &layer["value"]["p"]["opacity"];
            let still = opacity["kf"].as_array().is_none_or(Vec::is_empty);
            layer["value"]["on"] == false || still && opacity["v"].as_f64().is_some_and(|v| v <= 0.)
        })
    }
}
fn layer_file(change: &Change) -> Option<String> {
    let place = change.place.as_ref()?;
    Some(format!("comps/{}/layers/{}.json", encode_name(&place.composition.as_str().into()), encode_name(&change.id.as_str().into())))
}
/// `1:05`, as the ruler has it.
fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}
