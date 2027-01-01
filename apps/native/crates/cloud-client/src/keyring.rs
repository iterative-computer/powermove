//! The desktop's keyring over the Secret Service (GNOME Keyring, KWallet):
//! where Linux keeps what the Mac has in its Keychain. Never a file of our
//! own instead: without a keyring nothing is kept.
//!
//! An item is found by its service and account, and lies in the keyring the
//! desktop opens when the person logs in. Every call blocks on D-Bus, and one
//! that may ask waits for the person: never on the main thread.
use oo7::dbus::{Collection, Error, Item, Service, ServiceError};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Why the keyring gave or took nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    /// None is running on this desktop.
    Missing,
    /// It is locked, and the person didn't open it.
    Locked,
    Failed,
}
impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "Powermove keeps sign-ins and keys in your desktop’s keyring, and none is running.",
            Self::Locked => "Your desktop’s keyring is locked. Unlock it and try again.",
            Self::Failed => "Your desktop’s keyring didn’t answer. Try again.",
        })
    }
}
impl std::error::Error for Closed {}
impl From<Error> for Closed {
    fn from(error: Error) -> Self {
        match error {
            Error::Dismissed | Error::Service(ServiceError::IsLocked(_)) => Self::Locked,
            Error::ZBus(error) | Error::Service(ServiceError::ZBus(error)) => match nobody(&error) {
                true => Self::Missing,
                false => Self::Failed,
            },
            _ => Self::Failed,
        }
    }
}
/// Whether there is no bus, or nobody on it with the name that was called.
pub(crate) fn nobody(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::Address(_) | zbus::Error::Connection(..) | zbus::Error::InputOutput(_) | zbus::Error::Handshake(_) => true,
        zbus::Error::MethodError(name, ..) => {
            let name = name.strip_prefix("org.freedesktop.DBus.Error.").unwrap_or_default();
            matches!(name, "ServiceUnknown" | "NameHasNoOwner") || name.starts_with("Spawn.")
        }
        zbus::Error::FDO(error) => {
            matches!(**error, zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_))
        }
        _ => false,
    }
}

/// Whether the desktop may ask the person for the keyring's password.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Never,
    /// When what is looked for lies in it, and they didn't say no to that
    /// since the app started.
    IfThere,
    /// The person just did something that needs it.
    Now,
}
static SAID_NO: AtomicBool = AtomicBool::new(false);
/// The app is starting and its window isn't up: the desktop's question would
/// come first and lie under it (KDE).
static STARTING: AtomicBool = AtomicBool::new(false);

/// From here on a locked keyring's question waits for [`started`].
pub fn starting() {
    STARTING.store(true, Ordering::Relaxed);
}
pub fn started() {
    STARTING.store(false, Ordering::Relaxed);
}
/// So long at most: then it is asked, window or not.
const STARTS: Duration = Duration::from_secs(20);
fn has_started() {
    let since = Instant::now();
    while STARTING.load(Ordering::Relaxed) && since.elapsed() < STARTS {
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn read(service: &str, account: &str, ask: Ask) -> Result<Option<Vec<u8>>, Closed> {
    zbus::block_on(async {
        let keyring = Service::new().await?;
        let Some(here) = keyring.with_alias(Service::DEFAULT_COLLECTION).await? else {
            return Ok(None);
        };
        let Some(item) = find(&here, service, account, ask).await? else {
            return Ok(None);
        };
        Ok(Some(item.secret().await?.as_bytes().to_vec()))
    })
}
/// Whether there is such an item, without asking anyone. One in a locked
/// keyring counts where the keyring says so.
pub fn has(service: &str, account: &str) -> bool {
    let look = async {
        let keyring = Service::new().await?;
        let Some(here) = keyring.with_alias(Service::DEFAULT_COLLECTION).await? else {
            return Ok(false);
        };
        Ok::<_, Error>(!here.search_items(&named(service, account)).await?.is_empty())
    };
    zbus::block_on(look).unwrap_or(false)
}
/// Before something worth keeping begins: whether it could be, asking as
/// [`write`] would.
pub fn ready() -> Result<(), Closed> {
    zbus::block_on(async {
        let keyring = Service::new().await?;
        unlock(&keyring.default_collection().await?, Ask::Now).await
    })
}
/// Keeps `bytes`, in place of what was there. Asks for the password of a
/// locked keyring, and for that of a new one where the desktop has none yet.
pub fn write(service: &str, account: &str, bytes: &[u8]) -> Result<(), Closed> {
    zbus::block_on(async {
        let keyring = Service::new().await?;
        let here = keyring.default_collection().await?;
        unlock(&here, Ask::Now).await?;
        let label = service.replacen(pm_environment::BUNDLE_ID, pm_environment::NAME, 1);
        here.create_item(&label, &named(service, account), bytes, true, None).await?;
        Ok(())
    })
}
pub fn delete(service: &str, account: &str) -> Result<(), Closed> {
    zbus::block_on(async {
        let keyring = Service::new().await?;
        let Some(here) = keyring.with_alias(Service::DEFAULT_COLLECTION).await? else {
            return Ok(());
        };
        while let Some(item) = find(&here, service, account, Ask::Now).await? {
            item.delete(None).await?;
        }
        Ok(())
    })
}

fn named<'a>(service: &'a str, account: &'a str) -> [(&'static str, &'a str); 3] {
    [("application", pm_environment::BUNDLE_ID), ("service", service), ("account", account)]
}
async fn find(here: &Collection, service: &str, account: &str, ask: Ask) -> Result<Option<Item>, Closed> {
    let name = named(service, account);
    if here.is_locked().await? {
        let may = match ask {
            Ask::Never => false,
            Ask::IfThere => {
                let there = !SAID_NO.load(Ordering::Relaxed) && !here.search_items(&name).await?.is_empty();
                if there {
                    has_started();
                }
                there
            }
            Ask::Now => true,
        };
        if !may {
            return Err(Closed::Locked);
        }
        unlock(here, ask).await?;
    }
    Ok(here.search_items(&name).await?.into_iter().next())
}
#[allow(clippy::await_holding_lock)] // One call is one thread's, and the next one waits.
async fn unlock(here: &Collection, ask: Ask) -> Result<(), Closed> {
    // Several readers, one question: the others have its answer.
    static ASKING: Mutex<()> = Mutex::new(());
    let _one = ASKING.lock().unwrap_or_else(|e| e.into_inner());
    if here.is_locked().await? {
        if ask == Ask::IfThere && SAID_NO.load(Ordering::Relaxed) {
            return Err(Closed::Locked);
        }
        let opened = here.unlock(None).await;
        SAID_NO.store(opened.is_err(), Ordering::Relaxed);
        opened?;
    }
    Ok(())
}
