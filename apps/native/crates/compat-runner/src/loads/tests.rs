use super::*;
use crate::host::{ExtensionHost, HostConfig};
use pm_ext_history::{History, registry::{Blocks, tree_of}};
use pm_kernel::{KernelActor, KernelConfig, OpenSource};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const STUDIO: &str = "ext_00000000-0000-4000-8000-000000000001";

type Asked = Arc<Mutex<Vec<String>>>;
struct App {
    dir: tempfile::TempDir,
    actor: Option<KernelActor>,
    asked: Asked,
}
impl App {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            actor: Some(KernelActor::spawn(KernelConfig::default())),
            asked: Asked::default(),
        }
    }
    fn kernel(&self) -> pm_kernel::KernelHandle {
        self.actor.as_ref().unwrap().handle()
    }
    fn library(&self, id: &str) -> PathBuf {
        self.dir.path().join("extensions").join(id)
    }
    fn change<T>(&self, change: impl FnOnce(&mut Registry) -> pm_ext_history::Result<T>) -> T {
        let held = History::new(self.dir.path()).lock().unwrap();
        Registry::change(self.dir.path(), &held, change).unwrap()
    }
    fn window(&self, project: &str) -> ExtensionHost {
        self.window_with(project, ProjectScope::default())
    }
    fn window_with(&self, project: &str, scope: ProjectScope) -> ExtensionHost {
        let document = crate::initial()["document"].to_string();
        let document = pm_model::json::parse(&document).unwrap();
        let kernel = self.kernel();
        kernel.open(project, OpenSource::Untitled(document)).wait().unwrap().unwrap();
        let asked = self.asked.clone();
        let host = ExtensionHost::start_scoped(
            HostConfig {
                kernel,
                project: project.into(),
                roots: vec![self.dir.path().join("extensions")],
                cache: self.dir.path().join("cache"),
                owner: None,
                text: None,
                frames: None,
                rasters: None,
                clipboard: None,
                vars: Some(Arc::new(move |name, keys| {
                    asked.lock().unwrap().push(name.to_owned());
                    keys.iter().map(|key| (key.clone(), "secret".into())).collect()
                })),
                wake: Arc::new(|| ()),
            },
            scope,
        );
        until("the window's extensions", || host.is_ready());
        host
    }
    fn setting(&self, key: &str) -> Value {
        let state = self.kernel().state();
        let value = state.settings.get(key).map(pm_model::json::to_canonical_string);
        value.map_or(Value::Null, |text| serde_json::from_str(&text).unwrap())
    }
}
fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// An extension that draws and saves what `who` says, and tells what it
/// had saved before.
fn glow(folder: &Path, who: &str, permissions: &[&str]) {
    fs::create_dir_all(folder).unwrap();
    let manifest = json!({"id":"glow","name":"Glow","version":"1.0.0","apiVersion":3,
        "permissions":permissions,"vars":[{"key":"KEY","label":"Key"}]});
    fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    let source = format!(
        "export default function(api: any){{
           api.storage.set('before', api.storage.get('who') ?? 'nothing');
           api.storage.set('who', '{who}');
           api.storage.set('key', api.vars.get('KEY') ?? 'none');
           api.effects.register({{id:'soft',label:'{who}',group:'Test',params:[],frag:'o = src(v_uv);'}});
         }}"
    );
    fs::write(folder.join("index.ts"), source).unwrap();
}
fn record(host: &ExtensionHost, id: &str) -> Value {
    host.records().into_iter().find(|r| r["id"] == id).unwrap_or_default()
}
/// The label of the effect the window draws `soft` with.
fn draws(host: &ExtensionHost) -> Option<String> {
    let contributions = host.contributions()?;
    let effects = contributions["effects"].as_array()?;
    let glow = effects.iter().find(|e| e["id"] == "soft")?;
    Some(glow["label"].as_str()?.to_owned())
}

#[test]
fn a_teams_extension_and_yours_of_the_same_id_share_nothing() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let shelf = app.change(|r| {
        r.set_uses("studio", [(STUDIO.to_owned(), "glow".to_owned())].into())?;
        r.set_workspace("studio", "w1")?;
        r.put_team("w1", STUDIO, "glow")
    });
    glow(&shelf, "studio", &[]);
    let (mine, studio) = (app.window("mine"), app.window("studio"));
    until("each draws its own", || {
        draws(&mine).as_deref() == Some("mine") && draws(&studio).as_deref() == Some("studio")
    });
    let own = format!("ext.glow_{STUDIO}_w1");
    until("each saves its own", || {
        app.setting("ext.glow")["who"] == "mine" && app.setting(&own)["who"] == "studio"
    });
    assert_eq!(app.setting("ext.glow")["before"], "nothing");
    assert_eq!(app.setting(&own)["before"], "nothing");
    let asked = app.asked.lock().unwrap().clone();
    assert!(asked.contains(&"glow".into()) && asked.contains(&format!("glow_{STUDIO}_w1")), "{asked:?}");
    assert_eq!(record(&studio, "glow")["place"], json!({"team":"w1"}));
    // The app-wide list holds yours alone.
    let state = app.kernel().state();
    let entry = &state.extensions["glow"];
    let folder = entry.source.get("hostRecord").and_then(|r| r.get("folder"));
    assert_eq!(folder.and_then(pm_model::Value::as_str), app.library("glow").to_str());
    // Off in one is off in one.
    studio.set_enabled("glow", false);
    until("the team's is off", || draws(&studio).is_none());
    assert_eq!(draws(&mine).as_deref(), Some("mine"));
    assert!(app.kernel().state().extensions["glow"].enabled);
    mine.set_enabled("glow", false);
    until("yours is off", || !app.kernel().state().extensions["glow"].enabled);
    studio.set_enabled("glow", true);
    until("the team's is on again", || draws(&studio).as_deref() == Some("studio"));
    until("it reads what it saved", || app.setting(&own)["before"] == "studio");
    until("yours stays off", || draws(&mine).is_none());
}

#[test]
fn yours_turned_off_still_runs_in_a_shared_project_that_needs_it_until_turned_off_there() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let cloud_id = app.change(|r| r.record(&app.library("glow"))).unwrap();
    app.change(|r| r.set_uses("shared", [(cloud_id, "glow".to_owned())].into()));
    let plain = app.window("plain");
    until("it is known", || app.kernel().state().extensions.contains_key("glow"));
    plain.set_enabled("glow", false);
    until("it is off", || draws(&plain).is_none());
    let shared = app.window("shared");
    until("it runs where it is needed", || draws(&shared).as_deref() == Some("mine"));
    assert!(!app.kernel().state().extensions["glow"].enabled);
    shared.set_enabled("glow", false);
    until("turned off there", || draws(&shared).is_none());
    // Turning it on in the Library leaves the project's own choice.
    plain.set_enabled("glow", true);
    until("on again", || draws(&plain).as_deref() == Some("mine"));
    assert!(draws(&shared).is_none());
    shared.set_enabled("glow", true);
    until("on there", || draws(&shared).as_deref() == Some("mine"));
}

#[test]
fn a_stop_ends_with_the_run_and_turning_it_on_ends_it_sooner() {
    let mut loads = Loads { project: "p".into(), ..Loads::default() };
    loads.outside.insert(
        "glow".into(),
        Outside {
            id: "glow".into(),
            cloud_id: STUDIO.into(),
            folder: PathBuf::new(),
            state: format!("glow_{STUDIO}_w1"),
            place: Place::Team { workspace: "w".into() },
            sandboxed: false,
        },
    );
    let mut state = StateSnapshot::default();
    let apply = |state: &mut StateSnapshot, op: StateOp| {
        let StateOp::Setting { key, value: Some(value) } = op else { panic!() };
        Arc::make_mut(&mut state.settings).insert(key, value);
    };
    assert!(loads.enabled(&state, "glow"));
    let stop = loads.stop(&state, "glow").unwrap();
    apply(&mut state, stop);
    assert!(!loads.enabled(&state, "glow"));
    assert!(loads.stop(&state, "glow").is_none());
    for op in loads.switch(&state, "glow", true) {
        apply(&mut state, op);
    }
    assert!(loads.enabled(&state, "glow"));
    // Stopped in another run of the app.
    let earlier = json!({ format!("glow_{STUDIO}_w1"): {"stopped":"run_earlier"} }).to_string();
    let earlier = pm_model::json::parse(&earlier).unwrap();
    Arc::make_mut(&mut state.settings).insert(STATE.into(), earlier);
    assert!(loads.enabled(&state, "glow"));
}

/// Until the server says a member accepted them, a held copy's files run in
/// the Store's sandbox with nothing of the copy they replace.
#[test]
fn a_held_copy_runs_in_the_sandbox_until_its_files_are_accepted() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let cloud_id = app.change(|r| r.record(&app.library("glow"))).unwrap();
    let copy = app.change(|r| r.put_copy("held", &cloud_id, "glow", Some("c0")));
    glow(&copy, "guest", &["network"]);
    // The Library's own runs first, with values of its own.
    let plain = app.window("plain");
    until("yours saves", || app.setting("ext.glow")["who"] == "mine");
    app.asked.lock().unwrap().clear();
    let held = app.window("held");
    until("the guest's draws", || draws(&held).as_deref() == Some("guest"));
    let row = record(&held, "glow");
    assert_eq!((&row["trust"], &row["confined"]), (&json!("store"), &json!(true)), "{row}");
    assert_eq!((&row["sandboxed"], &row["health"]["state"]), (&json!(true), &json!("ok")));
    assert!(held.take_requests().is_empty(), "it asks for nothing");
    assert!(app.asked.lock().unwrap().is_empty(), "it gets none of your values");
    assert_eq!(app.setting("ext.glow")["who"], "mine");
    // The server names these files: they run as on their author's Mac, and
    // as this extension.
    let tree = tree_of(&pm_ext_history::read_folder(&copy).unwrap()).unwrap();
    assert!(app.change(|r| r.trust_copy("held", &cloud_id, tree)));
    until("accepted", || {
        record(&held, "glow")["trust"] == "local" && draws(&held).as_deref() == Some("guest")
    });
    until("it goes on from what yours saved", || app.setting("ext.glow")["before"] == "mine");
    // Files that arrive later wait again.
    app.change(|r| r.put_copy("held", &cloud_id, "glow", Some("c1")));
    until("sandboxed again", || record(&held, "glow")["confined"] == true);
    drop(plain);
}

/// The project names a version this Mac doesn't have: the Library's of the
/// same id doesn't stand in for it.
#[test]
fn nothing_loads_in_place_of_a_version_that_isnt_here() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let cloud_id = app.change(|r| r.record(&app.library("glow"))).unwrap();
    let copy = app.change(|r| r.put_copy("held", &cloud_id, "glow", None));
    let (plain, held) = (app.window("plain"), app.window("held"));
    until("yours draws in your own project", || draws(&plain).as_deref() == Some("mine"));
    assert_eq!(draws(&held), None);
    glow(&copy, "held", &[]);
    app.change(|r| r.put_copy("held", &cloud_id, "glow", None));
    until("it draws once it is here", || draws(&held).as_deref() == Some("held"));
}

/// What is this person's or this Mac's isn't in the project it is shown.
#[test]
fn a_sandboxed_copy_sees_what_the_project_shares() {
    use crate::{StoreAuthority, store_kernel::ProjectStore};
    let app = App::new();
    let mut document = crate::initial()["document"].clone();
    document["notes"] = json!("for my eyes");
    document["name"] = json!("Synthetic film");
    let document = pm_model::json::parse(&document.to_string()).unwrap();
    app.kernel().open("held", OpenSource::Untitled(document)).wait().unwrap().unwrap();
    let sees = |sandboxed| {
        let store = ProjectStore::new(app.kernel(), sandboxed);
        let (_, project) = store.project("held").unwrap();
        pm_model::json::to_canonical_string(&project)
    };
    assert!(sees(false).contains("for my eyes"));
    let shared = sees(true);
    assert!(shared.contains("Synthetic film") && !shared.contains("for my eyes"), "{shared}");
}

#[test]
fn a_copy_that_asks_for_full_access_waits_without_asking_anyone() {
    let app = App::new();
    let copy = app.change(|r| r.put_copy("held", STUDIO, "glow", None));
    glow(&copy, "guest", &["full-access"]);
    let held = app.window("held");
    let health = record(&held, "glow")["health"].clone();
    assert_eq!(health["state"], "build-error", "{health}");
    assert!(health["error"].as_str().unwrap().contains("once a member adds it"));
}

#[test]
fn a_blocked_version_never_runs_wherever_it_is() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let cloud_id = app.change(|r| r.record(&app.library("glow"))).unwrap();
    let host = app.window("plain");
    until("it draws", || draws(&host).as_deref() == Some("mine"));
    let tree = tree_of(&pm_ext_history::read_folder(&app.library("glow")).unwrap()).unwrap();
    app.change(|r| {
        r.set_own_workspace("mine");
        let blocked = Blocks { versions: [tree.to_string()].into(), ..Blocks::default() };
        Ok(r.note_blocked("mine", [(cloud_id, blocked)].into()))
    });
    until("it stops", || draws(&host).is_none());
    let health = record(&host, "glow")["health"].clone();
    assert!(health["error"].as_str().unwrap().contains("blocked"), "{health}");
    host.set_enabled("glow", false);
    host.set_enabled("glow", true);
    until("turning it on doesn't run it", || {
        record(&host, "glow")["enabled"] == true && draws(&host).is_none()
    });
    glow(&app.library("glow"), "fixed", &[]);
    until("another version runs", || draws(&host).as_deref() == Some("fixed"));
}

/// A version nobody accepted, put back over the accepted one, is sandboxed
/// again.
#[test]
fn an_unaccepted_version_put_back_runs_in_the_sandbox() {
    let app = App::new();
    let history = pm_ext_history::History::new(app.dir.path());
    let copy = app.change(|r| r.put_copy("held", STUDIO, "glow", None));
    let keep = |who: &str| {
        glow(&copy, who, &[]);
        let key = pm_ext_history::key(&copy, "glow");
        history.record(&key, &copy, &pm_ext_history::Author::app(), "x").unwrap();
        tree_of(&pm_ext_history::read_folder(&copy).unwrap()).unwrap()
    };
    let guests = keep("guest");
    app.change(|r| r.note_arrival("held", STUDIO, guests, false));
    let accepted = keep("member");
    app.change(|r| r.trust_copy("held", STUDIO, accepted));
    let held = app.window("held");
    until("the accepted one draws", || draws(&held).as_deref() == Some("member"));
    assert_eq!(record(&held, "glow")["trust"], "local");
    keep("guest");
    until("the guest's draws", || draws(&held).as_deref() == Some("guest"));
    let row = record(&held, "glow");
    assert_eq!((&row["trust"], &row["confined"]), (&json!("store"), &json!(true)), "{row}");
}

/// A project's file brings an extension with an id the Library has: it
/// keeps values of its own, and yours is untouched.
#[test]
fn one_a_file_brought_keeps_its_values_apart_from_yours() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let brought = Arc::new(tempfile::tempdir().unwrap());
    glow(&brought.path().join("glow"), "brought", &[]);
    let _plain = app.window("plain");
    until("yours saves", || app.setting("ext.glow")["who"] == "mine");
    let scope = ProjectScope {
        root: Some(brought),
        installed: ["glow".to_owned()].into(),
        excluded: BTreeSet::new(),
    };
    let host = app.window_with("film", scope);
    until("the file's draws", || draws(&host).as_deref() == Some("brought"));
    until("it saves apart", || app.setting("ext.glow_ext_in_film")["who"] == "brought");
    assert_eq!(app.setting("ext.glow_ext_in_film")["before"], "nothing");
    assert_eq!(app.setting("ext.glow_ext_in_film")["key"], "none");
    assert_eq!(app.setting("ext.glow")["who"], "mine");
}

/// A team's extension that arrives while its project is open takes over
/// the id without the values this window held for yours.
#[test]
fn an_extension_that_arrives_while_open_never_sees_yours_values() {
    let app = App::new();
    glow(&app.library("glow"), "mine", &[]);
    let host = app.window("studio");
    until("yours draws", || draws(&host).as_deref() == Some("mine"));
    let shelf = app.change(|r| {
        r.set_workspace("studio", "w1")?;
        r.put_team("w1", STUDIO, "glow")
    });
    glow(&shelf, "studio", &[]);
    app.change(|r| r.set_uses("studio", [(STUDIO.to_owned(), "glow".to_owned())].into()));
    until("the team's draws", || draws(&host).as_deref() == Some("studio"));
    let own = format!("ext.glow_{STUDIO}_w1");
    until("it saves", || app.setting(&own)["who"] == "studio");
    assert_eq!(app.setting(&own)["before"], "nothing");
    assert_eq!(app.setting("ext.glow")["who"], "mine");
}

/// A copied profile (`PM_PROFILE_COPY`) keeps every state and value, with a
/// team's extension of an id it has beside it and after opening again.
#[test]
#[ignore = "needs a copied profile"]
fn a_real_profile_keeps_its_states_and_values() {
    let source = std::env::var_os("PM_PROFILE_COPY").expect("PM_PROFILE_COPY");
    let mut app = App::new();
    let copied = std::process::Command::new("cp")
        .args(["-Rc".into(), Path::new(&source).join("."), app.dir.path().to_owned()])
        .status();
    assert!(copied.unwrap().success());
    let open = |app: &mut App| {
        app.actor = None;
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(app.dir.path().join("journals")),
            ..KernelConfig::default()
        });
        let attached = actor.handle().shell(pm_kernel::session::ShellCall::AttachLibrary {
            profile: app.dir.path().to_owned(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        });
        attached.wait().unwrap().unwrap();
        app.actor = Some(actor);
    };
    let read = |app: &App| {
        let state = app.kernel().state();
        let on: BTreeMap<_, _> = (state.extensions.iter())
            .map(|(id, e)| (id.to_string(), (e.installed, e.enabled)))
            .collect();
        let values: BTreeMap<_, _> = (state.settings.iter())
            .map(|(key, value)| (key.to_string(), pm_model::json::to_canonical_string(value)))
            .collect();
        (on, values)
    };
    open(&mut app);
    let before = read(&app);
    assert!(before.0.len() > 1, "{:?}", before.0);
    let same = |app: &App| {
        let (on, values) = read(app);
        assert_eq!(on, before.0);
        for (key, value) in &before.1 {
            assert_eq!(values.get(key), Some(value), "{key}");
        }
    };
    let enabled = |host: &ExtensionHost| -> BTreeMap<String, Value> {
        let rows = host.records().into_iter();
        rows.map(|r| (r["id"].as_str().unwrap().to_owned(), r["enabled"].clone())).collect()
    };
    let rows = {
        let host = app.window("plain");
        for (id, on) in enabled(&host) {
            assert_eq!(on, json!(before.0.get(&id).is_none_or(|(_, on)| *on)), "{id}");
        }
        enabled(&host)
    };
    same(&app);
    // A team's extension takes an id this profile has, off in its project.
    let taken = rows.iter().find(|(_, on)| **on == true).unwrap().0.clone();
    let shelf = app.change(|r| {
        r.set_uses("studio", [(STUDIO.to_owned(), taken.clone())].into())?;
        r.set_workspace("studio", "w1")?;
        r.put_team("w1", STUDIO, &taken)
    });
    glow(&shelf, "studio", &[]);
    let manifest = fs::read_to_string(shelf.join("manifest.json")).unwrap();
    let manifest = manifest.replace("\"id\":\"glow\"", &format!("\"id\":\"{taken}\""));
    fs::write(shelf.join("manifest.json"), manifest).unwrap();
    {
        let host = app.window("studio");
        assert_eq!(record(&host, &taken)["place"], json!({"team":"w1"}));
        host.set_enabled(&taken, false);
        until("the team's is off", || record(&host, &taken)["enabled"] == false);
    }
    same(&app);
    open(&mut app);
    same(&app);
    assert_eq!(enabled(&app.window("plain")), rows);
    assert_eq!(record(&app.window("studio"), &taken)["enabled"], false);
    same(&app);
}
