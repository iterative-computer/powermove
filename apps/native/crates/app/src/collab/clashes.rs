//! What two people changed at once. It stands first in the panel of what
//! brings the two together, a pull or a merge: a pair of pictures each, how it
//! looks with the one's and with the other's, and the person presses the one to
//! keep. Nothing is chosen until it is pressed, and what was stays chosen when
//! the panel is closed and opened again.
use super::{
    asking,
    changes_panel::called,
    compared::{self, Item},
    conflict_sheet::{Between, Choices, Clash, Key, Side},
};
use crate::versions::{State, Versions};
use pm_cloud_client::shared::{Conflicts, lock::lists_together};
use pm_kernel::{
    project_changes::{About, Change, Kind, Shows},
    project_merge::{self, Choice},
};
use pm_project_history::{BranchId, Files, ObjectId, ProjectHistory};
use pm_shell::{avatar::Person, versions::Row};
use std::{collections::BTreeMap, sync::Arc};

/// Whose one side of a clash is, and what it goes by.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Whose {
    people: Vec<Person>,
    called: String,
}
/// Who may have made what, and what the two sides are called.
pub(super) struct Naming<'a> {
    pub me: Option<Person>,
    /// Who else did, by the cloud.
    pub by: &'a [Person],
    /// The two branches of a merge, the one it goes into first.
    pub branches: Option<[String; 2]>,
}
impl Naming<'_> {
    /// Both sides of a clash in a file that `authors` changed: branches are
    /// nobody's.
    fn of(&self, authors: &[Vec<String>; 2]) -> [Whose; 2] {
        if let Some(branches) = &self.branches {
            return branches.clone().map(|called| Whose { people: vec![], called });
        }
        let me: Vec<Person> = self.me.iter().cloned().collect();
        let own = Whose { people: me.clone(), called: "You".into() };
        let theirs = &authors[1];
        let people: Vec<Person> = theirs.iter().filter_map(|name| self.by.iter().find(|one| one.name == *name)).cloned().collect();
        if !people.is_empty() {
            return [own, Whose { called: called(&people), people }];
        }
        let mine = self.me.as_ref().is_some_and(|me| theirs.contains(&me.name));
        if mine {
            return [Whose { called: "This Mac".into(), ..own }, Whose { people: me, called: "Your Other Mac".into() }];
        }
        let called = if self.by.is_empty() { "Someone".into() } else { called(self.by) };
        [own, Whose { people: self.by.to_vec(), called }]
    }
}

/// The clashes of a pull or a merge, and what is chosen of them.
#[derive(Debug, Default)]
pub struct Asks {
    clashes: Vec<Clash>,
    /// Who changed the file of each last, on either side.
    authors: Vec<[Vec<String>; 2]>,
    whose: Vec<[Whose; 2]>,
    chosen: Vec<Option<Side>>,
    between: Option<Between>,
    /// Over their rows, where the panel's own title says something else.
    pub heading: Option<&'static str>,
}
impl Asks {
    pub(super) fn new(clashes: Vec<Clash>, authors: Vec<[Vec<String>; 2]>) -> Self {
        let whose = vec![Default::default(); clashes.len()];
        Self { chosen: vec![None; clashes.len()], whose, authors, clashes, ..Self::default() }
    }
    pub fn len(&self) -> usize {
        self.clashes.len()
    }
    pub(super) fn name(&mut self, naming: &Naming) {
        self.whose = self.authors.iter().map(|authors| naming.of(authors)).collect();
        let names: Vec<String> = naming.by.iter().map(|one| one.name.clone()).collect();
        self.between = Some(naming.branches.as_ref().map_or_else(|| Between::people(&names), Between::branches));
        self.heading = naming.branches.is_some().then_some("Both changed");
    }
    /// The next one nothing was chosen for, from the `at`th on.
    pub fn open_from(&self, at: usize) -> Option<usize> {
        let all = self.len();
        (0..all).map(|by| (at + by) % all).find(|at| self.chosen[*at].is_none())
    }
    pub fn all_chosen(&self) -> bool {
        self.chosen.iter().all(Option::is_some)
    }
    pub fn any_chosen(&self) -> bool {
        self.chosen.iter().any(Option::is_some)
    }
    pub fn choose(&mut self, at: usize, side: Side) -> Option<&Clash> {
        *self.chosen.get_mut(at)? = Some(side);
        self.clashes.get(at)
    }
    pub(super) fn choices(&self) -> Choices {
        let chosen = self.clashes.iter().zip(&self.chosen);
        chosen.flat_map(|(clash, side)| clash.keys.iter().filter_map(move |key| Some((key.clone(), (*side)?)))).collect()
    }
    /// Said of the `at`th in the heading: what there is to do, and of a gap
    /// what it is.
    pub fn about(&self, at: usize) -> Option<String> {
        let gap = self.clashes.get(at)?.gap.as_ref();
        Some(self.between.as_ref().zip(gap).map_or_else(|| "Choose which to keep.".into(), |(between, gap)| between.about(gap)))
    }
    /// Puts whose each of `sides` is over it, and says what the pictures don't.
    pub fn label(&self, at: usize, sides: &mut [pm_shell::versions::Side]) {
        let clash = &self.clashes[at];
        let values = [&clash.mine, &clash.theirs];
        for (n, side) in sides.iter_mut().enumerate() {
            let (value, whose) = (values[n].clone(), &self.whose[at][n]);
            side.kept = Some(self.chosen[at] == Some([Side::Mine, Side::Theirs][n]));
            if clash.gap.is_some() {
                side.caption = value;
                continue;
            }
            (side.people, side.caption) = (whose.people.clone(), whose.called.clone());
            // A text can be read in the pictures, and where something stands seen.
            let read = matches!(&*clash.what, "Text" | "Position" | "Anchor") || matches!(side.shown, pm_shell::versions::Shown::Words(_));
            if values[0] != values[1] && !read {
                let lacks = std::mem::take(&mut side.note);
                side.note = if lacks.is_empty() { value } else { format!("{value}, {lacks}") };
            }
        }
    }
    /// The `at`th as a row: what it is of, and what is kept of it.
    pub fn row(&self, at: usize, change: &Change) -> Row {
        let clash = &self.clashes[at];
        let side = self.chosen[at].map(|side| usize::from(side == Side::Theirs));
        let said = side.map(|side| match clash.gap {
            Some(_) => [&clash.mine, &clash.theirs][side].clone(),
            None => self.whose[at][side].called.clone(),
        });
        if clash.gap.is_some() {
            return Row { icon: "film.stack".into(), name: clash.what.clone(), detail: said.unwrap_or_default() };
        }
        let detail = [Some(clash.what.clone()), said].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        Row { icon: compared::row(change).icon, name: change.name.clone(), detail }
    }
}
/// What was chosen of clashes that wait: of the merge of a branch, or of a pull.
#[derive(Debug, Default)]
pub struct Chosen(Vec<(Option<BranchId>, Clash, Side)>);
impl Chosen {
    pub(super) fn keep(&mut self, of: Option<BranchId>, clash: &Clash, side: Side) {
        self.0.retain(|(was_of, was, _)| (was_of, was) != (&of, clash));
        self.0.push((of, clash.clone(), side));
    }
    /// Puts it back where the very same clash is asked again.
    pub(super) fn restore(&self, of: Option<&BranchId>, asks: &mut Asks) {
        for (clash, chosen) in asks.clashes.iter().zip(&mut asks.chosen) {
            let was = self.0.iter().find(|(was_of, was, _)| was_of.as_ref() == of && was == clash);
            *chosen = chosen.or(was.map(|(.., side)| *side));
        }
    }
    /// They are answered, or there is nothing to answer any more.
    pub(super) fn forget(&mut self, of: Option<&BranchId>) {
        self.0.retain(|(was_of, ..)| was_of.as_ref() != of);
    }
}

/// Two versions that are brought together: each as it is, and the version it
/// is saved as.
pub(super) struct Two {
    pub base: Option<ObjectId>,
    pub ours: (State, ObjectId),
    pub theirs: (State, ObjectId),
}
/// What they come to.
pub(super) struct Together {
    /// Ours as it is, and with what comes in; ours where both changed it.
    pub states: [Option<State>; 2],
    pub asks: Asks,
    /// Of each clash the change that shows it.
    pub asked: Vec<Item>,
    /// What else comes in, and what else ours has that theirs doesn't, which
    /// is shown between the last version of both and ours.
    pub theirs: Vec<Change>,
    pub ours: Vec<Change>,
    pub own: [Option<State>; 2],
}
/// Reads them; `asked` are the clashes the cloud's merge stopped at, where it did.
pub(super) fn together(versions: &Versions, history: &ProjectHistory, two: Two, asked: Option<Conflicts>) -> Result<Together, String> {
    let base = two.base.map_or_else(|| State::Files(Arc::default()), State::Version);
    let three = [versions.files(&base)?, versions.files(&two.ours.0)?, versions.files(&two.theirs.0)?];
    let merged = |choices: &BTreeMap<String, Choice>| {
        project_merge::merge(&three[0], &three[1], &three[2], choices).map_err(|e| e.to_string())
    };
    let conflicts = match asked {
        Some(asked) => asked,
        None => Conflicts { project: merged(&BTreeMap::new())?.conflicts, ..Conflicts::default() },
    };
    let clashes = asking::clashes(&conflicts);
    let ids: Vec<Vec<String>> = clashes.iter().map(project_ids).collect();
    // Who changed each file on either side.
    let made = [two.ours.1, two.theirs.1].map(|to| if clashes.is_empty() { BTreeMap::new() } else { history.authors(two.base, to).unwrap_or_default() });
    let author = |ids: &Vec<String>| {
        let file = ids.first().and_then(|id| Some(&conflicts.project.iter().find(|one| one.id == *id)?.file));
        [0, 1].map(|side| file.and_then(|file| made[side].get(file)).cloned().unwrap_or_default())
    };
    let authors = ids.iter().map(author).collect();
    let all = |choice: &Choice| -> Result<State, String> {
        let choices = conflicts.project.iter().map(|one| (one.id.clone(), choice.clone())).collect();
        let mut files = merged(&choices)?.files;
        let [base, ours, theirs] = three.each_ref().map(|files| &**files);
        // What comes in is the other side's.
        let sides = if *choice == Choice::Ours { [base, ours, theirs] } else { [base, theirs, ours] };
        files.extend(lists_together(sides).map_err(|e| e.to_string())?);
        Ok(State::Files(Arc::new(files)))
    };
    let (with_ours, with_theirs) = (all(&Choice::Ours)?, all(&Choice::Theirs)?);
    let of = [two.ours.0, two.theirs.0];
    Ok(Together {
        asked: shown(versions, &three, &clashes, &ids)?,
        theirs: versions.changes(&of[0], &with_ours)?,
        ours: versions.changes(&of[1], &with_theirs)?,
        states: [Some(of[0].clone()), Some(with_ours)],
        own: [Some(base), Some(of[0].clone())],
        asks: Asks::new(clashes, authors),
    })
}
/// The change that shows each clash, between how it is with ours and with
/// theirs.
fn shown(versions: &Versions, three: &[Arc<Files>; 3], clashes: &[Clash], ids: &[Vec<String>]) -> Result<Vec<Item>, String> {
    let own: Vec<Vec<String>> = ids.iter().filter(|ids| !ids.is_empty()).cloned().collect();
    let (kept, others) = if own.is_empty() { (State::Open, vec![]) } else { Versions::both_ways(three, &own)? };
    let mut others = others.into_iter();
    let mut items = vec![];
    for (clash, ids) in clashes.iter().zip(ids) {
        let other = (!ids.is_empty()).then(|| others.next()).flatten();
        let best = match &other {
            Some(other) => {
                let changes = versions.changes(&kept, other)?;
                // The one of them that is seen best stands for it.
                compared::sorted(changes.into_iter().map(|change| Item::new(change, vec![], false)).collect()).into_iter().next()
            }
            None => None,
        };
        items.push(match best {
            Some(item) => Item { of: Some([Some(kept.clone()), other]), ..item },
            // No picture shows it: the pair is its two values.
            None => Item { of: Some([None, None]), ..Item::new(said_only(clash), vec![], false) },
        });
    }
    Ok(items)
}
/// The two values of the `at`th, for one no picture shows.
pub(super) fn values(asks: &Asks, at: usize) -> [String; 2] {
    let clash = &asks.clashes[at];
    [clash.mine.clone(), clash.theirs.clone()]
}
/// The ids of a clash in the project itself.
fn project_ids(clash: &Clash) -> Vec<String> {
    let ids = clash.keys.iter().filter_map(|key| match key {
        Key::Project(id) => Some(id.clone()),
        _ => None,
    });
    ids.collect()
}
fn said_only(clash: &Clash) -> Change {
    let about = match clash.keys.first() {
        Some(Key::Font(_)) => About::Fonts,
        Some(Key::Extension(_)) => About::Extensions,
        _ => About::Project,
    };
    Change {
        kind: Kind::Changed,
        about,
        layer_type: None,
        id: String::new(),
        name: clash.place.clone(),
        line: clash.what.clone(),
        said: vec![],
        parts: vec![],
        place: None,
        spans: [None; 2],
        shows: Shows::Look,
    }
}
/// The clashes of a review launch, whose pictures are made up.
pub(super) fn made_up(conflicts: &Conflicts, theirs: Option<&String>) -> (Asks, Vec<Item>) {
    let clashes = asking::clashes(conflicts);
    let item = |clash: &Clash| {
        let name = clash.place.split(" · ").next().unwrap_or_default();
        let mut change = said_only(clash);
        (change.about, change.spans, change.shows) = (About::Layer, [Some([2., 8.]); 2], Shows::Picture);
        change.layer_type = Some(if name == "Logo" { "image" } else { "text" }.into());
        (change.id, change.name) = (name.into(), name.into());
        Item::new(change, vec![], false)
    };
    let items = clashes.iter().map(item).collect();
    let authors = vec![[vec![], theirs.cloned().into_iter().collect()]; clashes.len()];
    (Asks::new(clashes, authors), items)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use pm_shell::avatar::Avatar;

    fn person(name: &str) -> Person {
        Person { name: name.into(), avatar: Avatar::Unknown }
    }
    pub fn clash(n: usize) -> Clash {
        Clash {
            keys: vec![Key::Project(format!("{n}"))],
            place: format!("Layer {n} · Main"),
            what: "Opacity".into(),
            mine: "80%".into(),
            theirs: "45%".into(),
            gap: None,
        }
    }
    /// `n` clashes of Robin, whose Mac this is, and Ana.
    pub fn asks(n: usize) -> (Asks, Vec<Item>) {
        let mut asks = Asks::new((0..n).map(clash).collect(), vec![[vec![], vec!["Ana".into()]]; n]);
        asks.name(&Naming { me: Some(person("Robin")), by: &[person("Ana")], branches: None });
        let item = |n| Item::new(Change { name: format!("Layer {n}"), ..said_only(&clash(n)) }, vec![], false);
        (asks, (0..n).map(item).collect())
    }
    /// A branch can differ from Main in nothing but the version of an extension
    /// it holds.
    #[test]
    fn a_version_a_branch_holds_comes_in_like_any_change() {
        use crate::versions::tests::{opened, titles};
        let dir = tempfile::tempdir().unwrap();
        let (_actor, versions) = opened(dir.path(), &titles("Hello"));
        let head = versions.history().head().unwrap().unwrap();
        let holds = |tree: u8, held: serde_json::Value| {
            let entry = serde_json::json!({"id": "deep-glow", "tree": format!("{tree:040x}"), "held": held});
            let list = serde_json::json!({"extensions": {"ext_0b7d9ad2-58a5-4b9c-8f1a-000000000001": entry}});
            let mut files = (*versions.files(&State::Version(head)).unwrap()).clone();
            files.insert("extensions.lock".into(), list.to_string().into_bytes());
            State::Files(Arc::new(files))
        };
        let base = serde_json::json!({"base": null});
        let come = |ours: State, theirs: State| {
            let come = together(&versions, versions.history(), Two { base: Some(head), ours: (ours, head), theirs: (theirs, head) }, None).unwrap();
            [come.theirs, come.ours].map(|changes| changes.into_iter().map(|change| change.line).collect::<Vec<_>>())
        };
        assert_eq!(come(State::Version(head), holds(2, base.clone())), [vec!["Deep Glow added".to_owned()], vec![]]);
        assert_eq!(come(holds(3, base.clone()), holds(2, base)), [["Deep Glow updated"], ["Deep Glow updated"]]);
    }
    #[test]
    fn nothing_is_chosen_until_it_is_pressed_and_every_one_is_asked() {
        let (mut asks, items) = asks(3);
        let sides = |asks: &Asks, at| {
            let mut sides = vec![pm_shell::versions::Side::default(); 2];
            asks.label(at, &mut sides);
            sides
        };
        let shown = sides(&asks, 0);
        assert!(shown.iter().all(|side| side.kept == Some(false)));
        assert_eq!(shown.iter().map(|side| (&*side.caption, &*side.note)).collect::<Vec<_>>(), [("You", "80%"), ("Ana", "45%")]);
        assert_eq!((asks.heading, asks.open_from(0), asks.any_chosen()), (None, Some(0), false));
        asks.choose(0, Side::Theirs);
        asks.choose(2, Side::Mine);
        assert_eq!((asks.open_from(2), asks.all_chosen(), asks.choices().len()), (Some(1), false, 2));
        let details: Vec<_> = items.iter().enumerate().map(|(n, item)| asks.row(n, &item.change).detail).collect();
        assert_eq!(details, ["Opacity · Ana", "Opacity", "Opacity · You"]);
        assert_eq!(sides(&asks, 0)[1].kept, Some(true));
        asks.choose(1, Side::Mine);
        assert!(asks.all_chosen() && asks.open_from(0).is_none());
    }
    #[test]
    fn what_was_chosen_is_there_again_for_the_very_same_clash() {
        let mut kept = Chosen::default();
        kept.keep(None, &clash(0), Side::Theirs);
        kept.keep(None, &clash(0), Side::Mine);
        kept.keep(None, &Clash { theirs: "50%".into(), ..clash(1) }, Side::Mine);
        let (mut asks, _) = asks(2);
        kept.restore(Some(&BranchId::default()), &mut asks);
        assert!(!asks.any_chosen(), "that was another merge's");
        kept.restore(None, &mut asks);
        // Ana has changed the other one since.
        assert_eq!(asks.chosen, [Some(Side::Mine), None]);
        kept.forget(None);
        assert!(kept.0.is_empty());
    }
    #[test]
    fn each_side_is_named_after_everybody_who_made_it() {
        let (robin, ana, kit) = (person("Robin"), person("Ana"), person("Kit"));
        let by = [ana, kit];
        let mut naming = Naming { me: Some(robin), by: &by, branches: None };
        let called = |naming: &Naming, ours: &[&str], theirs: &[&str]| {
            naming.of(&[ours, theirs].map(|names| names.iter().map(|name| name.to_string()).collect())).map(|whose| (whose.called, whose.people.len()))
        };
        let is = |a: &str, n, b: &str, m| [(a.to_owned(), n), (b.to_owned(), m)];
        assert_eq!(called(&naming, &[], &["Kit"]), is("You", 1, "Kit", 1));
        assert_eq!(called(&naming, &[], &["Kit", "Robin", "Ana"]), is("You", 1, "Kit and Ana", 2));
        assert_eq!(called(&naming, &[], &["Robin"]), is("This Mac", 1, "Your Other Mac", 1));
        assert_eq!(called(&naming, &[], &[]), is("You", 1, "Ana and Kit", 2));
        naming.branches = Some(["Main".into(), "Warm Evening".into()]);
        assert_eq!(called(&naming, &["Ana"], &["Nobody"]), is("Main", 0, "Warm Evening", 0));
    }
}
