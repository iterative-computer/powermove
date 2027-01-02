//! What each question of a push or a pull reads, and what can be said to it.
use pm_environment::here;
use super::{
    whose,
    ask_sheet::{Part, Pick, Row, Words},
    conflict_sheet::{Choices, Clash, Gap, Key, Side, counted, said},
    extensions::called,
    settings::bytes,
    share_sheet::listed,
};
use pm_cloud_client::{
    shared::{self, Answers, Asked, Conflicts, Extension, FromHere, Joining, NotHere, Question, Reply, Secret, font_clash},
    transfer::Fetched,
    wire::{library::Reaches, sync::{Exposure, Guests, Reader, Stamp}},
};
use pm_kernel::project_merge::{self, Conflict, ConflictKind};
use pm_model::PathPart;
use pm_project_history::undone::TakenOut;
use pm_text::project_fonts::LockedFace;
use std::collections::BTreeSet;

/// What can be said to a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Say {
    Reply(Reply),
    /// Yes to what joins a library, with every extension that can be kept
    /// together with the person's own.
    Together,
    /// The project uses the library's version instead of a guest's.
    UndoChange,
}
/// Everyone whose change is in a version, by name.
pub fn guests_named(guests: &Guests) -> String {
    let name = |by: &Stamp| by.user.as_ref().map_or("a Guest", |who| &who.name).to_owned();
    let mut names: Vec<_> = guests.named().iter().map(name).collect();
    names.dedup();
    match names.split_last() {
        None => "a Guest".into(),
        Some((one, [])) => one.clone(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
    }
}
/// Whether `say` is something the person signs for.
pub fn signs(question: &Question, say: Say) -> bool {
    let asks = matches!(
        question,
        Question::GuestsRead(_) | Question::Joins { .. } | Question::KeepTogether { .. } | Question::GuestChange { .. }
    );
    asks && !matches!(say, Say::Reply(Reply::Withhold) | Say::UndoChange)
}
/// Adds what the person said to `asked` to what the next try is told.
pub fn reply(answers: &mut Answers, asked: &Asked, say: Say) {
    let said = match say {
        Say::Reply(reply) => reply,
        Say::Together => {
            if let Question::Joins { extensions, .. } = &asked.question {
                let can = extensions.iter().filter(|x| x.can_keep_together);
                answers.together.extend(can.map(|x| x.extension.id.clone()));
            }
            Reply::Yes
        }
        // Another thing to ask for, not an answer to this.
        Say::UndoChange => return,
    };
    answers.replies.insert(asked.id.clone(), said);
}
/// What the sheet for `question` says. `None` for a clash, which has a sheet
/// of its own ([`super::conflict_sheet`]).
pub fn words(question: &Question) -> Option<Words<Say>> {
    Some(match question {
        Question::FromHere(files) => from_here(files),
        Question::Secrets(found) => secrets(found),
        Question::OldFiles(files) => {
            let total: u64 = files.iter().map(|f| f.size).sum();
            let rows = files.iter().map(|f| Row::new(&f.name, bytes(f.size), "")).collect();
            let mut words = Words::new(
                "Send Files You No Longer Use?",
                format!(
                    "Only older versions of this project use {}, {} in all. Everyone with the project could go back to those versions and see them.",
                    if files.len() == 1 { "this file" } else { "these files" },
                    bytes(total)
                ),
            )
            .rows("", rows);
            words.yes = Some(("Send Everything", Some(Say::Reply(Reply::Yes))));
            words.other = Some(("Send Only the Latest Version", Say::Reply(Reply::LatestOnly)));
            words
        }
        Question::NoSmallCopy(files) => {
            let rows = files.iter().map(|f| Row::new(&f.name, bytes(f.size), "")).collect();
            let mut words = Words::new(
                here!("Some Files Stay on This Mac"),
                "This workspace takes small copies in place of full-size files, and these have none. Everyone else sees them as missing until you send them the files yourself.",
            )
            .rows("", rows);
            words.yes = Some(("Push the Rest", Some(Say::Reply(Reply::Yes))));
            words
        }
        Question::StaysHere(fields) => {
            let rows = fields.iter().map(|f| Row::new(f, "", "")).collect();
            let mut words = Words::new(
                "Some of This Project Stays Here",
                here!("This version of Powermove doesn’t know what these are, so it doesn’t send them. They stay on this Mac, and nobody else has them."),
            )
            .rows("", rows);
            words.yes = Some(("Push the Rest", Some(Say::Reply(Reply::Yes))));
            words
        }
        Question::Lacks(extensions) => {
            let rows = extensions.iter().map(|id| Row::new(called(id), "", "")).collect();
            let mut words = Words::new(
                here!("Some Extensions Aren’t on This Mac"),
                here!("This project uses them, but this Mac can’t send what it doesn’t have, so nobody else will see what they draw. Add them here and push again to send them."),
            )
            .rows("", rows);
            words.yes = Some(("Push Without Them", Some(Say::Reply(Reply::Yes))));
            words
        }
        Question::TakesOut(out) => takes_out(
            out,
            "The version you brought back is from before this. Pushing takes it out for everyone. Undo the restore to keep it.",
            "Take Out and Push",
        ),
        Question::MergeTakesOut { branch, into, out } => takes_out(
            out,
            format!("The version you brought back on “{branch}” is from before this. Merging takes it out of “{into}” too. Undo the restore to keep it."),
            "Take Out and Merge",
        ),
        Question::Undone { branch, into, changes, by } => {
            let what = if *changes == 1 { "Change" } else { "Changes" };
            let title = match &by[..] {
                [] => format!("Merge With the {what} You Undid?"),
                by => format!("Merge With {} {what}?", listed(&by.iter().map(|name| whose(name)).collect::<Vec<_>>())),
            };
            let mut words = Words::new(
                title,
                format!("You undid a pull on “{branch}”, and everyone else still has what it brought. Merging brings that into “{into}”."),
            );
            words.yes = Some(("Merge", Some(Say::Reply(Reply::Yes))));
            words
        }
        Question::Joins { workspace, extensions } => joins(workspace, extensions),
        Question::KeepTogether { extension, reaches } => keep_together(extension, reaches, Say::Reply(Reply::Yes)),
        Question::Exists { extension, .. } => {
            let mut words = Words::new(
                format!("The Library Has Another “{}”", called(extension.id.as_str())),
                "A workspace’s library holds one extension of each name, and this one isn’t yours.",
            );
            words.options = vec![
                Pick {
                    answer: Say::Reply(Reply::Theirs),
                    title: "Use Theirs".into(),
                    note: here!("This project draws with the library’s. Yours stays on this Mac.").into(),
                },
                Pick {
                    answer: Say::Reply(Reply::Merge),
                    title: "Merge Yours Into It".into(),
                    note: "Everyone in the workspace gets your changes. You choose wherever the two differ.".into(),
                },
            ];
            words.yes = Some(("Push", None));
            words
        }
        Question::GuestsRead(exposures) => guests_read(exposures),
        Question::GuestChange { extension, by, guests, brought } => {
            const ADDED: &str = here!("It goes into the library, and from then on it runs like any other extension: it can read files and run programs on the Mac of everyone who uses it.");
            let (whose, name) = (whose(&guests_named(by)), called(extension.id.as_str()));
            // One they brought has no version in the library to go back to.
            let mut words = match brought {
                true => Words::new(format!("Add {whose} “{name}” to the Library?"), ADDED),
                false => Words::new(
                    format!("Add {whose} Change to “{name}”?"),
                    format!("{ADDED} Undo it, and the project uses the library’s version again."),
                ),
            }
            .rows("Guests Who Can Read It", people(guests));
            words.yes = Some(("Add to Library", Some(Say::Reply(Reply::Yes))));
            words.other = (!brought).then_some(("Undo Change", Say::UndoChange));
            words
        }
        Question::Conflicts(_) => return None,
    })
}
/// Others' work that goes with a version that was brought back.
fn takes_out(out: &TakenOut, text: impl Into<String>, yes: &'static str) -> Words<Say> {
    let mut rows: Vec<_> = out.names.iter().map(|name| Row::new(name, "", "")).collect();
    if out.others > 0 {
        rows.push(Row::new(counted(out.others, if out.names.is_empty() { "change" } else { "other change" }), "", ""));
    }
    let whose: Vec<_> = out.by.iter().map(|name| whose(name)).collect();
    let mut words = Words::new(format!("Take Out {} Work?", listed(&whose)), text).rows("", rows);
    words.yes = Some((yes, Some(Say::Reply(Reply::Yes))));
    words
}
/// Where each of `found` is, and what it looks like.
pub fn found(found: &[Secret]) -> Vec<Row> {
    (found.iter())
        .map(|s| {
            let at = match &s.extension {
                Some(extension) => format!("{} · {}", called(extension.as_str()), place(s)),
                None => s.file.clone(),
            };
            let old = if s.latest { "" } else { "Only in older versions" };
            Row::new(at, kind(s.kind), old)
        })
        .collect()
}
/// Files of this Mac's the project names, each with where it is.
fn from_here(files: &[FromHere]) -> Words<Say> {
    let one = files.len() == 1;
    let row = |file: &FromHere| {
        let at = match &file.path {
            Some(path) => super::shown_path(path),
            None if file.font => here!("A font on this Mac").into(),
            None => "Among Powermove’s own files".into(),
        };
        Row::new(&file.name, bytes(file.size), at)
    };
    let (title, text) = match one {
        true => (
            here!("Share a File from Your Mac?"),
            here!("The project uses a file on this Mac that wasn’t added to it here. If the project came from someone else, check that this file is yours to share."),
        ),
        false => (
            here!("Share Files from Your Mac?"),
            here!("The project uses files on this Mac that weren’t added to it here. If the project came from someone else, check that these files are yours to share."),
        ),
    };
    let mut words = Words::new(title, text).rows("", files.iter().map(row).collect());
    words.yes = Some(("Share", Some(Say::Reply(Reply::Yes))));
    let without = if one { "Push Without It" } else { "Push Without Them" };
    words.other = Some((without, Say::Reply(Reply::Withhold)));
    words
}
fn secrets(found: &[Secret]) -> Words<Say> {
    let now = found.iter().any(|s| s.latest);
    let mut words = Words::new(
        "This Looks Like a Password or a Key",
        match now {
            true => "Nothing was sent. Take it out, or keep it in the extension’s settings, and push again. If it was ever shared, replace it.",
            false => here!("Nothing was sent. Only older versions have it: send the latest version alone, and those stay on this Mac."),
        },
    )
    .rows("", self::found(found));
    if now {
        words.agent = true;
    } else {
        words.yes = Some(("Send Only the Latest Version", Some(Say::Reply(Reply::LatestOnly))));
    }
    words
}
/// What the agent is asked to do about them: where each is, never what it is.
pub fn take_out(what: &str, found: &[Secret]) -> String {
    let mut text = format!("{what} something in it looks like a password or a key. Take each of these out. One an extension needs belongs in the extension’s saved settings, not in its code.\n");
    for s in found.iter().filter(|s| s.latest).take(AGENT_READS) {
        let at = match &s.extension {
            Some(id) => format!("{id}: {}", place(s)),
            None => s.file.clone(),
        };
        text.push_str(&format!("\n{at} ({})", kind(s.kind)));
    }
    text
}
const AGENT_READS: usize = 40;
/// Where in an extension it is. Line 0 is the file's name, or a file that has
/// no lines.
fn place(s: &Secret) -> String {
    match s.line {
        0 => s.file.clone(),
        line => format!("{}, line {line}", s.file),
    }
}
/// `scan_file`'s kinds, as a person knows them.
fn kind(kind: &str) -> &'static str {
    match kind {
        "anthropic_key" => "Anthropic key",
        "stripe_key" => "Stripe key",
        "openai_key" => "OpenAI key",
        "aws_access_key" => "AWS key",
        "github_token" => "GitHub token",
        "gitlab_token" => "GitLab token",
        "slack_token" => "Slack token",
        "google_api_key" => "Google key",
        "jwt" => "Sign-in token",
        "pem_private_key" => "Private key",
        "npm_token" => "npm token",
        "huggingface_token" => "Hugging Face token",
        "setting" => "Password in a setting",
        _ => "Long random value",
    }
}
fn joins(workspace: &str, extensions: &[Joining]) -> Words<Say> {
    let one = extensions.len() == 1;
    let (these, them) = if one { ("this extension", "it") } else { ("these extensions", "them") };
    let mut words = Words::new(
        format!("Add to {} Library?", whose(workspace)),
        format!("The project uses {these}. Everyone in {workspace} will be able to read the code and use {them}."),
    );
    if extensions.iter().any(|x| x.can_keep_together) {
        words.options = together_or_not(Say::Together, Say::Reply(Reply::Yes));
        words.yes = Some(("Push", None));
    } else {
        if extensions.iter().all(|x| !x.itself) {
            words.text.push_str(&format!(" {workspace} gets a copy of its own, and nothing passes between the two."));
        }
        words.yes = Some(("Push", Some(Say::Reply(Reply::Yes))));
    }
    let (some, mixed) = (!words.options.is_empty(), extensions.iter().any(|x| x.itself));
    let row = |x: &Joining| {
        let note = match x {
            x if x.itself || x.can_keep_together => "",
            _ if some => "Stays separate either way",
            _ if mixed => "A copy, separate from yours",
            _ => "",
        };
        Row::new(called(x.extension.id.as_str()), "", note)
    };
    words.rows("Extensions", extensions.iter().map(row).collect())
}
/// An extension and its copy in another workspace: one, or two.
pub fn together_or_not<A>(together: A, separate: A) -> Vec<Pick<A>> {
    vec![
        Pick {
            answer: together,
            title: "Keep Together".into(),
            note: "A change to either one reaches the other, and everyone who can use one of them.".into(),
        },
        Pick {
            answer: separate,
            title: "Keep Separate".into(),
            note: "Two copies. Nothing passes between them.".into(),
        },
    ]
}
/// Whom a change to either copy of `extension` then reaches.
pub fn keep_together<A>(extension: &str, reaches: &Reaches, yes: A) -> Words<A> {
    let mut words = Words::new(
        format!("Keep Both Copies of “{}” Together?", called(extension)),
        "A change to either copy reaches the other, and with it everyone who can use one of them:",
    );
    words.parts = reached(reaches);
    words.yes = Some(("Keep Together", Some(yes)));
    words
}
/// The people of each workspace, and the guests of each project.
pub fn reached(reaches: &Reaches) -> Vec<Part> {
    let workspaces = reaches.people.iter().map(|x| Part { heading: x.name.clone(), rows: members(&x.people) });
    let projects = reaches.readers.iter().map(|x| Part { heading: x.name.clone(), rows: people(&x.guests) });
    workspaces.chain(projects).filter(|part| !part.rows.is_empty()).collect()
}
pub fn members(people: &[Reader]) -> Vec<Row> {
    people.iter().map(|x| Row::new(&x.name, if x.invited { "Invited" } else { "" }, "")).collect()
}
fn guests_read(exposures: &[Exposure]) -> Words<Say> {
    let mut words = Words::new(
        "Guests Would Read New Code",
        "They couldn’t read these extensions until now. Push without them, and guests stay on the last version they could read, if there was one.",
    );
    for exposure in exposures {
        let mut code: Vec<String> = exposure.extensions.iter().map(|e| called(e.extension_id.as_str())).collect();
        code.sort_unstable();
        let code = Row::new(listed(&code), "", "");
        let mut rows = vec![code];
        rows.extend(people(&exposure.guests));
        words.parts.push(Part { heading: exposure.name.clone(), rows });
    }
    words.yes = Some(("Let Them Read It", Some(Say::Reply(Reply::Yes))));
    words.other = Some(("Push Without Them", Say::Reply(Reply::Withhold)));
    words
}
pub(super) fn people(guests: &[Reader]) -> Vec<Row> {
    let people: BTreeSet<_> = guests.iter().map(|g| (&g.name, g.invited)).collect();
    let row = |(name, invited): (&String, bool)| Row::new(name, if invited { "Invited" } else { "Guest" }, "");
    people.into_iter().map(row).collect()
}

/// `Position` of `Position X`, for a value of the project's with axes.
fn of_axes(conflict: &Conflict) -> Option<&str> {
    let [.., before, PathPart::Key(channel)] = conflict.path.as_slice() else {
        return None;
    };
    let axis = channel.as_str()?.rsplit_once('.').filter(|(_, axis)| matches!(*axis, "x" | "y" | "z"))?.1;
    let whole = matches!(before, PathPart::Key(p) if p == "p") && conflict.kind == ConflictKind::Changed;
    let name = conflict.property.as_deref()?.strip_suffix(&axis.to_uppercase())?;
    whole.then(|| name.trim_end())
}
/// Each thing two people changed, with both values.
pub fn clashes(conflicts: &Conflicts) -> Vec<Clash> {
    let value = |v: &Option<pm_model::Value>, shown: &Option<String>| match (v, shown) {
        (_, Some(shown)) => shown.clone(),
        (Some(v), None) => {
            said(&serde_json::from_str(&pm_model::json::to_canonical_string(v)).unwrap_or_default())
        }
        (None, None) => "Deleted".into(),
    };
    let gap = |c: &Conflict| {
        let (side, gap) = match (&c.ours, &c.theirs) {
            (Some(gap), _) => (Side::Mine, gap),
            (_, gap) => (Side::Theirs, gap.as_ref()?),
        };
        let number = |key| gap.get(key).and_then(pm_model::Value::as_f64);
        Some(Gap { side, at: number("at")?, by: number("by")?, gaps: number("gaps")? as usize })
    };
    let one = |c: &Conflict| {
        let place = match (&c.object, &c.composition) {
            (Some(object), Some(composition)) if object != composition => format!("{object} · {composition}"),
            (Some(one), _) | (None, Some(one)) => one.clone(),
            (None, None) => "Project".into(),
        };
        let (what, mine, theirs) = match c.kind {
            ConflictKind::Changed
            | ConflictKind::SameTime
            | ConflictKind::Invalid
            | ConflictKind::Cycle
            | ConflictKind::Moved => {
                (c.property.clone(), value(&c.ours, &c.said[0]), value(&c.theirs, &c.said[1]))
            }
            ConflictKind::Deleted | ConflictKind::Missing => {
                let side = |v: &Option<pm_model::Value>| if v.is_some() { "Changed" } else { "Deleted" };
                (c.property.clone(), side(&c.ours).into(), side(&c.theirs).into())
            }
            ConflictKind::Gap => {
                let side = |said: &Option<String>| said.clone().unwrap_or_default();
                (Some("Later Clips".into()), side(&c.said[0]), side(&c.said[1]))
            }
        };
        let gap = gap(c).filter(|_| c.kind == ConflictKind::Gap);
        let what = what.unwrap_or_else(|| "Everything in It".into());
        Clash { keys: vec![Key::Project(c.id.clone())], place, what, mine, theirs, gap }
    };
    let mut project: Vec<Clash> = vec![];
    let mut rest: Vec<&Conflict> = conflicts.project.iter().collect();
    while !rest.is_empty() {
        let first = rest.remove(0);
        let mut clash = one(first);
        if let Some(name) = of_axes(first) {
            // Both axes of one value are one thing to choose.
            let (mut axes, others): (Vec<_>, Vec<_>) =
                rest.into_iter().partition(|c| c.file == first.file && of_axes(c) == Some(name));
            rest = others;
            axes.push(first);
            axes.sort_by(|a, b| a.property.cmp(&b.property));
            clash.what = name.to_owned();
            if axes.len() > 1 {
                let all: Vec<Clash> = axes.into_iter().map(one).collect();
                let side = |side: fn(&Clash) -> &String| {
                    let mut values: Vec<&str> = all.iter().map(|c| side(c).as_str()).collect();
                    values.dedup();
                    values.join(", ")
                };
                (clash.mine, clash.theirs) = (side(|c| &c.mine), side(|c| &c.theirs));
                clash.keys = all.into_iter().flat_map(|c| c.keys).collect();
            }
        }
        project.push(clash);
    }
    let fonts = conflicts.fonts.iter().map(|c| {
        let side = |face: &LockedFace| match face {
            LockedFace::System { .. } => "Apple’s own".to_owned(),
            LockedFace::File(_) => "A font file".to_owned(),
        };
        Clash {
            keys: vec![Key::Font(font_clash(c))],
            place: "Fonts".into(),
            what: format!("{} {}", c.family, c.style),
            mine: side(&c.ours),
            theirs: side(&c.theirs),
            gap: None,
        }
    });
    project.into_iter().chain(files(&conflicts.extensions)).chain(fonts).collect()
}
/// The files of extensions that both sides changed.
pub fn files(extensions: &[(Extension, Vec<pm_ext_history::Clash>)]) -> impl Iterator<Item = Clash> {
    let side = |file: &Option<pm_ext_history::File>| match file {
        Some(file) => match std::str::from_utf8(&file.data) {
            Ok(text) => counted(text.lines().count(), "line"),
            Err(_) => bytes(file.data.len() as u64),
        },
        None => "Deleted".into(),
    };
    extensions.iter().flat_map(move |(extension, clashes)| {
        clashes.iter().map(move |c| Clash {
            keys: vec![Key::Extension(c.id.clone())],
            place: called(extension.id.as_str()),
            what: c.path.clone(),
            mine: side(&c.ours),
            theirs: side(&c.theirs),
            gap: None,
        })
    })
}
/// Adds what the person chose to what the next pull is told.
pub fn answer(answers: &mut Answers, choices: Choices) {
    for (key, side) in choices {
        let mine = side == Side::Mine;
        match key {
            Key::Project(id) => {
                let choice = if mine { project_merge::Choice::Ours } else { project_merge::Choice::Theirs };
                answers.project.insert(id, choice);
            }
            Key::Extension(id) => {
                let choice = if mine { pm_ext_history::Choice::Ours } else { pm_ext_history::Choice::Theirs };
                answers.extensions.insert(id, choice);
            }
            Key::Font(id) => {
                let side = if mine { shared::Side::Ours } else { shared::Side::Theirs };
                answers.fonts.insert(id, side);
            }
        }
    }
}
/// Why a file of the project isn't on this Mac.
pub fn not_here(file: &NotHere) -> String {
    match &file.why {
        Fetched::Drive(by) => match &by.user {
            Some(who) => format!("On {} drive", whose(&who.name)),
            None => "On someone else’s drive".into(),
        },
        Fetched::Removed => "Taken out of the cloud".into(),
        Fetched::NotShared => "Never shared".into(),
        Fetched::Unreadable => "Can’t be read".into(),
        Fetched::Here(_) | Fetched::Own(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn moved(axis: &str, ours: f64, theirs: f64) -> Conflict {
        Conflict {
            id: axis.into(),
            kind: ConflictKind::Changed,
            file: "comps/c/layers/a.json".into(),
            path: ["value".into(), "p".into(), format!("position.{axis}").into()].into(),
            base: None,
            ours: Some(ours.into()),
            theirs: Some(theirs.into()),
            composition: Some("Main".into()),
            object: Some("Headline".into()),
            property: Some(format!("Position {}", axis.to_uppercase())),
            said: [None, None],
            chosen: None,
        }
    }
    #[test]
    fn both_axes_are_one_thing_to_choose_and_one_is_itself() {
        let two = Conflicts { project: vec![moved("y", 540., 600.), moved("x", 960., 960.)], ..Default::default() };
        let clash = &clashes(&two)[..];
        assert_eq!(clash.len(), 1);
        let clash = &clash[0];
        assert_eq!((&*clash.what, &*clash.mine, &*clash.theirs), ("Position", "960, 540", "960, 600"));
        assert_eq!(clash.keys, [Key::Project("x".into()), Key::Project("y".into())]);
        let one = Conflicts { project: vec![moved("y", 540., 600.)], ..Default::default() };
        assert_eq!((&*clashes(&one)[0].what, &*clashes(&one)[0].mine), ("Position", "540"));
    }
    #[test]
    fn what_a_guest_brought_has_no_change_to_undo() {
        let asked = |brought| {
            let id = pm_cloud_client::wire::ExtensionCloudId::new("ext_00000000-0000-4000-8000-000000000001").unwrap();
            let tree = pm_cloud_client::wire::Sha1(pm_ext_history::ObjectId::from_hex("1".repeat(40).as_bytes()).unwrap());
            let name = pm_cloud_client::wire::ExtensionId::new("soft-glow").unwrap();
            let extension = Extension { cloud_id: id, id: name, tree };
            words(&Question::GuestChange { extension, by: vec![].into(), guests: vec![], brought }).unwrap()
        };
        assert_eq!(asked(false).other, Some(("Undo Change", Say::UndoChange)));
        assert!(asked(false).text.contains("library’s version again"));
        assert_eq!(asked(true).other, None);
        assert!(!asked(true).text.contains("library’s version again") && asked(true).title.ends_with(" to the Library?"));
    }
    #[test]
    fn one_from_the_workspace_itself_is_no_copy() {
        let joining = |n: u32, can_keep_together, itself| {
            let extension = super::super::fake_project::extension(n, "glow");
            Joining { extension, can_keep_together, itself }
        };
        let (itself, choice, copy) = (joining(1, false, true), joining(2, true, false), joining(3, false, false));
        let shown = joins("Studio", std::slice::from_ref(&itself));
        assert!(shown.options.is_empty() && !shown.text.contains("copy"), "{}", shown.text);
        assert!(joins("Studio", std::slice::from_ref(&copy)).text.contains("a copy of its own"));
        assert_eq!(joins("Studio", &[itself, choice, copy]).options.len(), 2);
    }
    #[test]
    fn what_the_app_shows_is_said_before_the_value() {
        let mut opacity = moved("x", 80., 45.);
        opacity.said = [Some("80%".into()), None];
        opacity.theirs = None;
        let clash = &clashes(&Conflicts { project: vec![opacity], ..Default::default() })[0];
        assert_eq!((&*clash.mine, &*clash.theirs), ("80%", "Deleted"));
    }
}
