//! "Undo Change" on what a guest did to an extension: the project uses the
//! library's again on every Mac, wherever the member was as they said so.
use super::*;
use pm_cloud_client::shared::Settled;

const LIBRARYS: &str = "// one\n\n\n\n// two\n";
const HERS: &str = "// one\n\n\n\n// two, Ada's\n";

fn glow() -> Pair {
    pair("film", &[layer("a", Some("glow.look"))], |mac| mac.extension("glow", &[("index.js", LIBRARYS)]))
}
impl Desk {
    /// The guests' changes that wait here, as the project says so.
    fn waiting(&self) -> Vec<(ExtensionCloudId, String)> {
        self.state().guests_changes.into_iter().map(|(id, name, ..)| (id, name.to_string())).collect()
    }
    /// Reads the one change that waits, and says "Undo Change".
    fn undoes_change(&self) {
        let [(id, _)] = &self.waiting()[..] else { panic!("{:?}", self.waiting()) };
        let read = self.here.shared(By::Person, |shared| shared.guest_changes()).unwrap();
        assert_eq!(read.len(), 1);
        let done = self.here.shared(By::Person, |shared| shared.use_newest(id)).unwrap();
        assert!(matches!(done, Settled::Done));
        // Pressed again, it is as it was.
        self.here.shared(By::Person, |shared| shared.use_newest(id)).unwrap();
    }
    /// Says yes to "Add to Library": what was asked first.
    fn adds(&self, id: &ExtensionCloudId) -> Vec<Question> {
        let (mut answers, mut asked) = (Answers::default(), vec![]);
        while let Settled::Ask(ask) = self.here.shared(By::Person, |shared| shared.add_guest_change(id, &answers)).unwrap() {
            assert!(answers.replies.insert(ask.id, Reply::Yes).is_none());
            asked.push(ask.question);
        }
        asked
    }
}

#[test]
fn a_guests_change_undone_is_undone_on_every_mac() {
    for pulled in [true, false] {
        let p = glow();
        p.two.change_extension("glow", "index.js", HERS);
        p.two.sets("a", "Ada's");
        p.two.push();
        if pulled {
            p.one.pull();
            assert_eq!(p.one.extension("glow", "index.js"), HERS);
        }
        p.one.undoes_change();
        assert_eq!(p.one.extension("glow", "index.js"), LIBRARYS, "pulled {pulled}");
        assert_eq!(p.one.waiting(), [], "it is settled, pulled {pulled}");
        if !pulled {
            assert_eq!(p.one.state().behind.count(), 1);
            p.one.pull();
            assert_eq!(p.one.extension("glow", "index.js"), LIBRARYS);
        }
        assert_eq!((p.one.state().ahead, p.one.state().behind.count()), (1, 0), "pulled {pulled}");
        p.one.push();
        p.two.pull();
        for desk in [&p.one, &p.two] {
            assert_eq!(desk.extension("glow", "index.js"), LIBRARYS, "pulled {pulled}");
            assert!(!desk.confined("glow"));
            assert_eq!(names(&desk.project())["a"], "Ada's");
            let said = desk.state();
            assert_eq!((said.ahead, said.behind.count()), (0, 0), "pulled {pulled}");
        }
        same(&p.one, &p.two);
        // The same once more is a change like the first.
        p.two.change_extension("glow", "index.js", HERS);
        p.two.push();
        assert_eq!(p.one.waiting().len(), 1);
        p.one.pull();
        assert_eq!(p.one.extension("glow", "index.js"), HERS);
    }
}

#[test]
fn a_guests_change_on_a_branch_is_undone_there() {
    for pulled in [true, false] {
        let p = glow();
        p.two.branch_off("Short");
        p.two.push();
        p.one.state();
        p.two.change_extension("glow", "index.js", HERS);
        p.two.push();
        assert_eq!(p.one.waiting(), [], "Main has none of it");
        p.one.switch("Short");
        if pulled {
            p.one.catches_up();
            assert_eq!(p.one.extension("glow", "index.js"), HERS);
        }
        p.one.undoes_change();
        p.one.catches_up();
        assert_eq!(p.one.extension("glow", "index.js"), LIBRARYS);
        p.one.push();
        assert_eq!(p.one.waiting(), []);
        p.two.pull();
        assert_eq!(p.two.extension("glow", "index.js"), LIBRARYS);
        for desk in [&p.one, &p.two] {
            desk.switch("Main");
            assert_eq!(desk.extension("glow", "index.js"), LIBRARYS);
            assert_eq!(desk.waiting(), []);
        }
    }
}

/// Read and added before it is pulled: the project uses the library's, which
/// has it now, and nothing of its own.
#[test]
fn a_guests_change_added_before_a_pull_is_the_librarys_after_it() {
    let p = glow();
    p.two.change_extension("glow", "index.js", HERS);
    p.two.push();
    let [(id, _)] = &p.one.waiting()[..] else { panic!() };
    p.one.adds(id);
    assert_eq!(p.sam.library("glow", "index.js"), HERS);
    assert_eq!(p.one.waiting(), []);
    p.one.pull();
    let held = |desk: &Desk| {
        let registry = Registry::read(&desk.profile).unwrap();
        registry.copy(&desk.here.mac.project, id.as_str()).is_some()
    };
    assert!(!held(&p.one));
    p.one.push();
    p.two.pull();
    for desk in [&p.one, &p.two] {
        assert_eq!(desk.extension("glow", "index.js"), HERS);
        assert!(!desk.confined("glow"));
        assert_eq!((desk.state().ahead, desk.state().behind.count()), (0, 0));
    }
    assert!(p.sam.cloud().refs(&p.one.link()).unwrap().held.is_empty());
}

/// The library has none to go back to, so that isn't offered.
#[test]
fn what_a_guest_brought_can_only_be_added() {
    let p = pair("brought", &[layer("a", None)], |_| {});
    p.ada.extension("rig", &[("index.js", "// Ada's")]);
    p.two.edit(|project| layers(project)[0] = layer("a", Some("rig.look")));
    p.two.push();
    p.one.pull();
    let [(id, _)] = &p.one.waiting()[..] else { panic!() };
    let undone = p.one.here.shared(By::Person, |shared| shared.use_newest(id));
    assert!(undone.is_err_and(|why| why.to_string().contains("doesn’t have this extension")));
    assert_eq!(p.one.waiting().len(), 1);
    let asked = p.one.adds(id);
    assert!(matches!(&asked[..], [Question::GuestChange { brought: true, .. }]), "{asked:?}");
    p.one.push();
    p.two.pull();
    for desk in [&p.one, &p.two] {
        assert_eq!(desk.extension("rig", "index.js"), "// Ada's");
        assert!(!desk.confined("rig"));
    }
    // From now on it has.
    p.two.change_extension("rig", "index.js", "// Ada's, better");
    p.two.push();
    p.one.undoes_change();
    assert_eq!(p.one.extension("rig", "index.js"), "// Ada's");
}
