//! What an agent gets of a shared project (`pm_mcp::sharing`): the same push
//! and pull the person's buttons run, with nobody there to sign. A question
//! that isn't a conflict is handed back for the person.
use pm_cloud_client::{
    Error,
    library::{self, Kept, Standing, Syncing},
    shared::{Answers, Asked, Extension, Pull, Pulled, Push, Pushed, Question, Shared, Side},
    wire::{
        renders::{RenderRequest, RenderState},
        sync::Who,
    },
};
use pm_ext_history::{Choice as FileChoice, diff};
use pm_kernel::{project_changes, project_merge::Choice};
use pm_mcp::sharing::NOTE;
use pm_project_history::{BranchId, ObjectId, ProjectHistory, Version};
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
        ("push_project", _) => push(shared, args),
        ("change_branch", _) => change_branch(shared, args),
        ("name_version", _) => name_version(shared, args),
        _ => return Err(pm_mcp::Error::invalid(format!("Unknown tool: {tool}"))),
    }
    .map_err(|e| pm_mcp::Error::invalid(e.to_string()))?;
    said["note"] = json!(NOTE);
    Ok(said)
}

/// How many renders asked for are read, the newest first.
const RENDERS: usize = 10;
fn render(of: &RenderRequest) -> Value {
    let name = |who: &Option<Who>| who.as_ref().map(|who| who.name.clone());
    let mut said = json!({
        "from": name(&of.from), "to": name(&of.to), "at": pm_mcp::utc((of.asked_at.0 / 1000).max(0) as u64),
        "state": format!("{:?}", of.state).to_lowercase(),
    });
    match of.state {
        RenderState::Accepted => said["percent"] = json!(of.drawn / 10),
        RenderState::Failed => said["why"] = json!(of.failure.as_ref().map(|failure| failure.reason)),
        _ => {}
    }
    said
}
fn status(shared: &Shared<'_>) -> Result<Value, Error> {
    let (Some(state), Some(link)) = (shared.check()?, shared.link()?) else {
        return Ok(json!({ "shared": false }));
    };
    let mut renders = shared.cloud.renders(&link.project)?;
    let own = |who: &Option<Who>| who.as_ref().is_some_and(|who| who.id == shared.account.id);
    renders.retain(|one| own(&one.from) || own(&one.to));
    renders.sort_by_key(|one| std::cmp::Reverse(one.asked_at));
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
        "renders": renders.iter().take(RENDERS).map(render).collect::<Vec<_>>(),
    }))
}

/// Works with nobody signed in too ([`crate::shared_mac::Here::alone`]).
fn change_branch(shared: &Shared<'_>, args: &Value) -> Result<Value, Error> {
    let named = |key: &str| args[key].as_str().map(|asked| branch(shared, asked)).transpose();
    let needs = |what: &str| Error::Here(format!("Say {what}."));
    let done = match args["op"].as_str() {
        Some("new") => {
            let name = args["name"].as_str().ok_or_else(|| needs("what to call the branch"))?;
            let from = args["from"].as_str().map(version).transpose()?;
            shared.switch(&shared.make_branch(name, from)?)?
        }
        Some("switch") => shared.switch(&named("branch")?.ok_or_else(|| needs("which branch"))?)?,
        _ => {
            let from = match (named("branch")?, &shared.on) {
                (Some(named), _) => named,
                _ if answers_something(args) => return Err(needs("which branch the answers are about")),
                (None, Some(on)) => on.clone(),
                (None, None) => shared.history.branch()?,
            };
            let into = named("into")?.unwrap_or_default();
            if from == into {
                return Err(needs("which two branches to merge"));
            }
            shared.merge(&from, &into, &answers(args))?
        }
    };
    let said = match done {
        Pulled::Nothing => json!({ "status": "nothing" }),
        Pulled::Done(arrived) => json!({
            "status": "done",
            "missing": arrived.missing,
            "files": arrived.files.iter().map(|file| &file.name).collect::<Vec<_>>(),
        }),
        Pulled::Ask(asked) => ask(&asked),
    };
    on(shared, said)
}
/// The branch called `asked`, or of that id. A name that several have is
/// nobody's to guess.
fn branch(shared: &Shared<'_>, asked: &str) -> Result<BranchId, Error> {
    let known = shared.history.branches()?;
    if let Some(found) = known.iter().find(|branch| branch.id.as_str() == asked) {
        return Ok(found.id.clone());
    }
    let named: Vec<_> = known.iter().filter(|branch| branch.name.to_lowercase() == asked.to_lowercase()).collect();
    match &named[..] {
        [] => Err(Error::Here(format!("This project has no branch “{asked}”."))),
        [one] => Ok(one.id.clone()),
        several => {
            let each = several.iter().map(|branch| {
                let by = branch.made_by.as_ref().map(|who| format!(", made by {who}"));
                format!("{}{}", branch.id, by.unwrap_or_default())
            });
            let each = each.collect::<Vec<_>>().join("; ");
            Err(Error::Here(format!("{} branches are called “{asked}”: {each}. Say which by its id.", several.len())))
        }
    }
}
/// `said`, with the branch the project is on.
fn on(shared: &Shared<'_>, mut said: Value) -> Result<Value, Error> {
    let on = shared.history.branches()?.into_iter().find(|branch| branch.current);
    if let Some(on) = on {
        said["branch"] = json!(on.name);
        said["id"] = json!(on.id.as_str());
    }
    Ok(said)
}
/// Refuses what was asked for on another branch than the project is on, and
/// answers that don't say which branch's question they are about.
fn for_branch(shared: &Shared<'_>, args: &Value) -> Result<(), Error> {
    let Some(asked) = args["branch"].as_str() else {
        if answers_something(args) && shared.history.branches()?.len() > 1 {
            return Err(Error::Here("Say which branch the answers are about: its id came with the question.".into()));
        }
        return Ok(());
    };
    let (asked, now) = (branch(shared, asked)?, shared.history.branch()?);
    if asked == now {
        return Ok(());
    }
    let name = |id: &BranchId| -> Result<String, Error> {
        let known = shared.history.branches()?.into_iter().find(|branch| branch.id == *id);
        Ok(known.map(|branch| branch.name).unwrap_or_default())
    };
    Err(Error::Here(format!(
        "The project is on “{}”, not on “{}”. Nothing was done. Go to that branch first.",
        name(&now)?,
        name(&asked)?
    )))
}
fn name_version(shared: &Shared<'_>, args: &Value) -> Result<Value, Error> {
    let id = version(args["version"].as_str().unwrap_or_default())?;
    shared.history.version(id)?;
    let name = args["name"].as_str();
    shared.name_version(id, name)?;
    Ok(json!({ "named": name }))
}
fn version(id: &str) -> Result<ObjectId, Error> {
    ObjectId::from_hex(id.as_bytes()).map_err(|_| Error::Here("That isn’t a version.".into()))
}

/// The project's branches, as this Mac last saw them. Asks nobody.
pub fn branches(history: &ProjectHistory) -> pm_mcp::Result<Value> {
    let branches = history.branches().map_err(|e| pm_mcp::Error::invalid(e.to_string()))?;
    let shown = |branch: &pm_project_history::Branch| {
        json!({
            "id": branch.id.as_str(),
            "name": branch.name,
            "madeBy": branch.made_by,
            "current": branch.current,
            "newest": branch.newest.id.to_string(),
            "author": branch.newest.author,
            "at": pm_mcp::utc(branch.newest.time.max(0) as u64),
            "shared": branch.cloud.is_some(),
        })
    };
    Ok(json!({ "branches": branches.iter().map(shown).collect::<Vec<_>>(), "note": NOTE }))
}
/// What is different between two versions, in an editor's words.
pub fn changes(history: &ProjectHistory, args: &Value) -> pm_mcp::Result<Value> {
    let invalid = |e: String| pm_mcp::Error::invalid(e);
    let id = |key: &str| args[key].as_str().map(version).transpose().map_err(|e| invalid(e.to_string()));
    let from = id("from")?.ok_or_else(|| invalid("Say which version to start from.".into()))?;
    let head = || history.head().map_err(|e| invalid(e.to_string()));
    let to = id("to")?.map_or_else(head, |to| Ok(Some(to)))?;
    let to = to.ok_or_else(|| invalid("The project has no version yet.".into()))?;
    let files = |id| history.files(id).map_err(|e| invalid(e.to_string()));
    let changes = project_changes::between(&files(from)?, &files(to)?).map_err(|e| invalid(e.to_string()))?;
    let shown = |change: &project_changes::Change| {
        let mut shown = json!({
            "line": change.line,
            "id": change.id,
            "what": format!("{:?}", change.about).to_lowercase(),
        });
        if let Some(place) = &change.place {
            shown["look"] = json!({ "composition": place.composition, "at": place.at });
        }
        shown
    };
    Ok(json!({ "changes": changes.iter().map(shown).collect::<Vec<_>>(), "note": NOTE }))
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
    let names = history.names().map_err(invalid)?;
    let versions: Vec<Value> = (log[from..].iter().take(limit))
        .map(|version| {
            let mut shown = shown(version);
            if let Some(name) = names.get(&version.id) {
                shown["name"] = json!(name);
            }
            shown["sent"] = json!(!unsent.contains(&version.id));
            shown
        })
        .collect();
    let more = log.len() > from + versions.len();
    Ok(json!({ "versions": versions, "more": more, "note": NOTE }))
}
/// What of a layer differs, as the app calls it.
fn changed(before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<String> {
    let read = |bytes: &[u8]| pm_model::json::parse_bytes(bytes).unwrap_or_default();
    match (before, after) {
        (None, _) => vec!["added".into()],
        (_, None) => vec!["removed".into()],
        (Some(was), Some(is)) => pm_kernel::project_merge::differs(&read(was), &read(is)),
    }
}

fn answers(args: &Value) -> Answers {
    Answers {
        project: sides(&args["project"], Choice::Ours, Choice::Theirs),
        extensions: sides(&args["extensions"], FileChoice::Ours, FileChoice::Theirs),
        fonts: sides(&args["fonts"], Side::Ours, Side::Theirs),
        ..Answers::default()
    }
}
fn answers_something(args: &Value) -> bool {
    ["project", "extensions", "fonts"].iter().any(|kind| args[kind].as_object().is_some_and(|sides| !sides.is_empty()))
}
fn pull(shared: &Shared<'_>, args: &Value) -> Result<Value, Error> {
    for_branch(shared, args)?;
    let had = shared.history.head()?;
    let said = match shared.pull(Pull { answers: &answers(args) })? {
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
    };
    on(shared, said)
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

fn push(shared: &Shared<'_>, args: &Value) -> Result<Value, Error> {
    for_branch(shared, args)?;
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
    let said = match shared.push(push)? {
        Pushed::Nothing => json!({ "status": "nothing" }),
        Pushed::PullFirst => json!({ "status": "pullFirst" }),
        Pushed::Done(sent) => json!({
            "status": "pushed",
            "versions": sent.versions,
            "extensions": ids(sent.brought.iter().map(|(extension, _)| extension)),
            "withheld": sent.withheld.len(),
        }),
        Pushed::Ask(asked) => ask(&asked),
    };
    on(shared, said)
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
    let lines = synced.library.as_ref().map_or(&[][..], |library| &library.extensions);
    let named = |ids: &std::collections::BTreeSet<_>, by: bool| -> Vec<Value> {
        let those = lines.iter().filter(|line| ids.contains(&line.id));
        those
            .map(|line| match by {
                true => json!({ "id": line.extension_id, "by": line.by.user.as_ref().map(|who| &who.name) }),
                false => json!(line.extension_id),
            })
            .collect()
    };
    let kept = |why: &Kept| match why {
        Kept::Secrets(found) => {
            let files: Vec<_> = found.iter().map(|secret| &secret.file).collect();
            json!({ "secrets": files })
        }
        Kept::GuestChange => json!("holds a guest’s change that the person adds or undoes"),
        Kept::Blocked(_) => json!("this version was blocked"),
        Kept::StoreHasName => json!("the Store’s extension of that name is on this Mac"),
        Kept::TakenOut => json!("someone removed it from the workspace; it stays on this Mac"),
        Kept::Because(why) => json!(why),
    };
    let (conflicts, others): (Vec<_>, Vec<_>) = (synced.asks.iter())
        .partition(|asked| matches!(asked.question, library::Question::Conflicts(_)));
    let shown = |all: Vec<&library::Asked>| -> Vec<Value> {
        all.into_iter().map(|asked| asked.question.show()).collect()
    };
    let mut questions = shown(others);
    if synced.approve {
        questions.push(json!({ "kind": "approveThisMac", "extensions": synced.waits }));
    }
    let mut said = json!({
        "workspace": library.name,
        "id": library.workspace,
        "status": match synced.standing {
            Standing::Off => "off",
            Standing::Paused => "paused",
            Standing::On if !conflicts.is_empty() => "conflicts",
            _ if !questions.is_empty() => "needsPerson",
            _ => "synced",
        },
        "sent": synced.sent,
        "arrived": synced.arrived,
        "removed": synced.removed,
        "notSent": synced.kept.iter().map(|(id, why)| (id.to_string(), kept(why))).collect::<serde_json::Map<_, _>>(),
        "changed": named(&synced.changed, true),
        "notHere": named(&synced.elsewhere, false),
        "fromStore": synced.install.len(),
        "later": synced.later,
        "conflicts": shown(conflicts),
        "questions": questions,
    });
    if said["status"] == "off" || said["questions"] != json!([]) {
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
