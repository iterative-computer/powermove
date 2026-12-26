//! A project file goes between two Powermoves that each have a cloud of their
//! own. It says which one it is shared in: the other app has nothing to do
//! with that, and leaves it as it is.
use super::*;
use pm_environment::{CLOUD, STAGING};
use pm_kernel::{SaveTarget, project_cloud::MEMBER};

const OTHER: &str = if STAGING { "production" } else { "staging" };

/// What the file at `path` says of its cloud.
fn says(path: &Path) -> Option<Value> {
    let file = fs::File::open(path).unwrap();
    let read = pm_model::container::read_container(&file, pm_model::container::ReadOptions { verify_media: false });
    let document = read.unwrap().document;
    Some(serde_json::from_str(&pm_model::json::to_canonical_string(document.get(MEMBER)?)).unwrap())
}
impl MacAt {
    /// A file as an app wrote it whose project `id` says `cloud` of itself.
    fn from_elsewhere(&self, id: &str, cloud: Option<Value>, pulled: bool) -> Desk {
        let mut project = project(id, &[layer("a", None)]);
        if pulled {
            project["pulled"] = json!("1".repeat(40));
        }
        let mut file = json!({ "app": "powermove", "v": 3, "proj": project });
        if let Some(cloud) = cloud {
            file[MEMBER] = cloud;
        }
        let path = self.0.path().join(format!("{id}.pmv"));
        fs::write(&path, file.to_string()).unwrap();
        self.open(&path)
    }
}
impl Desk {
    fn saved(&self) {
        self.edit(|project| layers(project)[0]["name"] = json!("Edited"));
        pm_cloud_client::shared::Mac::save(&self.here.mac).unwrap();
    }
    fn share(&self, workspace: &Uuid) -> Result<Pushed, String> {
        let push = Push { answers: &Answers::default(), workspace: Some(workspace) };
        self.here.shared(By::Person, |shared| shared.push(push)).map_err(|e| e.to_string())
    }
}

#[test]
fn a_file_shared_in_another_cloud_is_let_be() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let there = json!({ "name": OTHER, "project": "film" });
    let desk = sam.from_elsewhere("film", Some(there.clone()), true);
    let path = desk.here.mac.kernel.published(&desk.here.mac.session.project).unwrap().path.clone().unwrap();

    let nothing = |desk: &Desk| {
        assert!(desk.here.shared(By::Person, |shared| shared.link()).unwrap().is_none());
        assert!(desk.here.shared(By::Person, |shared| shared.check()).unwrap().is_none());
        assert!(desk.here.shared(By::Person, |shared| shared.find()).unwrap().is_empty());
        let why = desk.share(&sam.1.workspace).unwrap_err();
        assert!(why.contains("another Powermove"), "{why}");
    };
    nothing(&desk);
    assert!(sam.cloud().find_projects("film").unwrap().is_empty(), "nothing of it reached this cloud");
    // It can be edited, and still says where it is shared.
    desk.saved();
    assert_eq!(says(&path), Some(there.clone()));
    assert_eq!(desk.project()["pulled"], json!("1".repeat(40)));
    nothing(&desk);
    // Even where this Mac once had shared it here itself.
    desk.history().update_sidecar(|kept| {
        kept.cloud_project = Some("00000000-0000-4000-8000-000000000001".into());
        kept.workspace = Some(sam.1.workspace.to_string());
    }).unwrap();
    nothing(&desk);
    desk.saved();
    assert_eq!(says(&path), Some(there));
}

#[test]
fn a_copy_of_it_is_shared_here_and_says_so() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    // What a copy's file has: the member is about the project it came from.
    let copy = sam.from_elsewhere("copy", Some(json!({ "name": OTHER, "project": "film" })), false);
    assert!(matches!(copy.share(&sam.1.workspace), Ok(Pushed::Done(_))));
    let path = copy.file();
    assert_eq!(says(&path), Some(json!({ "name": CLOUD, "project": copy.here.mac.project })));
    // A plain save keeps it, and a copy made in the app leaves it behind.
    copy.saved();
    assert_eq!(says(&path).unwrap()["name"], CLOUD);
    let kernel = &copy.here.mac.kernel;
    let away = sam.0.path().join("away.pmv");
    let save = kernel.prepare_save(copy.here.mac.session.clone(), Some(away.clone())).wait().unwrap().unwrap();
    kernel.finish_save(save.run()).wait().unwrap().unwrap();
    let now = kernel.published(&copy.here.mac.session.project).unwrap();
    assert_ne!(now.file_project.as_ref(), Some(&copy.here.mac.project));
    assert_eq!(now.cloud, None);
}

#[test]
fn a_file_from_before_names_is_productions() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    // Never shared: either app may.
    let new = sam.from_elsewhere("new", None, false);
    assert!(matches!(new.share(&sam.1.workspace), Ok(Pushed::Done(_))));
    // It took in others' changes: that was in production.
    let old = sam.from_elsewhere("old", None, true);
    match old.share(&sam.1.workspace) {
        Err(why) => assert!(STAGING && why.contains("another Powermove"), "{why}"),
        Ok(_) => assert!(!STAGING),
    }
}
