//! The versions of an extension the project holds in place of its library's:
//! each branch has its own, and what loads is the one of the branch that is
//! open.
use super::{
    interrupted::{STEPS, What, layers_of, run},
    *,
};
use pm_cloud_client::shared::{Earlier, GoBack, Sends, WentBack};
use pm_ext_history::{Choice, History, origin::Origin};
use pm_project_history::BranchId;

/// Glow in three places far enough apart to merge.
fn glow(one: &str, two: &str, three: &str) -> String {
    format!("// {one}\n\n\n\n// {two}\n\n\n\n// {three}\n")
}
/// Sam's Glow is the library's in "a"; the project holds one of its own on
/// Main and another on Short, both pushed. Sam is on Short.
fn held() -> Pair {
    let p = pair("held", &[layer("a", Some("glow.look")), layer("b", None)], |mac| {
        mac.extension("glow", &[("index.js", &glow("library", "", ""))]);
    });
    p.one.holds(&glow("Main", "", ""));
    p.one.push_as(None, yes_to_guests);
    p.one.branch_off("Short");
    p.one.change_extension("glow", "index.js", &glow("Short", "", ""));
    p.one.push_as(None, yes_to_guests);
    p
}
impl Desk {
    /// The project holds a Glow of its own, made from the library's newest.
    fn holds(&self, text: &str) {
        let id = self.hold("glow", text);
        let history = History::new(&self.profile);
        let key = pm_ext_history::key(&self.profile.join("extensions/glow"), "glow");
        let project = &self.here.mac.project;
        let from = |registry: &Registry| history.line(&key, registry.workspace(project).unwrap());
        let held = history.lock().unwrap();
        Registry::change(&self.profile, &held, |registry| {
            let from = from(registry)?.unwrap().to_string();
            registry.put_copy(project, id.as_str(), "glow", Some(&from))
        })
        .unwrap();
    }
    /// The files of `id` that load.
    fn runs(&self, id: &str) -> Option<String> {
        let registry = Registry::read(&self.profile).unwrap();
        let project = &self.here.mac.project;
        let away = registry.away(project);
        let mut roots = uses::library_roots(&self.profile);
        roots.extend(project_roots(&self.profile, project));
        let found = uses::installed(&roots).remove(id).filter(|_| !away.contains(id))?;
        Some(fs::read_to_string(found.directory.join("index.js")).unwrap())
    }
    /// What branch `name` says of `id`: the text of its version, where that
    /// is here.
    fn locked(&self, name: &str, id: &str) -> Option<String> {
        let history = self.history();
        let list = list(&history, history.newest_on(&self.called(name)).unwrap().unwrap());
        let (cloud_id, entry) = list["extensions"].as_object().unwrap().iter().find(|(_, entry)| entry["id"] == id)?;
        let folder = self.profile.join("project-extensions").join(&self.here.mac.project).join(cloud_id).join(id);
        let tree = pm_ext_history::ObjectId::from_hex(entry["tree"].as_str().unwrap().as_bytes()).unwrap();
        let files = History::new(&self.profile).files(&pm_ext_history::key(&folder, id), tree).ok()?;
        Some(String::from_utf8(files["index.js"].data.clone()).unwrap())
    }
    fn signed_out<T>(&mut self, does: impl FnOnce(&Self) -> T) -> T {
        let nobody = Account { id: String::new(), name: String::new() };
        let account = std::mem::replace(&mut self.here.account, nobody);
        let done = does(self);
        self.here.account = account;
        done
    }
    /// Whether what loads of `id` runs with full access.
    fn trusts(&self, id: &str) -> bool {
        let registry = Registry::read(&self.profile).unwrap();
        let found = registry.outside(&self.here.mac.project).into_iter().find(|x| x.id == id).unwrap();
        !found.sandboxed && Origin::of(&found.folder).may_run([]) == Ok(pm_ext_history::origin::Runs::Freely)
    }
}

#[test]
fn a_branch_loads_the_version_it_holds() {
    let mut p = held();
    let (main, short) = (glow("Main", "", ""), glow("Short", "", ""));
    let there_and_back = |desk: &Desk| {
        for (name, says) in [("Main", &main), ("Short", &short)] {
            desk.switch(name);
            assert_eq!(desk.runs("glow").as_ref(), Some(says), "{name}");
            assert!(desk.trusts("glow"), "{name}");
        }
    };
    there_and_back(&p.one);
    p.one.signed_out(there_and_back);
    // Going there and back is no change of anybody's.
    for name in ["Main", "Short"] {
        p.one.switch(name);
        assert_eq!((p.one.state().ahead, p.one.state().behind.count()), (0, 0), "{name}");
    }
    assert_eq!(p.sam.library("glow", "index.js"), glow("library", "", ""));

    // One that uses the library's again does so, and the other still doesn't.
    let id = ExtensionCloudId::new(list(&p.one.history(), p.one.history().head().unwrap().unwrap())["extensions"].as_object().unwrap().keys().next().unwrap().clone()).unwrap();
    p.one.shared(|shared| shared.use_newest(&id)).unwrap();
    p.one.push_as(None, yes_to_guests);
    p.one.signed_out(|desk| {
        desk.switch("Main");
        assert_eq!(desk.runs("glow"), Some(main.clone()));
        desk.switch("Short");
        assert_eq!(desk.runs("glow"), Some(glow("library", "", "")));
    });
}

#[test]
fn an_edit_to_a_copy_stays_on_the_branch_it_was_made_on() {
    let mut p = held();
    let edited = glow("Short, edited", "", "");
    p.one.change_extension("glow", "index.js", &edited);
    p.one.signed_out(|desk| {
        desk.switch("Main");
        assert_eq!(desk.runs("glow"), Some(glow("Main", "", "")));
        assert_eq!(desk.locked("Short", "glow").as_ref(), Some(&edited));
        desk.switch("Short");
    });
    assert_eq!(p.one.runs("glow").as_ref(), Some(&edited));
    assert_eq!(p.one.state().ahead, 1);
    p.one.push_as(None, yes_to_guests);
    // Ada has each of them, in the right place.
    p.two.pull();
    p.two.state();
    assert_eq!(p.two.runs("glow"), Some(glow("Main", "", "")));
    for (name, says) in [("Short", edited), ("Main", glow("Main", "", ""))] {
        p.two.switch(name);
        assert_eq!(p.two.runs("glow"), Some(says), "{name}");
    }
}

#[test]
fn a_guest_goes_back_to_what_everyone_has() {
    let mut p = pair("guest", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", &glow("library", "", ""))]);
    });
    p.two.branch_off("Short");
    let hers = glow("library", "Ada's", "");
    p.two.change_extension("glow", "index.js", &hers);
    p.two.push();
    p.two.signed_out(|desk| {
        for (name, says) in [("Main", &glow("library", "", "")), ("Short", &hers), ("Main", &glow("library", "", ""))] {
            desk.switch(name);
            assert_eq!(desk.runs("glow").as_ref(), Some(says), "{name}");
        }
    });
    assert_eq!((p.two.state().ahead, p.two.state().behind.count()), (0, 0));

    // Sam looks at it without saying yes to it, and Main's runs as before.
    p.one.holds(&glow("Main", "", ""));
    p.one.push_as(None, yes_to_guests);
    p.one.state();
    for (name, says, trusts) in [("Short", &hers, false), ("Main", &glow("Main", "", ""), true), ("Short", &hers, false)] {
        p.one.switch(name);
        assert_eq!((p.one.runs("glow").as_ref(), p.one.trusts("glow")), (Some(says), trusts), "{name}");
    }
    // What the others do to Main's afterwards is added to Main's.
    p.two.pull();
    p.two.change_extension("glow", "index.js", &glow("Main", "", "Ada's"));
    p.two.push();
    p.one.switch("Main");
    p.one.pull();
    assert_eq!(p.one.runs("glow"), Some(glow("Main", "", "Ada's")));
}

#[test]
fn a_merge_brings_both_edits_of_a_copy() {
    let mut p = held();
    p.one.change_extension("glow", "index.js", &glow("Main", "", "Short's"));
    p.one.push_as(None, yes_to_guests);
    p.one.switch("Main");
    p.one.change_extension("glow", "index.js", &glow("Main", "Main's", ""));
    p.one.signed_out(|desk| {
        let done = desk.merge("Short", "Main", &Answers::default());
        assert!(matches!(done, Pulled::Done(_)), "{done:?}");
        assert_eq!(desk.runs("glow"), Some(glow("Main", "Main's", "Short's")));
        assert_eq!(desk.locked("Main", "glow"), desk.runs("glow"));
        // Both changed one place: it is asked, and nothing changed yet.
        desk.change_extension("glow", "index.js", &glow("Main", "Main's", "Main again"));
        desk.switch("Short");
        desk.change_extension("glow", "index.js", &glow("Main", "", "Short again"));
        let Pulled::Ask(asked) = desk.merge("Short", "Main", &Answers::default()) else { panic!("not asked") };
        let Question::Conflicts(conflicts) = &asked.question else { panic!("{asked:?}") };
        assert_eq!(conflicts.extensions.len(), 1, "{conflicts:?}");
        assert_eq!((desk.branch().as_str(), desk.runs("glow")), ("Short", Some(glow("Main", "", "Short again"))));
        let theirs = |clash: &pm_ext_history::Clash| (clash.id.clone(), Choice::Theirs);
        let answers = Answers { extensions: conflicts.extensions[0].1.iter().map(theirs).collect(), ..Answers::default() };
        let done = desk.merge("Short", "Main", &answers);
        assert!(matches!(done, Pulled::Done(_)), "{done:?}");
        assert_eq!(desk.runs("glow"), Some(glow("Main", "", "Short again")));
    });
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    assert_eq!(p.two.runs("glow"), p.one.runs("glow"));
}

#[test]
fn a_version_that_isnt_here_is_said_and_no_other_loads() {
    let mut p = held();
    // Ada hears of the branch, and goes there without the cloud.
    p.two.pull();
    p.two.state();
    let missing = p.two.signed_out(|desk| {
        let missing = desk.switch("Short").missing;
        assert_eq!(desk.runs("glow"), None);
        desk.edit(|project| layers_of(project, "b", "Ada's"));
        desk.switch("Main");
        assert_eq!(desk.runs("glow"), Some(glow("Main", "", "")));
        desk.switch("Short");
        missing
    });
    assert_eq!(missing.iter().map(|id| id.as_str()).collect::<Vec<_>>(), ["glow"]);
    // It says the same as before, and there is nothing of Ada's in it.
    p.two.pull();
    assert_eq!(p.two.runs("glow"), Some(glow("Short", "", "")));
    p.two.push();
    p.one.pull();
    same(&p.one, &p.two);
    assert_eq!(p.one.runs("glow"), Some(glow("Short", "", "")));
}

/// A quit at any step of a switch: the next launch has what its branch says.
#[test]
fn a_copy_is_its_branchs_after_a_quit_at_any_step() {
    let mut p = held();
    for at in 1..STEPS {
        if p.one.branch() != "Main" {
            p.one.switch("Main");
        }
        let mine = glow("Main", &format!("{at}"), "");
        p.one.change_extension("glow", "index.js", &mine);
        let (file, short) = (p.one.file(), p.one.called("Short"));
        let ran = run(&mut p.one, What::Quit, at, None, |_| false, |shared| shared.switch(&short));
        drop(p.one);
        p.one = p.sam.open(&file);
        p.one.shared(|shared| shared.finish_pull()).unwrap();
        let says = |name: &str| if name == "Main" { mine.clone() } else { glow("Short", "", "") };
        let step = ran.at().to_owned();
        for _ in 0..2 {
            let on = p.one.branch();
            assert_eq!(p.one.runs("glow"), Some(says(&on)), "{step}, on {on}");
            p.one.switch(if on == "Main" { "Short" } else { "Main" });
        }
        let on = p.one.branch();
        assert_eq!(p.one.runs("glow"), Some(says(&on)), "{step}, on {on} again");
        if !ran.happened {
            assert!(at > 4, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}

/// What was asked for on one branch is never done to another.
#[test]
fn a_push_asked_for_on_one_branch_never_sends_another() {
    let mut p = pair("asked", &[layer("a", None), layer("b", None)], |_| {});
    p.two.branch_off("Short");
    p.two.edit(|project| layers_of(project, "a", "Short's"));
    p.two.switch("Main");
    p.two.edit(|project| layers_of(project, "b", "Main's"));
    // Someone went to Short before its turn came.
    p.two.here.on = Some(BranchId::default());
    p.two.switch("Short");
    let answers = Answers::default();
    let refused = [
        p.two.shared(|shared| shared.push(Push { answers: &answers, workspace: None })).map(drop),
        p.two.shared(|shared| shared.pull(Pull { answers: &answers })).map(drop),
        p.two.shared(|shared| shared.make_branch("New", None)).map(drop),
    ];
    for refused in refused {
        let why = refused.unwrap_err().to_string();
        assert!(why.contains("“Main”") && why.contains("“Short”"), "{why}");
    }
    p.two.here.on = None;
    assert_eq!(p.two.state().presence, pm_cloud_client::shared::Presence::OnlyHere, "Short is still Ada's alone");
    assert_eq!(p.two.branches(), ["Main", "Short"]);
    p.two.switch("Main");
    p.two.here.on = Some(BranchId::default());
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.branches(), ["Main"]);
}

#[test]
fn a_name_two_branches_have_is_never_guessed() {
    let mut p = pair("names", &[layer("a", None)], |_| {});
    p.one.branch_off("Short");
    p.one.push();
    p.two.signed_out(|desk| desk.branch_off("Short"));
    p.two.edit(|project| layers_of(project, "a", "Ada's"));
    p.two.switch("Main");
    p.two.state();
    let history = p.two.history();
    let ids = |by: &str| {
        let all = history.branches().unwrap();
        let named = all.into_iter().filter(|b| b.name == "Short" && b.made_by.as_deref() == Some(by));
        named.map(|b| b.id.to_string()).collect::<Vec<_>>()
    };
    let (sams, adas) = (ids("Sam"), ids("Ada"));
    assert_eq!((sams.len(), adas.len()), (1, 1), "{:?}", history.branches());

    let call = |args: Value| {
        p.two.here.shared(By::Agent, |shared| Ok(pm_compat_runner::shared_tools::call(shared, "change_branch", &args))).unwrap()
    };
    for args in [json!({ "op": "switch", "branch": "short" }), json!({ "op": "merge", "branch": "Short", "into": "Main" })] {
        let why = call(args).unwrap_err().to_string();
        assert!(why.contains(&sams[0]) && why.contains(&adas[0]) && why.contains("Sam") && why.contains("Ada"), "{why}");
        assert_eq!(p.two.branch(), "Main");
    }
    for id in [&adas[0], &sams[0]] {
        let said = call(json!({ "op": "switch", "branch": id })).unwrap();
        assert_eq!((said["branch"].as_str(), said["id"].as_str()), (Some("Short"), Some(id.as_str())), "{said}");
        assert_eq!(history.branch().unwrap().as_str(), id);
    }
    let shown = pm_compat_runner::shared_tools::branches(&history).unwrap();
    let mut by: Vec<_> = shown["branches"].as_array().unwrap().iter().map(|b| b["madeBy"].as_str().unwrap_or("")).collect();
    by.sort_unstable();
    assert_eq!(by, ["", "Ada", "Sam"], "{shown}");
}

impl Desk {
    /// The window after `call`: what loads follows the document.
    fn steps_to(&self, call: HistoryCall) {
        self.does(call);
        self.follows();
    }
    fn follows(&self) {
        self.shared(|shared| shared.loads_follow()).unwrap();
    }
    /// Has line `n` of the Glow that loads say `text` when the project gets to
    /// step `at` from now. Its whole text then comes back.
    fn changes_glow_at(&self, at: usize, n: usize, text: &str) -> Arc<Mutex<String>> {
        let (file, text) = (project_folder(self, &self.glow_id()).join("index.js"), format!("// {text}"));
        let wrote = Arc::<Mutex<String>>::default();
        let says = wrote.clone();
        self.steps.at(at, move || {
            let now = fs::read_to_string(&file).unwrap();
            let mut lines: Vec<_> = now.lines().collect();
            lines[n] = &text;
            let now = lines.join("\n") + "\n";
            fs::write(&file, &now).unwrap();
            *says.lock().unwrap() = now;
        });
        wrote
    }
}

/// Glow has `main` on Main and `short` on Short, both made from one. Sam merges
/// Short into Main and Ada Main into Short, neither with the other's merge,
/// and both are left with `both`: Main's where that is asked.
fn both_ways(main: &str, short: &str, both: &str) -> Pair {
    let p = held();
    p.one.change_extension("glow", "index.js", &glow("Main", "", ""));
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    p.two.state();
    p.two.switch("Short");
    p.two.change_extension("glow", "index.js", short);
    p.two.push();
    p.one.pull();
    p.one.switch("Main");
    p.one.change_extension("glow", "index.js", main);
    p.one.push_as(None, yes_to_guests);
    p.two.switch("Main");
    p.two.pull();
    p.two.switch("Short");
    for (desk, from, into, mains) in [(&p.one, "Short", "Main", Choice::Ours), (&p.two, "Main", "Short", Choice::Theirs)] {
        let mut answers = Answers::default();
        if let Pulled::Ask(asked) = desk.merge(from, into, &answers) {
            let Question::Conflicts(conflicts) = &asked.question else { panic!("{asked:?}") };
            for clash in &conflicts.extensions[0].1 {
                answers.extensions.insert(clash.id.clone(), mains.clone());
            }
            let done = desk.merge(from, into, &answers);
            assert!(matches!(done, Pulled::Done(_)), "{done:?}");
        }
        assert_eq!(desk.runs("glow").as_deref(), Some(both));
    }
    p
}
#[test]
fn what_was_taken_back_in_a_copy_after_merges_both_ways_stays_so() {
    let p = both_ways(&glow("Main's", "", ""), &glow("Main", "", "Short's"), &glow("Main's", "", "Short's"));
    p.one.change_extension("glow", "index.js", &glow("Main", "", "Short's"));
    p.one.push_as(None, yes_to_guests);
    p.two.push();
    p.one.switch("Short");
    p.one.pull();
    let done = p.one.merge("Short", "Main", &Answers::default());
    assert!(!matches!(done, Pulled::Ask(_)), "{done:?}");
    assert_eq!(p.one.runs("glow"), Some(glow("Main", "", "Short's")));
}
/// What both changed apart was settled the same way twice, and then taken
/// back on one side: nothing says which of the two it is to be.
#[test]
fn a_copy_settled_in_merges_both_ways_and_taken_back_is_asked() {
    let p = both_ways(&glow("Main's", "", ""), &glow("Short's", "", ""), &glow("Main's", "", ""));
    p.one.change_extension("glow", "index.js", &glow("Main", "", ""));
    p.one.push_as(None, yes_to_guests);
    p.two.push();
    p.one.switch("Short");
    p.one.pull();
    let done = p.one.merge("Short", "Main", &Answers::default());
    let Pulled::Ask(asked) = &done else { panic!("{done:?}") };
    let Question::Conflicts(conflicts) = &asked.question else { panic!("{asked:?}") };
    assert_eq!(conflicts.extensions.len(), 1, "{conflicts:?}");
    assert_eq!(p.one.locked("Main", "glow"), Some(glow("Main", "", "")));
}

/// Someone goes on with a copy while a switch is on its way.
#[test]
fn an_edit_to_a_copy_at_any_step_of_a_switch_stays_on_its_branch() {
    let p = held();
    let mut says = BTreeMap::from([("Main", glow("Main", "", "")), ("Short", glow("Short", "", ""))]);
    for at in 1..STEPS {
        if p.one.branch() != "Main" {
            p.one.switch("Main");
        }
        let short = p.one.called("Short");
        let wrote = p.one.changes_glow_at(at, 4, &at.to_string());
        p.one.shared(|shared| shared.switch(&short)).unwrap();
        let (steps, happened) = p.one.steps.end();
        let wrote = wrote.lock().unwrap().clone();
        for (name, text) in &mut says {
            if happened && wrote.contains(*name) {
                text.clone_from(&wrote);
            }
        }
        let step = format!("at {at}, {:?}", steps.get(at - 1));
        assert_eq!(p.one.branch(), "Short", "{step}");
        for name in ["Main", "Short"] {
            p.one.switch(if name == "Main" { "Main" } else { "Short" });
            assert_eq!(p.one.runs("glow").as_ref(), Some(&says[name]), "{step}, on {name}");
        }
        for name in ["Main", "Short"] {
            assert_eq!(p.one.locked(name, "glow").as_ref(), Some(&says[name]), "{step}, {name}");
        }
        if !happened {
            assert!(at > 4, "{steps:?}");
            return;
        }
    }
    panic!("more steps than that");
}

/// The same for a merge of a branch that changed the copy too.
#[test]
fn an_edit_to_a_copy_at_any_step_of_a_merge_is_kept() {
    let p = held();
    for at in 1..STEPS {
        if p.one.branch() == "Main" {
            p.one.switch("Short");
        }
        let done = p.one.merge("Main", "Short", &Answers::default());
        assert!(matches!(done, Pulled::Done(_) | Pulled::Nothing), "{done:?}");
        p.one.change_extension("glow", "index.js", &{
            let now = p.one.runs("glow").unwrap();
            let mut lines: Vec<_> = now.lines().map(str::to_owned).collect();
            lines[8] = format!("// Short {at}");
            lines.join("\n") + "\n"
        });
        p.one.switch("Main");
        p.one.changes_glow_at(at, 4, &format!("Main {at}"));
        let done = p.one.merge("Short", "Main", &Answers::default());
        let (steps, happened) = p.one.steps.end();
        let step = format!("at {at}, {:?}", steps.get(at - 1));
        assert!(matches!(done, Pulled::Done(_)), "{step}: {done:?}");
        if !happened {
            assert!(at > 4, "{steps:?}");
            return;
        }
        assert_eq!(p.one.runs("glow"), Some(glow("Short", &format!("Main {at}"), &format!("Short {at}"))), "{step}");
    }
    panic!("more steps than that");
}

/// The app quits in the middle of a switch and what it hadn't saved is lost;
/// the person then leaves the switch out.
#[test]
fn a_switch_left_out_loads_what_its_file_says() {
    let mut p = held();
    for at in 1..STEPS {
        if p.one.branch() != "Main" {
            p.one.switch("Main");
        }
        let mine = glow("Main", &format!("{at}"), "");
        p.one.change_extension("glow", "index.js", &mine);
        pm_cloud_client::shared::Mac::save(&p.one.here.mac).unwrap();
        let (file, short) = (p.one.file(), p.one.called("Short"));
        let ran = run(&mut p.one, What::Quit, at, None, |_| false, |shared| shared.switch(&short));
        let step = ran.at().to_owned();
        let journals = p.one.profile.join("journals");
        drop(p.one);
        fs::remove_dir_all(&journals).unwrap();
        p.one = p.sam.open(&file);
        p.one.shared(|shared| shared.set_aside()).unwrap();
        let says = |name: &str| if name == "Main" { mine.clone() } else { glow("Short", "", "") };
        for _ in 0..3 {
            let on = p.one.branch();
            assert_eq!(p.one.runs("glow"), Some(says(&on)), "{step}, on {on}");
            p.one.switch(if on == "Main" { "Short" } else { "Main" });
        }
        if !ran.happened {
            assert!(at > 4, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}

#[test]
fn undoing_a_merge_loads_what_was_there_before_it() {
    for titles in [false, true] {
        let p = held();
        if titles {
            p.one.sets("b", "Short's");
        }
        p.one.switch("Main");
        p.one.sets("a", "Main's");
        // Not said by any version yet.
        p.one.change_extension("glow", "index.js", &glow("Main", "Main's", ""));
        let done = p.one.merge("Short", "Main", &Answers::default());
        assert!(matches!(done, Pulled::Done(_)), "{done:?}");
        let both = glow("Short", "Main's", "");
        assert_eq!(p.one.runs("glow").as_ref(), Some(&both));
        assert_eq!(p.one.undo_label().as_deref(), Some("Merged Short"));
        p.one.steps_to(HistoryCall::Undo);
        assert_eq!(p.one.runs("glow"), Some(glow("Main", "Main's", "")));
        assert_eq!(p.one.undo_label().as_deref(), Some("Edit"));
        assert_eq!(names(&p.one.project())["b"], "b");
        p.one.steps_to(HistoryCall::Redo);
        assert_eq!(p.one.runs("glow").as_ref(), Some(&both));
        // What is done to it afterwards is there again after both.
        let more = glow("Short", "Main's", "more");
        p.one.change_extension("glow", "index.js", &more);
        p.one.steps_to(HistoryCall::Undo);
        assert_eq!(p.one.runs("glow"), Some(glow("Main", "Main's", "")));
        p.one.steps_to(HistoryCall::Redo);
        assert_eq!(p.one.runs("glow").as_ref(), Some(&more));
        // Undone, another branch still has its own, and this one its undo.
        p.one.steps_to(HistoryCall::Undo);
        p.one.switch("Short");
        assert_eq!(p.one.runs("glow"), Some(glow("Short", "", "")));
        p.one.switch("Main");
        assert_eq!(p.one.runs("glow"), Some(glow("Main", "Main's", "")));
        assert_eq!(p.one.locked("Main", "glow"), p.one.runs("glow"));
        // Merged again, it brings the extension again too.
        let done = p.one.merge("Short", "Main", &Answers::default());
        assert!(matches!(done, Pulled::Done(_)), "{done:?}");
        assert_eq!(p.one.runs("glow").as_ref(), Some(&both));
        assert_eq!(names(&p.one.project())["b"], if titles { "Short's" } else { "b" });
        p.one.steps_to(HistoryCall::Undo);
        assert_eq!(p.one.runs("glow"), Some(glow("Main", "Main's", "")));
    }
}

/// The agent asked on Main; what the switch brings afterwards is Short's.
#[test]
fn an_agents_switch_brings_what_only_that_branch_uses() {
    let mut p = pair("first", &[layer("a", None)], |_| {});
    p.one.branch_off("Short");
    p.sam.extension("rays", &[("index.js", "// rays")]);
    p.one.edit(|project| layers(project).as_array_mut().unwrap().push(layer("b", Some("rays.look"))));
    p.one.push_as(None, yes_to_guests);
    p.two.state();
    p.two.here.on = Some(BranchId::default());
    let args = json!({ "op": "switch", "branch": "Short" });
    let said = p.two.here.shared(By::Agent, |shared| Ok(pm_compat_runner::shared_tools::call(shared, "change_branch", &args)));
    let said = said.unwrap().unwrap();
    assert_eq!((&said["status"], &said["missing"]), (&json!("done"), &json!([])), "{said}");
    assert_eq!(p.two.runs("rays").as_deref(), Some("// rays"));
}

impl Desk {
    fn glow_id(&self) -> ExtensionCloudId {
        let all = pm_cloud_client::shared::Mac::uses(&self.here.mac, &Value::Null).unwrap().lock;
        let (id, _) = all["extensions"].as_object().unwrap().iter().find(|(_, entry)| entry["id"] == "glow").unwrap();
        ExtensionCloudId::new(id).unwrap()
    }
    /// The version whose Glow says `text`, of the copy's history or the
    /// library's.
    fn earlier(&self, own: bool, text: &str) -> Earlier {
        let (cloud_id, history) = (self.glow_id(), History::new(&self.profile));
        let folder = match own {
            true => project_folder(self, &cloud_id),
            false => self.profile.join("extensions/glow"),
        };
        let key = pm_ext_history::key(&folder, "glow");
        let log = history.log(&key, usize::MAX).unwrap();
        let says = |tree| history.files(&key, tree).unwrap()["index.js"].data == text.as_bytes();
        let version = log.iter().find(|version| says(version.tree)).unwrap().id;
        Earlier { cloud_id, id: ExtensionId::new("glow").unwrap(), key, version }
    }
    /// The version `to` of the project, as it is asked for now.
    fn back_to(&self, to: pm_project_history::ObjectId, extensions: Vec<Earlier>) -> GoBack {
        let mac = &self.here.mac;
        let published = mac.kernel.published(&mac.session.project).unwrap();
        let project = published.snapshot.root().unwrap().to_value();
        let file = published.path.clone().unwrap();
        let restore = self.history().restore(to, &project, &file, &published.media).unwrap();
        let at = (published.snapshot.doc_id, published.revision());
        GoBack { label: String::new(), to: Some((restore, at)), extensions }
    }
    fn uses_here(&self, extension: Earlier) -> WentBack {
        let to = GoBack { to: None, label: "Use the earlier “Glow”".into(), extensions: vec![extension] };
        let went = self.shared(|shared| shared.go_back(&to)).unwrap();
        assert!(went.not.is_empty(), "{went:?}");
        went
    }
}
fn project_folder(desk: &Desk, id: &ExtensionCloudId) -> PathBuf {
    desk.profile.join("project-extensions").join(&desk.here.mac.project).join(id.as_str()).join("glow")
}

/// The project and what it loads go back in one step, which one Undo takes
/// back.
#[test]
fn an_earlier_version_brings_its_extensions_in_the_same_step() {
    let mut p = held();
    p.one.switch("Main");
    p.one.sets("a", "Monday");
    pm_cloud_client::shared::Mac::save(&p.one.here.mac).unwrap();
    let monday = p.one.history().head().unwrap().unwrap();
    p.one.sets("a", "Tuesday");
    let tuesday = glow("Main", "Tuesday", "");
    p.one.change_extension("glow", "index.js", &tuesday);
    let to = p.one.back_to(monday, vec![p.one.earlier(true, &glow("Main", "", ""))]);
    let went = p.one.shared(|shared| shared.go_back(&to)).unwrap();
    assert_eq!((went.held.len(), went.not.len()), (1, 0));
    let is = |desk: &Desk, name: &str, text: &str| {
        assert_eq!((names(&desk.project())["a"].as_str(), desk.runs("glow").as_deref()), (name, Some(text)));
        assert!(desk.trusts("glow"));
    };
    let main = glow("Main", "", "");
    is(&p.one, "Monday", &main);
    p.one.steps_to(HistoryCall::Undo);
    is(&p.one, "Tuesday", &tuesday);
    p.one.steps_to(HistoryCall::Redo);
    is(&p.one, "Monday", &main);
    // It is this branch's, and stays that once the file is opened again.
    p.one.switch("Short");
    assert_eq!(p.one.runs("glow"), Some(glow("Short", "", "")));
    p.one.switch("Main");
    is(&p.one, "Monday", &main);
    let file = p.one.file();
    pm_cloud_client::shared::Mac::save(&p.one.here.mac).unwrap();
    drop(p.one);
    p.one = p.sam.open(&file);
    p.one.follows();
    is(&p.one, "Monday", &main);
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    assert_eq!(p.two.runs("glow").as_ref(), Some(&main));
}

/// The library is ahead of the list the project was last saved with, and the
/// version chosen is the one that list has.
#[test]
fn the_version_a_project_was_saved_with_is_held_too() {
    let p = pair("held", &[layer("a", Some("glow.look")), layer("b", None)], |mac| {
        mac.extension("glow", &[("index.js", "one")]);
    });
    p.one.branch_off("Short");
    p.sam.extension("glow", &[("index.js", "two")]);
    p.one.push();
    p.one.switch("Main");
    p.one.uses_here(p.one.earlier(false, "one"));
    assert_eq!(p.one.runs("glow").as_deref(), Some("one"));
    let going = |desk: &Desk| desk.state().going.iter().map(|one| one.what).collect::<Vec<_>>();
    assert_eq!(going(&p.one), [Sends::Held]);
    p.one.steps_to(HistoryCall::Undo);
    assert_eq!(going(&p.one), []);
    p.one.steps_to(HistoryCall::Redo);
    assert_eq!(going(&p.one), [Sends::Held]);
    for (name, says) in [("Short", "two"), ("Main", "one")] {
        p.one.switch(name);
        assert_eq!(p.one.runs("glow").as_deref(), Some(says), "{name}");
    }
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    assert_eq!(p.two.runs("glow").as_deref(), Some("one"));
    p.two.state();
    p.two.switch("Short");
    assert_eq!(p.two.runs("glow").as_deref(), Some("two"));
}

/// `one` holds the first version, then uses the library's again, and holds the
/// first once more. Whoever pulls loads the same every time.
fn held_again(one: &Desk, two: &Desk) {
    let id = one.glow_id();
    for (n, says) in ["one", "two", "one"].into_iter().enumerate() {
        match says {
            "one" => assert_eq!(one.uses_here(one.earlier(false, "one")).held.len(), 1),
            _ => drop(one.shared(|shared| shared.use_newest(&id)).unwrap()),
        }
        one.push_as(None, yes_to_all);
        two.pull();
        for (who, desk) in [("one", one), ("two", two)] {
            assert_eq!(desk.runs("glow").as_deref(), Some(says), "{who}, {n}");
            assert_eq!((desk.state().ahead, desk.state().behind.count()), (0, 0), "{who}, {n}");
        }
    }
}
#[test]
fn a_version_held_again_loads_for_a_guest() {
    let p = pair("held", &[layer("a", Some("glow.look"))], |mac| mac.extension("glow", &[("index.js", "one")]));
    p.sam.extension("glow", &[("index.js", "two")]);
    p.one.push();
    p.two.pull();
    assert_eq!(p.two.runs("glow").as_deref(), Some("two"));
    held_again(&p.one, &p.two);
}
#[test]
fn a_version_held_again_loads_for_a_member() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    sam.extension("glow", &[("index.js", "one")]);
    let one = sam.open(&sam.file("show.pmv", &project("show", &[layer("a", Some("glow.look"))])));
    join_team(&one, &studio, &["glow"]);
    let two = bo.receive(&studio, "show");
    sam.extension("glow", &[("index.js", "two")]);
    one.push();
    two.pull();
    assert_eq!(two.runs("glow").as_deref(), Some("two"));
    held_again(&one, &two);
}

/// It was asked for on Main, and the project went to Short before it began.
#[test]
fn an_earlier_version_is_never_put_on_another_branch() {
    let mut p = held();
    p.one.switch("Main");
    let monday = p.one.history().head().unwrap().unwrap();
    p.one.change_extension("glow", "index.js", &glow("Main", "Tuesday", ""));
    p.one.sets("a", "Tuesday");
    let to = p.one.back_to(monday, vec![p.one.earlier(true, &glow("Main", "", ""))]);
    let alone = GoBack { to: None, ..to.clone() };
    p.one.here.on = Some(BranchId::default());
    p.one.shared(|shared| {
        let there = shared.history.branches()?.into_iter().find(|branch| branch.name == "Short").unwrap().id;
        shared.switch(&there)
    })
    .unwrap();
    let was = p.one.project();
    for to in [&to, &alone] {
        assert!(p.one.shared(|shared| shared.go_back(to)).is_err());
        assert_eq!((p.one.project(), p.one.runs("glow")), (was.clone(), Some(glow("Short", "", ""))));
    }
    // Nor once it is on Main again and something else.
    p.one.here.on = None;
    p.one.switch("Main");
    assert!(p.one.shared(|shared| shared.go_back(&to)).is_err());
    assert_eq!(p.one.runs("glow"), Some(glow("Main", "Tuesday", "")));
}

#[test]
fn one_project_goes_back_and_the_library_stays() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    for text in ["one", "two", "three"] {
        sam.extension("glow", &[("index.js", text)]);
        let history = History::new(&sam.profile());
        let folder = sam.profile().join("extensions/glow");
        history.record(&pm_ext_history::key(&folder, "glow"), &folder, &pm_ext_history::Author::person(None), text).unwrap();
    }
    let desk = sam.open(&sam.file("alone.pmv", &project("alone", &[layer("a", Some("glow.look"))])));
    pm_cloud_client::shared::Mac::save(&desk.here.mac).unwrap();
    let (one, two) = (desk.earlier(false, "one"), desk.earlier(false, "two"));
    let held = || Registry::read(&desk.profile).unwrap().copy(&desk.here.mac.project, one.cloud_id.as_str()).cloned();
    desk.uses_here(one.clone());
    assert_eq!((desk.runs("glow").as_deref(), &*sam.library("glow", "index.js")), (Some("one"), "three"));
    assert!(desk.trusts("glow"));
    assert_eq!(held().unwrap().held, Some(one.version.to_string()));
    assert_eq!(Registry::read(&desk.profile).unwrap().outside(&desk.here.mac.project)[0].folder, project_folder(&desk, &one.cloud_id));
    assert!(Registry::read(&desk.profile).unwrap().outside("another").is_empty());

    // An edit made to the copy stays in its history when it goes to another
    // version, and what it was held from stays known.
    desk.change_extension("glow", "index.js", "mine");
    desk.uses_here(two);
    assert_eq!(desk.runs("glow").as_deref(), Some("two"));
    desk.earlier(true, "mine");
    assert_eq!(held().unwrap().held, Some(one.version.to_string()));
    // And back within the copy's own versions.
    desk.uses_here(desk.earlier(true, "one"));
    assert_eq!(desk.runs("glow").as_deref(), Some("one"));
    for text in ["two", "mine"] {
        desk.steps_to(HistoryCall::Undo);
        assert_eq!(desk.runs("glow").as_deref(), Some(text));
    }
    desk.steps_to(HistoryCall::Redo);
    assert_eq!(desk.runs("glow").as_deref(), Some("two"));

    // The library's again, which Undo takes back too.
    desk.shared(|shared| shared.follow_library(&one.cloud_id, "Use the newest “Glow”")).unwrap();
    assert_eq!((held(), desk.runs("glow").as_deref()), (None, Some("three")));
    desk.steps_to(HistoryCall::Undo);
    assert_eq!(desk.runs("glow").as_deref(), Some("two"));
    desk.steps_to(HistoryCall::Redo);
    assert_eq!((held(), desk.runs("glow").as_deref()), (None, Some("three")));
}
/// Going back is no way to accept what a guest changed.
#[test]
fn a_guests_version_put_back_is_still_nobodys_to_trust() {
    let p = held();
    p.one.switch("Main");
    let (project, id) = (p.one.here.mac.project.clone(), p.one.glow_id());
    let folder = project_folder(&p.one, &id);
    let (history, key) = (History::new(&p.one.profile), pm_ext_history::key(&folder, "glow"));
    let keep = |text: &str| {
        fs::write(folder.join("index.js"), text).unwrap();
        history.record(&key, &folder, &pm_ext_history::Author::person(None), text).unwrap();
        history.head(&key).unwrap().unwrap().tree
    };
    let change = |f: &dyn Fn(&mut Registry) -> pm_ext_history::Result<()>| {
        Registry::change(&p.one.profile, &history.lock().unwrap(), f).unwrap();
    };
    let tree = keep("guest");
    change(&|r| r.note_arrival(&project, id.as_str(), tree, false));
    keep("guest, and mine");
    let tree = keep("accepted");
    change(&|r| r.trust_copy(&project, id.as_str(), tree).map(|_| ()));
    for (text, trusted) in [("guest", false), ("accepted", true), ("guest, and mine", false), ("accepted", true)] {
        p.one.uses_here(p.one.earlier(true, text));
        assert_eq!((p.one.runs("glow").as_deref(), p.one.trusts("glow")), (Some(text), trusted));
    }
}
