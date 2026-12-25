//! What an agent gets of a shared project (`pm_mcp::sharing`): the same push
//! and pull the person's buttons run, with nobody there to sign. A question
//! that isn't a conflict is handed back for the person.
use pm_cloud_client::{
    Error,
    library::{self, Kept, Standing, Syncing},
    shared::{Answers, Asked, Extension, Pull, Pulled, Push, Pushed, Question, Shared, Side},
};
use pm_ext_history::{Choice as FileChoice, diff};
use pm_kernel::project_merge::Choice;
use pm_mcp::sharing::NOTE;
use pm_project_history::{ObjectId, ProjectHistory, Version};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Why an agent gets no further.
const PERSON: &str = "Only the person can do this, in the app, with Touch ID or their Mac’s password.";

/// `shared` has no [`person`](Shared::person): it is refused with one.
pub fn call(shared: &Shared<'_>, tool: &str, args: &Value) -> pm_mcp::Result<Value> {
    if shared.person.is_some() {
        return Err(pm_mcp::Error::invalid("An agent can’t sign for the person."));
    }
    let mut said = match (tool, args["op"].as_str()) {
        ("project_history", Some("status")) => status(shared),
        ("project_history", Some("guestChanges")) => guest_changes(shared),
        ("pull_project", _) => pull(shared, args),
        ("push_project", _) => push(shared),
        _ => return Err(pm_mcp::Error::invalid(format!("Unknown tool: {tool}"))),
    }
    .map_err(|e| pm_mcp::Error::invalid(e.to_string()))?;
    said["note"] = json!(NOTE);
    Ok(said)
}

fn status(shared: &Shared<'_>) -> Result<Value, Error> {
    let Some(state) = shared.check()? else {
        return Ok(json!({ "shared": false }));
    };
    Ok(json!({
        "shared": true,
        "role": format!("{:?}", state.role).to_lowercase(),
        "arriving": state.arriving,
        "ahead": state.ahead,
        "behind": {
            "changes": state.behind.changes,
            "extensions": state.behind.extensions,
            "by": state.behind.by,
        },
        "waiting": state.waiting,
        "blocked": state.blocked.iter().map(|extension| &extension.id).collect::<Vec<_>>(),
        "guestsChanges": state.guests_changes.iter().map(|change| &change.1).collect::<Vec<_>>(),
    }))
}

/// How many lines of a guest's change are read at once.
const LINES: usize = 2_000;
fn guest_changes(shared: &Shared<'_>) -> Result<Value, Error> {
    let mut left = LINES;
    let changes = shared.guest_changes()?;
    let changes: Vec<Value> = (changes.iter())
        .map(|change| {
            let files: Vec<Value> = (diff::changes(&change.before, &change.after).into_iter())
                .map(|file| {
                    let lines = file.lines.map(|lines| {
                        let shown = lines.len().min(left);
                        left -= shown;
                        let mut text: String = (lines[..shown].iter())
                            .map(|line| match line {
                                diff::Line::Same(text) => format!("  {text}\n"),
                                diff::Line::Out(text) => format!("- {text}\n"),
                                diff::Line::In(text) => format!("+ {text}\n"),
                                diff::Line::Skipped => "...\n".into(),
                            })
                            .collect();
                        if shown < lines.len() {
                            text.push_str(&format!("({} more lines)\n", lines.len() - shown));
                        }
                        text
                    });
                    json!({ "file": file.path, "diff": lines })
                })
                .collect();
            json!({
                "extension": change.extension.id,
                "by": change.by.named().iter().filter_map(|stamp| Some(&stamp.user.as_ref()?.name)).collect::<Vec<_>>(),
                "files": files,
            })
        })
        .collect();
    Ok(json!({ "changes": changes }))
}

/// This Mac's versions, or those that changed one `layer`. Asks nobody and
/// needs no account.
pub fn versions(history: &ProjectHistory, args: &Value) -> pm_mcp::Result<Value> {
    let invalid = |e: pm_project_history::Error| pm_mcp::Error::invalid(e.to_string());
    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
    let shown = |version: &Version| {
        json!({
            "id": version.id.to_string(),
            "message": version.message.trim(),
            "author": version.author,
            "at": pm_mcp::utc(version.time.max(0) as u64),
        })
    };
    if let Some(layer) = args["layer"].as_str() {
        let path = history.layer_file(layer).map_err(invalid)?;
        let path = path.ok_or_else(|| pm_mcp::Error::invalid("No saved version has that layer yet."))?;
        let touched = history.touched(&path, limit + 1).map_err(invalid)?;
        let versions: Vec<Value> = (touched.iter().take(limit))
            .map(|one| {
                let mut version = shown(&one.version);
                version["changed"] = json!(changed(one.before.as_deref(), one.after.as_deref()));
                version
            })
            .collect();
        return Ok(json!({ "versions": versions, "more": touched.len() > limit, "note": NOTE }));
    }
    let log = history.log(usize::MAX).map_err(invalid)?;
    let from = match args["before"].as_str() {
        None => 0,
        Some(id) => (log.iter().position(|version| version.id.to_string() == id))
            .map(|at| at + 1)
            .ok_or_else(|| pm_mcp::Error::invalid("That version isn’t in the project’s history."))?,
    };
    // Before it is shared, nothing was sent.
    let unsent: Vec<_> = match history.sidecar().map_err(invalid)?.cloud_project {
        Some(_) => (history.unsent_versions().map_err(invalid)?.iter()).map(|version| version.id).collect(),
        None => log.iter().map(|version| version.id).collect(),
    };
    let versions: Vec<Value> = (log[from..].iter().take(limit))
        .map(|version| {
            let mut shown = shown(version);
            shown["sent"] = json!(!unsent.contains(&version.id));
            shown
        })
        .collect();
    let more = log.len() > from + versions.len();
    Ok(json!({ "versions": versions, "more": more, "note": NOTE }))
}
/// What of a layer differs, by name, two deep: `text.content`. `None`: it was
/// made, or removed.
fn changed(before: Option<&[u8]>, after: Option<&[u8]>) -> Value {
    fn walk(was: &Value, is: &Value, at: &str, deep: usize, out: &mut Vec<String>) {
        let (Some(was), Some(is)) = (was.as_object(), is.as_object()) else {
            return out.push(at.to_owned());
        };
        let keys: BTreeSet<&String> = was.keys().chain(is.keys()).collect();
        for key in keys.into_iter().filter(|key| was.get(*key) != is.get(*key)) {
            let at = if at.is_empty() { key.clone() } else { format!("{at}.{key}") };
            match (was.get(key), is.get(key)) {
                (Some(was), Some(is)) if deep > 1 => walk(was, is, &at, deep - 1, out),
                _ => out.push(at),
            }
        }
    }
    let read = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).unwrap_or_default();
    match (before, after) {
        (None, _) => json!(["added"]),
        (_, None) => json!(["removed"]),
        (Some(was), Some(is)) => {
            let mut out = vec![];
            walk(&read(was), &read(is), "", 2, &mut out);
            json!(out)
        }
    }
}

fn pull(shared: &Shared<'_>, args: &Value) -> Result<Value, Error> {
    let answers = Answers {
        project: sides(&args["project"], Choice::Ours, Choice::Theirs),
        extensions: sides(&args["extensions"], FileChoice::Ours, FileChoice::Theirs),
        fonts: sides(&args["fonts"], Side::Ours, Side::Theirs),
        ..Answers::default()
    };
    let had = shared.history.head()?;
    Ok(match shared.pull(Pull { answers: &answers })? {
        Pulled::Nothing => json!({ "status": "nothing" }),
        Pulled::Done(arrived) => json!({
            "status": "pulled",
            "undo": arrived.label,
            "before": before(shared, had)?,
            "extensions": ids(arrived.extensions.iter().map(|(extension, _)| extension)),
            "missing": arrived.missing,
            "files": arrived.files.iter().map(|file| &file.name).collect::<Vec<_>>(),
        }),
        Pulled::Ask(asked) => ask(&asked),
    })
}
/// The version to restore to undo the pull just made: what this Mac's side was.
fn before(shared: &Shared<'_>, had: Option<ObjectId>) -> Result<Option<String>, Error> {
    let head = shared.history.head()?;
    let merged = head.map(|head| shared.history.own_side(head)).transpose()?.flatten();
    Ok(merged.or(had).map(|version| version.to_string()))
}
fn sides<T: Clone>(choices: &Value, ours: T, theirs: T) -> BTreeMap<String, T> {
    let choices = choices.as_object().into_iter().flatten();
    choices
        .map(|(id, side)| (id.clone(), if side == "ours" { ours.clone() } else { theirs.clone() }))
        .collect()
}

fn push(shared: &Shared<'_>) -> Result<Value, Error> {
    if shared.link()?.is_none() {
        return Err(Error::Here(
            "This project isn’t shared. Only the person can share it, in the app.".into(),
        ));
    }
    let answers = Answers::default();
    let push = Push {
        answers: &answers,
        workspace: None,
    };
    Ok(match shared.push(push)? {
        Pushed::Nothing => json!({ "status": "nothing" }),
        Pushed::PullFirst => json!({ "status": "pullFirst" }),
        Pushed::Done(sent) => json!({
            "status": "pushed",
            "versions": sent.versions,
            "extensions": ids(sent.brought.iter().map(|(extension, _)| extension)),
            "withheld": sent.withheld.len(),
        }),
        Pushed::Ask(asked) => ask(&asked),
    })
}

/// The person's own Library: syncs it now, and says where it is.
pub fn library(library: &Syncing<'_>, args: &Value) -> pm_mcp::Result<Value> {
    if library.person.is_some() {
        return Err(pm_mcp::Error::invalid("An agent can’t sign for the person."));
    }
    let answers = library::Answers {
        extensions: sides(&args["extensions"], FileChoice::Ours, FileChoice::Theirs),
        ..library::Answers::default()
    };
    let synced = library.sync(&answers).map_err(|e| pm_mcp::Error::invalid(e.to_string()))?;
    let kept = |why: &Kept| match why {
        Kept::Secrets(found) => {
            let files: Vec<_> = found.iter().map(|secret| &secret.file).collect();
            json!({ "secrets": files })
        }
        Kept::GuestChange => json!("holds a guest’s change that the person adds or undoes"),
        Kept::Blocked(_) => json!("this version was blocked"),
        Kept::StoreHasName => json!("the Store’s extension of that name is on this Mac"),
        Kept::Because(why) => json!(why),
    };
    let (conflicts, others): (Vec<_>, Vec<_>) = (synced.asks.iter())
        .partition(|asked| matches!(asked.question, library::Question::Conflicts(_)));
    let shown = |all: Vec<&library::Asked>| -> Vec<Value> {
        all.into_iter().map(|asked| asked.question.show()).collect()
    };
    let mut said = json!({
        "status": match synced.standing {
            Standing::Off | Standing::Elsewhere => "off",
            Standing::Paused => "paused",
            Standing::On if !conflicts.is_empty() => "conflicts",
            Standing::On if !others.is_empty() => "needsPerson",
            Standing::On => "synced",
        },
        "sent": synced.sent,
        "arrived": synced.arrived,
        "removed": synced.removed,
        "notSent": synced.kept.iter().map(|(id, why)| (id.to_string(), kept(why))).collect::<serde_json::Map<_, _>>(),
        "fromStore": synced.install.len(),
        "later": synced.later,
        "conflicts": shown(conflicts),
        "questions": shown(others),
        "note": NOTE,
    });
    if said["status"] == "off" || synced.asks.iter().any(|asked| !matches!(asked.question, library::Question::Conflicts(_))) {
        said["person"] = json!(PERSON);
    }
    Ok(said)
}

fn ids<'a>(extensions: impl Iterator<Item = &'a Extension>) -> Value {
    extensions.map(|extension| json!(extension.id)).collect()
}
fn ask(asked: &Asked) -> Value {
    let shown = asked.question.show();
    match asked.question {
        Question::Conflicts(_) => json!({ "status": "conflicts", "conflicts": shown }),
        _ => json!({ "status": "needsPerson", "question": shown, "person": PERSON }),
    }
}
