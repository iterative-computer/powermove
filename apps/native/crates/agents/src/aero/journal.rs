//! What Aero keeps beside the core's journal (pm-aero-core's session
//! folder): each prompt and steer before the core takes it (the open sets
//! inputs_durable), and the project context the next turn's delta is
//! measured against.
use crate::continuation_guard::host_sections_at;
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

pub(super) struct Journal {
    dir: PathBuf,
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
pub(super) struct Retry {
    #[serde(default)]
    run: Option<String>,
    pub prompt: String,
    pub steers: Vec<String>,
}

impl Retry {
    /// The request, then the directions it was given, then what the host
    /// added after the person's words.
    pub fn text(&self) -> String {
        if self.steers.is_empty() {
            return self.prompt.clone();
        }
        let at = host_sections_at(&self.prompt);
        format!(
            "{}\n\nAdditional instructions from the interrupted turn, in order:\n{}\n\nContinue from the current project state. Do not repeat completed edits.{}",
            &self.prompt[..at],
            self.steers.join("\n\n"),
            &self.prompt[at..]
        )
    }
}

impl Journal {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.into() }
    }

    /// An interrupted turn asked again, from its request or its last steer,
    /// by the person's words: what the host adds after them (the project's
    /// state and memory) is the current one, never the interrupted turn's.
    /// Asked again from its last steer, the request keeps the skill guide
    /// and the files it was sent with, and the steer's travel with the steer.
    pub fn retry_for(
        &self,
        run: &str,
        retry_of: Option<&str>,
        prompt: &str,
    ) -> Result<Retry, String> {
        let mut retry = self.retry_matching(prompt, |saved| {
            saved.run.as_deref().is_some_and(|id| Some(id) == retry_of)
        })?;
        retry.run = Some(run.to_owned());
        Ok(retry)
    }

    #[cfg(test)]
    fn retry(&self, prompt: &str) -> Result<Retry, String> {
        self.retry_matching(prompt, |_| true)
    }

    fn retry_matching(
        &self,
        prompt: &str,
        matches: impl Fn(&Retry) -> bool,
    ) -> Result<Retry, String> {
        let words = |text: &str| text[..host_sections_at(text)].trim().to_owned();
        let asked = words(prompt);
        let now = &prompt[host_sections_at(prompt)..];
        Ok(read::<Retry>(&self.dir, "retry.json")?
            .filter(matches)
            .and_then(|r| {
                let own = words(&r.prompt) == asked;
                (own || r.steers.last().is_some_and(|s| words(s) == asked)).then(|| {
                    let at = host_sections_at(&r.prompt);
                    let added = if own {
                        now.to_owned()
                    } else {
                        let (guide, _) = split_section(&r.prompt[at..], crate::skills::PINNED);
                        let (files, _) = split_section(&r.prompt[at..], ATTACHED);
                        format!("{guide}{files}{}", split_section(now, ATTACHED).1)
                    };
                    Retry {
                        prompt: format!("{}{added}", &r.prompt[..at]),
                        steers: r.steers,
                        run: r.run,
                    }
                })
            })
            .unwrap_or_else(|| Retry {
                prompt: prompt.into(),
                steers: vec![],
                run: None,
            }))
    }

    pub fn save_retry(&self, retry: &Retry) -> Result<(), String> {
        store(&self.dir, "retry.json", retry)
    }

    pub fn completed(&self, context: &Value) -> Result<(), String> {
        store(&self.dir, "context.json", context)?;
        self.save_retry(&Retry::default())
    }

    /// The stored copy of an input, the durable one across a crash.
    pub fn input(&self, id: &str) -> Option<String> {
        if !crate::valid_id(id, 200) {
            return None;
        }
        read::<String>(&self.dir, &format!("{id}.input"))
            .ok()
            .flatten()
    }

    /// Inputs this host keeps waiting to run (returned steers, the prompt
    /// behind a resumed turn), oldest first, with their stored text.
    pub fn pending(&self) -> Result<Vec<(String, String)>, String> {
        let ids = read::<Vec<String>>(&self.dir, "pending.json")?.unwrap_or_default();
        Ok(ids
            .into_iter()
            .filter_map(|id| self.input(&id).map(|text| (id, text)))
            .collect())
    }

    pub fn save_pending(
        &self,
        pending: &std::collections::VecDeque<(String, String)>,
    ) -> Result<(), String> {
        let ids: Vec<&str> = pending.iter().map(|(id, _)| id.as_str()).collect();
        store(&self.dir, "pending.json", &ids)
    }

    /// The message id of the last turn the person stopped.
    pub fn stopped(&self) -> Option<String> {
        read::<String>(&self.dir, "stopped").ok().flatten()
    }

    pub fn mark_stopped(&self, message: &str) -> Result<(), String> {
        store(&self.dir, "stopped", &message)
    }

    pub fn store_input(&self, id: &str, input: &str) -> Result<(), String> {
        if !crate::valid_id(id, 200) {
            return Err("Invalid Aero message id.".into());
        }
        store(&self.dir, &format!("{id}.input"), &input)
    }

    /// The project header at session start, then only what changed.
    pub fn context_prompt(&self, context: &Value, prompt: &str) -> Result<String, String> {
        let previous = read::<Value>(&self.dir, "context.json")?;
        let header = if let Some(previous) = previous {
            let delta = context
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, value)| previous.get(*key) != Some(*value))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>();
            (!delta.is_empty()).then(|| format!("Project updates\n{}", Value::Object(delta)))
        } else {
            Some(format!("Project at session start\n{}", json!(context)))
        };
        Ok(header.map_or_else(
            || prompt.to_owned(),
            |header| format!("{header}\n\n{prompt}"),
        ))
    }
}

/// Whether `name`, in a session folder, is what the host keeps of the
/// conversation (this journal's files, a review's or a sub-agent's session),
/// as opposed to a tool's drafts and stage.
pub(super) fn is_history(name: &str) -> bool {
    matches!(
        name,
        "context.json"
            | "retry.json"
            | "pending.json"
            | "pending"
            | "stopped"
            | "review"
            | "subagents"
    ) || name.ends_with(".input")
}

/// The host's section of the files a message was sent with.
const ATTACHED: &str = "\n\nATTACHED FILES";
/// The host's `marker` section of `added` (what the host adds after the
/// person's words), and the rest of `added` without it.
fn split_section<'a>(added: &'a str, marker: &str) -> (&'a str, String) {
    let Some(start) = added.find(marker) else {
        return ("", added.to_owned());
    };
    let body = start + marker.len();
    let end = body + host_sections_at(&added[body..]);
    (
        &added[start..end],
        format!("{}{}", &added[..start], &added[end..]),
    )
}

fn read<T: serde::de::DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>, String> {
    match fs::read(dir.join(name)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(show),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(show(error)),
    }
}

fn store(dir: &Path, name: &str, value: &impl serde::Serialize) -> Result<(), String> {
    let pending = dir.join("pending");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&pending)
        .map_err(show)?;
    serde_json::to_writer(&mut file, value).map_err(show)?;
    file.flush().map_err(show)?;
    file.sync_all().map_err(show)?;
    fs::rename(pending, dir.join(name)).map_err(show)?;
    File::open(dir).and_then(|dir| dir.sync_all()).map_err(show)
}

fn show(error: impl std::fmt::Display) -> String {
    format!("Aero's session storage failed: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_turn_can_be_retried_from_the_original_or_its_last_steer() {
        let dir = std::env::temp_dir().join(format!("aero-steers-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let journal = Journal::new(&dir);
        let mut retry = journal.retry("Edit the opening").unwrap();
        retry
            .steers
            .extend(["Use a fade".into(), "Make it shorter".into()]);
        journal.save_retry(&retry).unwrap();
        for from in ["Edit the opening", "Make it shorter"] {
            let retry = Journal::new(&dir).retry(from).unwrap();
            let text = retry.text();
            assert!(text.starts_with("Edit the opening"));
            assert!(text.contains("Use a fade\n\nMake it shorter"));
        }
        assert_eq!(
            journal.retry("Something else").unwrap().text(),
            "Something else"
        );
        journal.completed(&json!({})).unwrap();
        assert_eq!(
            journal.retry("Edit the opening").unwrap().text(),
            "Edit the opening"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_retry_finds_its_turn_by_the_persons_words_and_carries_todays_memory() {
        let dir = std::env::temp_dir().join(format!("aero-retry-words-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let journal = Journal::new(&dir);
        let memory = |note: &str| {
            format!("\n\nPROJECT MEMORY (kept for this project)\nRules:\n- {note} [m1]")
        };
        let mut retry = journal
            .retry(&format!(
                "Edit the opening{}",
                memory("Keep the guitar bed")
            ))
            .unwrap();
        retry.steers.push("Make it shorter".into());
        journal.save_retry(&retry).unwrap();
        // Try Again on the last steer: memory is added to it now, and the
        // note was edited since.
        let again = journal
            .retry(&format!("Make it shorter{}", memory("Keep the piano bed")))
            .unwrap();
        let text = again.text();
        assert!(text.starts_with("Edit the opening\n\nAdditional instructions"));
        assert!(text.ends_with(&memory("Keep the piano bed")));
        assert!(!text.contains("guitar"));
        assert!(text.contains("Make it shorter"));
        assert_eq!(
            crate::continuation_guard::user_brief(&text),
            text[..text.find("\n\nPROJECT MEMORY").unwrap()].trim()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Subagent 3: Try Again on a plain last steer replaced the request's
    /// files with the steer's, so the request lost the file it was about.
    #[test]
    fn a_retry_from_a_steer_keeps_the_requests_files() {
        let dir = std::env::temp_dir().join(format!("aero-retry-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let journal = Journal::new(&dir);
        let memory = "\n\nPROJECT MEMORY (kept for this project)\nRules:\n- Keep the bed [m1]";
        let mut retry = journal
            .retry(&format!(
                "Grade it like this{ATTACHED}\n[\"/w/ref.png\"]{memory}"
            ))
            .unwrap();
        retry
            .steers
            .push(format!("Warmer{ATTACHED}\n[\"/w/warm.png\"]"));
        journal.save_retry(&retry).unwrap();
        // Try Again on the steer: the new run's own files are the steer's.
        let text = journal
            .retry(&format!("Warmer{ATTACHED}\n[\"/w/warm.png\"]{memory}"))
            .unwrap()
            .text();
        assert!(text.starts_with("Grade it like this\n\nAdditional instructions"));
        assert_eq!(text.matches("ref.png").count(), 1, "{text}");
        assert_eq!(text.matches("warm.png").count(), 1, "{text}");
        assert!(
            text.ends_with(&format!("{ATTACHED}\n[\"/w/ref.png\"]{memory}")),
            "{text}"
        );
        // Try Again on the request: its files as they are sent now.
        let text = journal
            .retry(&format!(
                "Grade it like this{ATTACHED}\n[\"/w/ref.png\"]{memory}"
            ))
            .unwrap()
            .text();
        assert_eq!(text.matches("ref.png").count(), 1, "{text}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Subagent 3, round four: a skill's guide came after the host's
    /// sections, so Try Again on a plain steer dropped it with them.
    #[test]
    fn a_retry_from_a_steer_keeps_the_requests_skill_guide() {
        let dir = std::env::temp_dir().join(format!("aero-retry-guide-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let journal = Journal::new(&dir);
        let guide = crate::skills::pin_in(None, "/dialogue-pass tighten the opening").unwrap();
        let earlier = "\n\nEARLIER IN THIS THREAD\n[\"Cut it to 30 s\"]";
        let memory = "\n\nPROJECT MEMORY (kept for this project)\nRules:\n- Keep the bed [m1]";
        let mut retry = journal.retry(&format!("{guide}{earlier}{memory}")).unwrap();
        assert_eq!(
            crate::continuation_guard::user_brief(&retry.prompt),
            "tighten the opening"
        );
        retry.steers.push("Shorter".into());
        journal.save_retry(&retry).unwrap();
        let text = journal.retry(&format!("Shorter{memory}")).unwrap().text();
        assert!(text.starts_with("tighten the opening\n\nAdditional instructions"));
        assert_eq!(
            text.matches("<skill name=\"dialogue-pass\">").count(),
            1,
            "{text}"
        );
        assert!(text.ends_with(memory), "{text}");
        assert!(!text.contains("EARLIER IN THIS THREAD"), "{text}");
        fs::remove_dir_all(dir).unwrap();
    }
}
