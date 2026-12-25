//! The versions of an extension the project holds in place of its library's:
//! each branch has its own, and what loads is the one of the branch that is
//! open.
use super::{
    interrupted::{STEPS, What, layers_of, run},
    *,
};
use pm_ext_history::{History, origin::Origin};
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
        let theirs = |clash: &pm_ext_history::Clash| (clash.id.clone(), pm_ext_history::Choice::Theirs);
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
