//! The keyring and the person's yes on Linux, against a bus of the test's own
//! with a made-up Secret Service and a made-up polkit on it. Never the
//! keyring of whoever runs this, and nobody is asked anything.
#![cfg(target_os = "linux")]
use pm_cloud_client::{
    keyring::{self, Ask, Closed},
    person::{Kept, Key, NoKey, NoYes, Polkit},
};
use std::{
    collections::HashMap,
    io::{BufRead as _, BufReader},
    process::{Child, Command, Stdio},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};
use zbus::{
    block_on, fdo, interface,
    object_server::{ObjectServer, SignalEmitter},
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const ROOT: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// What the made-up services hold and how their person answers.
#[derive(Default)]
struct World {
    items: HashMap<String, (HashMap<String, String>, Vec<u8>)>,
    made: u32,
    no_collection: bool,
    locked: bool,
    /// The person knows the keyring's password.
    unlocks: bool,
    prompts: u32,
    polkit: Says,
    /// (action, may ask) of every call.
    asked: Vec<(String, bool)>,
}
#[derive(Default, Clone, Copy, PartialEq)]
enum Says {
    #[default]
    Yes,
    Dismissed,
    WrongPassword,
    NoAgent,
    YesUnasked,
    NotHere,
    Unknown,
}
type Shared = Arc<Mutex<World>>;
fn path(text: &str) -> OwnedObjectPath {
    ObjectPath::try_from(text.to_owned()).unwrap().into()
}
impl World {
    fn found(&self, wanted: &HashMap<String, String>) -> Vec<OwnedObjectPath> {
        let fits = |has: &HashMap<String, String>| wanted.iter().all(|(k, v)| has.get(k) == Some(v));
        self.items.iter().filter(|(_, (has, _))| fits(has)).map(|(at, _)| path(at)).collect()
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.Secret.Error")]
enum SecretError {
    #[zbus(error)]
    ZBus(zbus::Error),
    IsLocked(String),
}
struct Secrets(Shared);
#[interface(name = "org.freedesktop.Secret.Service")]
impl Secrets {
    fn open_session(&self, algorithm: &str, _input: Value<'_>) -> fdo::Result<(OwnedValue, OwnedObjectPath)> {
        if algorithm != "plain" {
            return Err(fdo::Error::NotSupported("plain only".into()));
        }
        Ok((Value::from("").try_into().unwrap(), path("/org/freedesktop/secrets/session/1")))
    }
    fn read_alias(&self, name: &str) -> OwnedObjectPath {
        let none = self.0.lock().unwrap().no_collection || name != "default";
        path(if none { "/" } else { LOGIN })
    }
    fn create_collection(&self, _properties: HashMap<String, OwnedValue>, _alias: &str) -> (OwnedObjectPath, OwnedObjectPath) {
        self.0.lock().unwrap().no_collection = false;
        (path(LOGIN), path("/"))
    }
    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        match self.0.lock().unwrap().locked {
            true => (vec![], path("/org/freedesktop/secrets/prompt/1")),
            false => (objects, path("/")),
        }
    }
}
struct Prompt(Shared);
#[interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(&self, _window: &str, #[zbus(signal_emitter)] to: SignalEmitter<'_>) -> fdo::Result<()> {
        let opened = {
            let mut world = self.0.lock().unwrap();
            world.prompts += 1;
            world.locked = !world.unlocks;
            world.unlocks
        };
        let paths: Vec<OwnedObjectPath> = opened.then(|| path(LOGIN)).into_iter().collect();
        Ok(Self::completed(&to, !opened, Value::from(paths)).await?)
    }
    #[zbus(signal)]
    async fn completed(to: &SignalEmitter<'_>, dismissed: bool, result: Value<'_>) -> zbus::Result<()>;
}
struct Login(Shared);
#[interface(name = "org.freedesktop.Secret.Collection")]
impl Login {
    #[zbus(property(emits_changed_signal = "false"))]
    fn locked(&self) -> bool {
        self.0.lock().unwrap().locked
    }
    fn search_items(&self, attributes: HashMap<String, String>) -> Vec<OwnedObjectPath> {
        self.0.lock().unwrap().found(&attributes)
    }
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        secret: Secret,
        replace: bool,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), SecretError> {
        let attributes = properties["org.freedesktop.Secret.Item.Attributes"].try_clone().unwrap();
        let attributes: HashMap<String, String> = attributes.try_into().unwrap();
        let (at, new) = {
            let mut world = self.0.lock().unwrap();
            if world.locked {
                return Err(SecretError::IsLocked("login".into()));
            }
            let old = world.found(&attributes).into_iter().next().filter(|_| replace);
            world.made += 1;
            let at = old.as_ref().map_or(format!("{LOGIN}/{}", world.made), |at| at.to_string());
            world.items.insert(at.clone(), (attributes, secret.2));
            (at, old.is_none())
        };
        if new {
            server.at(path(&at), Item(self.0.clone(), at.clone())).await?;
        }
        Ok((path(&at), path("/")))
    }
}
struct Item(Shared, String);
#[interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: OwnedObjectPath) -> Result<(Secret,), SecretError> {
        let world = self.0.lock().unwrap();
        if world.locked {
            return Err(SecretError::IsLocked(self.1.clone()));
        }
        let bytes = world.items[&self.1].1.clone();
        Ok(((session, vec![], bytes, "application/octet-stream".into()),))
    }
    fn delete(&self) -> OwnedObjectPath {
        self.0.lock().unwrap().items.remove(&self.1);
        path("/")
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum PolkitError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
}
struct Authority(Shared);
#[interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Authority {
    #[allow(clippy::type_complexity)]
    fn check_authorization(
        &self,
        subject: (String, HashMap<String, OwnedValue>),
        action: &str,
        details: HashMap<String, String>,
        flags: u32,
        _cancellation: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<((bool, bool, HashMap<String, String>),), PolkitError> {
        // As the real one: who isn't the system asks about itself only, and
        // brings no words of its own.
        let sender = header.sender().unwrap().to_string();
        assert_eq!(subject.0, "system-bus-name");
        assert_eq!(String::try_from(subject.1["name"].try_clone().unwrap()).unwrap(), sender);
        assert!(details.is_empty());
        let mut world = self.0.lock().unwrap();
        world.asked.push((action.to_owned(), flags == 1));
        let why = |key: &str| HashMap::from([(key.to_owned(), "true".to_owned())]);
        let none = HashMap::new;
        Ok((match (world.polkit, flags == 1) {
            (Says::Unknown, _) => return Err(PolkitError::Failed(format!("Action {action} is not registered"))),
            (Says::YesUnasked, _) | (Says::Yes, true) => (true, false, none()),
            (Says::NotHere, _) => (false, false, none()),
            (_, false) | (Says::NoAgent, true) => (false, true, none()),
            (Says::Dismissed, true) => (false, false, why("polkit.dismissed")),
            (Says::WrongPassword, true) => (false, false, none()),
        },))
    }
}

/// The bus, and the names the services have on it.
struct Bus {
    address: String,
    _daemon: Child,
    services: zbus::Connection,
    world: Shared,
}
static BUS: LazyLock<Bus> = LazyLock::new(|| {
    let config = "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>";
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bus.conf");
    std::fs::write(&file, config).unwrap();
    // It ends with the tests: their end closes the pipe the shell reads.
    let run = "dbus-daemon --nofork --print-address --config-file=\"$0\" & read -r _; kill $!";
    let mut daemon = Command::new("sh")
        .args(["-c", run, &file.display().to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
    let address = address.trim().to_owned();
    // SAFETY: every test takes the bus before it does anything else, and this
    // runs once, while the others wait for it.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address) };
    let world = Shared::default();
    let services = block_on(async {
        zbus::connection::Builder::address(address.as_str())?
            .serve_at(ROOT, Secrets(world.clone()))?
            .serve_at(LOGIN, Login(world.clone()))?
            .serve_at("/org/freedesktop/secrets/prompt/1", Prompt(world.clone()))?
            .serve_at("/org/freedesktop/PolicyKit1/Authority", Authority(world.clone()))?
            .build()
            .await
    });
    Bus { address, _daemon: daemon, services: services.unwrap(), world }
});
const SECRETS: &str = "org.freedesktop.secrets";
const POLKIT: &str = "org.freedesktop.PolicyKit1";
/// One test at a time, each in a new world with both services there.
struct Turn(#[allow(dead_code)] MutexGuard<'static, ()>);
impl Turn {
    fn take() -> Self {
        static ONE: Mutex<()> = Mutex::new(());
        let turn = Self(ONE.lock().unwrap_or_else(PoisonError::into_inner));
        let (bus, mut old) = (&*BUS, BUS.world.lock().unwrap_or_else(PoisonError::into_inner));
        let gone: Vec<String> = old.items.keys().cloned().collect();
        *old = World { made: old.made, unlocks: true, ..World::default() };
        drop(old);
        block_on(async {
            for at in gone {
                bus.services.object_server().remove::<Item, _>(path(&at)).await.unwrap();
            }
            bus.services.request_name(SECRETS).await.unwrap();
            bus.services.request_name(POLKIT).await.unwrap();
        });
        turn
    }
    fn world(&self) -> MutexGuard<'static, World> {
        BUS.world.lock().unwrap()
    }
    fn without(&self, name: &str) {
        block_on(BUS.services.release_name(name)).unwrap();
    }
    fn key(&self) -> Kept {
        Kept::new("ana", Polkit::at(&BUS.address))
    }
}
const MESSAGE: &[u8] = b"powermove-person\n1\nasked\nana\naccept_invite\n{\"inviteId\":\"x\"}";
fn signed_by(public: [u8; 65], message: &[u8], signature: [u8; 64]) {
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, public)
        .verify(message, &signature)
        .unwrap();
}

#[test]
fn the_key_is_made_once_and_signs_after_the_persons_yes() {
    let turn = Turn::take();
    let key = turn.key();
    assert!(!key.exists());
    let public = key.public().unwrap();
    assert!(turn.key().exists());
    assert_eq!(turn.key().public(), Ok(public), "the same at the next start");
    assert_eq!(turn.world().items.len(), 1);
    assert!(turn.world().asked.is_empty(), "nobody is asked for the public half");
    signed_by(public, MESSAGE, key.sign(MESSAGE, "").unwrap());
    let action = "com.zellzoi.powermove.accept-invite".to_owned();
    assert_eq!(turn.world().asked, [(action.clone(), false), (action, true)]);
    // Another account's is another.
    assert_ne!(Kept::new("sam", Polkit::at(&BUS.address)).public(), Ok(public));
}

#[test]
fn without_the_persons_yes_nothing_is_signed() {
    let turn = Turn::take();
    let key = turn.key();
    key.public().unwrap();
    for (says, why) in [
        (Says::Dismissed, NoKey::Refused),
        (Says::WrongPassword, NoKey::Refused),
        (Says::NoAgent, NoKey::NoAgent),
        (Says::NotHere, NoKey::NoAgent),
        (Says::YesUnasked, NoKey::NobodyAsked),
        (Says::Unknown, NoKey::NotInstalled),
    ] {
        turn.world().polkit = says;
        assert_eq!(key.sign(MESSAGE, ""), Err(why));
        assert!(!NoYes::Key(why).to_string().is_empty());
    }
    turn.world().polkit = Says::Yes;
    turn.without(POLKIT);
    assert_eq!(key.sign(MESSAGE, ""), Err(NoKey::NotInstalled));
    let nowhere = Kept::new("ana", Polkit::at("unix:path=/nowhere/bus"));
    assert_eq!(nowhere.sign(MESSAGE, ""), Err(NoKey::NotInstalled));
}

/// The key that stands for a person signs nothing but their yes.
#[test]
fn only_an_approval_is_asked_about() {
    let turn = Turn::take();
    let key = turn.key();
    key.public().unwrap();
    for message in [
        &b"powermove-mac\n1\nana\n0\nGET\n/v2\n"[..],
        b"powermove-person\n2\nasked\nana\naccept_invite\n{}",
        b"powermove-person\n1\nasked\nana\naccept.invite\n{}",
        b"powermove-person\n1\nasked\nana",
        b"\xff",
    ] {
        assert_eq!(key.sign(message, ""), Err(NoKey::Unavailable));
    }
    assert!(turn.world().asked.is_empty());
}

#[test]
fn the_librarys_key_asks_nobody() {
    let turn = Turn::take();
    let key = Kept::quiet("ana");
    let public = key.public().unwrap();
    assert_ne!(turn.key().public(), Ok(public));
    signed_by(public, b"anything", key.sign(b"anything", "").unwrap());
    signed_by(public, b"more", key.sign(b"more", "").unwrap());
    assert!(turn.world().asked.is_empty());
}

#[test]
fn without_a_keyring_nothing_is_kept() {
    let turn = Turn::take();
    turn.without(SECRETS);
    let key = turn.key();
    assert!(!key.exists());
    assert_eq!(key.public(), Err(NoKey::NoKeyring));
    assert_eq!(key.sign(MESSAGE, ""), Err(NoKey::NoKeyring));
    assert_eq!(keyring::read("s", "a", Ask::IfThere), Err(Closed::Missing));
    assert_eq!(keyring::write("s", "a", b"token"), Err(Closed::Missing));
    assert_eq!(
        NoYes::Key(NoKey::NoKeyring).to_string(),
        "Powermove keeps sign-ins and keys in your desktop’s keyring, and none is running."
    );
    assert!(turn.world().asked.is_empty());
}

#[test]
fn a_locked_keyring_stays_shut_unless_the_person_opens_it() {
    let turn = Turn::take();
    let key = turn.key();
    let public = key.public().unwrap();
    (turn.world().locked, turn.world().unlocks) = (true, false);
    let again = turn.key();
    assert!(again.exists(), "the keyring says so without opening");
    assert_eq!(turn.world().prompts, 0);
    assert_eq!(again.public(), Err(NoKey::Locked));
    assert_eq!(key.sign(MESSAGE, ""), Err(NoKey::Locked));
    assert!(turn.world().asked.is_empty(), "one no is enough");
    assert_eq!(keyring::write("s", "a", b"token"), Err(Closed::Locked));
    assert_eq!(NoYes::Key(NoKey::Locked).to_string(), "Your desktop’s keyring is locked. Unlock it and try again.");
    assert_eq!(turn.world().items.len(), 1);
    turn.world().unlocks = true;
    signed_by(public, MESSAGE, key.sign(MESSAGE, "").unwrap());
}

#[test]
fn a_secret_is_kept_replaced_and_forgotten() {
    let turn = Turn::take();
    turn.world().no_collection = true;
    assert_eq!(keyring::read("s", "a", Ask::IfThere), Ok(None));
    keyring::write("s", "a", b"one").unwrap();
    keyring::write("s", "a", b"two").unwrap();
    keyring::write("s", "b", b"other").unwrap();
    assert_eq!(keyring::read("s", "a", Ask::Never), Ok(Some(b"two".to_vec())));
    // A locked one is opened at the start only for what lies in it, and the
    // person says no once.
    (turn.world().locked, turn.world().unlocks) = (true, false);
    assert_eq!(keyring::read("s", "none", Ask::IfThere), Err(Closed::Locked));
    assert_eq!(keyring::read("s", "a", Ask::Never), Err(Closed::Locked));
    assert_eq!(turn.world().prompts, 0);
    assert_eq!(keyring::read("s", "a", Ask::IfThere), Err(Closed::Locked));
    assert_eq!(keyring::read("s", "a", Ask::IfThere), Err(Closed::Locked));
    assert_eq!(turn.world().prompts, 1);
    turn.world().unlocks = true;
    assert_eq!(keyring::read("s", "a", Ask::Now), Ok(Some(b"two".to_vec())));
    keyring::delete("s", "a").unwrap();
    assert_eq!(keyring::read("s", "a", Ask::Now), Ok(None));
    assert_eq!(keyring::read("s", "b", Ask::Now), Ok(Some(b"other".to_vec())));
}

/// The desktop's question would lie under the window that is about to open.
#[test]
fn while_the_app_starts_a_locked_keyring_waits_and_asks_once_for_all() {
    let turn = Turn::take();
    keyring::write("s", "a", b"one").unwrap();
    keyring::write("s", "b", b"two").unwrap();
    // The person has an open mind again, whatever another test left.
    turn.world().locked = true;
    assert_eq!(keyring::read("s", "a", Ask::Now), Ok(Some(b"one".to_vec())));
    (turn.world().locked, turn.world().prompts) = (true, 0);
    keyring::starting();
    let readers = ["a", "b"].map(|name| std::thread::spawn(move || keyring::read("s", name, Ask::IfThere)));
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(turn.world().prompts, 0);
    keyring::started();
    let read = readers.map(|reader| reader.join().unwrap());
    assert_eq!(read, [Ok(Some(b"one".to_vec())), Ok(Some(b"two".to_vec()))]);
    assert_eq!(turn.world().prompts, 1);
}

#[test]
fn a_damaged_key_goes_and_one_taken_out_is_gone() {
    let turn = Turn::take();
    turn.key().public().unwrap();
    let damaged = |world: &mut World| world.items.values_mut().for_each(|(_, bytes)| bytes.truncate(9));
    damaged(&mut turn.world());
    let key = turn.key();
    assert_eq!(key.public(), Err(NoKey::Gone));
    let public = key.public().unwrap();
    keyring::delete("com.zellzoi.powermove Approval Key", "ana").unwrap();
    assert_eq!(key.sign(MESSAGE, ""), Err(NoKey::Gone));
    assert_ne!(key.public().unwrap(), public);
    assert!(turn.world().asked.is_empty());
}
