//! The account's key on Linux: in the desktop's keyring, and the person's yes
//! by polkit, the system's own question for a password or a fingerprint.
//!
//! What this is worth, next to the Mac's: there the key never leaves the
//! Secure Enclave, and the Enclave itself asks. Here the keyring gives the
//! key to any program of the same person while it is open, and it is this app
//! that asks before it signs. So the question holds back whoever works
//! through the app (an agent, an extension), not a program that reads the
//! keyring by itself.
use super::{Key, NoKey};
use crate::keyring::{self, Ask, Closed};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use zbus::zvariant::Value;

/// `account`'s key, or the one this computer signs its Library with.
pub struct Kept {
    service: String,
    account: String,
    /// Who asks the person; nobody for the Library's.
    asks: Option<Polkit>,
    seen: Mutex<Seen>,
}
/// What needn't be read again: never the private half of a key that asks.
#[derive(Default)]
struct Seen {
    public: Option<[u8; 65]>,
    quiet: Option<Arc<EcdsaKeyPair>>,
}
impl Kept {
    pub fn new(account: &str, asks: Polkit) -> Self {
        Self::named("Approval Key", account, Some(asks))
    }
    /// One that signs without asking: it says which computer this is, never
    /// that a person agreed ([`crate::library::ThisMac`]).
    pub fn quiet(account: &str) -> Self {
        Self::named("Library Key", account, None)
    }
    fn named(name: &str, account: &str, asks: Option<Polkit>) -> Self {
        Self {
            service: format!("{} {name}", pm_environment::BUNDLE_ID),
            account: account.to_owned(),
            asks,
            seen: Mutex::default(),
        }
    }
    fn read(&self, ask: Ask) -> Result<Option<Arc<EcdsaKeyPair>>, NoKey> {
        let Some(bytes) = keyring::read(&self.service, &self.account, ask)? else {
            return Ok(None);
        };
        match EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &bytes, &SystemRandom::new()) {
            Ok(pair) => Ok(Some(Arc::new(pair))),
            // Damaged: it goes, so the next ask makes one that works.
            Err(_) => {
                keyring::delete(&self.service, &self.account)?;
                Err(NoKey::Gone)
            }
        }
    }
    fn make(&self) -> Result<Arc<EcdsaKeyPair>, NoKey> {
        let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new());
        keyring::write(&self.service, &self.account, made.map_err(|_| NoKey::Unavailable)?.as_ref())?;
        // What the keyring has now is the key, whoever else wrote there.
        self.read(Ask::Now)?.ok_or(NoKey::Unavailable)
    }
    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }
}
impl Key for Kept {
    fn exists(&self) -> bool {
        self.seen().public.is_some() || keyring::has(&self.service, &self.account)
    }
    fn public(&self) -> Result<[u8; 65], NoKey> {
        // Held throughout: two asks at once make one key.
        let mut seen = self.seen();
        if let Some(public) = seen.public {
            return Ok(public);
        }
        let pair = match self.read(Ask::Now)? {
            Some(pair) => pair,
            None => self.make()?,
        };
        let public = pair.public_key().as_ref().try_into().map_err(|_| NoKey::Unavailable)?;
        seen.public = Some(public);
        Ok(public)
    }
    fn sign(&self, message: &[u8], _: &str) -> Result<[u8; 64], NoKey> {
        let quiet = self.seen().quiet.clone();
        let pair = match (&self.asks, quiet) {
            (None, Some(pair)) => Some(pair),
            (None, None) => self.read(Ask::IfThere)?,
            (Some(asks), _) => {
                // Before the question: nobody is asked about a key that isn't
                // there, or that stays locked up.
                match self.read(Ask::Now)? {
                    Some(_) => asks.ask(message)?,
                    None => return Err(self.gone()),
                }
                self.read(Ask::Now)?
            }
        };
        let Some(pair) = pair else {
            return Err(self.gone());
        };
        let signed = pair.sign(&SystemRandom::new(), message).map_err(|_| NoKey::Unavailable)?;
        if self.asks.is_none() {
            self.seen().quiet = Some(pair);
        }
        signed.as_ref().try_into().map_err(|_| NoKey::Unavailable)
    }
}
impl Kept {
    /// The person took it out of their keyring: the next one is another key.
    fn gone(&self) -> NoKey {
        *self.seen() = Seen::default();
        NoKey::Gone
    }
}
impl From<Closed> for NoKey {
    fn from(why: Closed) -> Self {
        match why {
            Closed::Missing => Self::NoKeyring,
            Closed::Locked => Self::Locked,
            Closed::Failed => Self::Unavailable,
        }
    }
}

/// The system's question for the person's password or fingerprint. What it
/// asks is in the action file the package installs
/// (`packaging/linux/com.zellzoi.powermove.policy`), one action for each
/// [`super::Action::name`]: polkit takes no words of its own from a program
/// that isn't the system's.
pub struct Polkit {
    bus: String,
}
impl Polkit {
    /// The system's own. Its address is not taken from the environment, where
    /// whoever starts the app could name another that always says yes.
    pub fn of_the_system() -> Self {
        Self::at("unix:path=/run/dbus/system_bus_socket")
    }
    pub fn at(bus: &str) -> Self {
        Self { bus: bus.to_owned() }
    }
    /// Blocks until the person agreed to what `message` names
    /// ([`super::message`]). Anything but their yes is an error.
    fn ask(&self, message: &[u8]) -> Result<(), NoKey> {
        let action = action_id(message).ok_or(NoKey::Unavailable)?;
        zbus::block_on(async {
            let bus = zbus::connection::Builder::address(self.bus.as_str())?.build().await?;
            let me = bus.unique_name().map(|name| name.to_string()).unwrap_or_default();
            let check = async |flags: u32| {
                let subject = ("system-bus-name", HashMap::from([("name", Value::from(me.as_str()))]));
                let details = HashMap::<&str, &str>::new();
                let name = "org.freedesktop.PolicyKit1";
                let body = (subject, action.as_str(), details, flags, "");
                let answer = bus
                    .call_method(Some(name), "/org/freedesktop/PolicyKit1/Authority", Some("org.freedesktop.PolicyKit1.Authority"), "CheckAuthorization", &body)
                    .await?;
                answer.body().deserialize::<(bool, bool, HashMap<String, String>)>()
            };
            // Without asking first. A system that says yes by itself (a rule
            // of its own, or an answer it still remembers) has asked nobody.
            match check(0).await? {
                (true, ..) => return Ok(Err(NoKey::NobodyAsked)),
                (false, false, _) => return Ok(Err(NoKey::NoAgent)),
                (false, true, _) => {}
            }
            const MAY_ASK: u32 = 1;
            Ok(match check(MAY_ASK).await? {
                (true, ..) => Ok(()),
                // Still only a question: nobody was there to ask it.
                (false, true, details) if !details.contains_key("polkit.dismissed") => Err(NoKey::NoAgent),
                (false, ..) => Err(NoKey::Refused),
            })
        })
        .unwrap_or_else(|error: zbus::Error| {
            let unknown = matches!(&error, zbus::Error::MethodError(name, ..) if name.starts_with("org.freedesktop.PolicyKit1.Error."));
            Err(match unknown || keyring::nobody(&error) {
                true => NoKey::NotInstalled,
                false => NoKey::Unavailable,
            })
        })
    }
}
/// `powermove-person\n1\n<id>\n<account>\n<action>\n…`
fn action_id(message: &[u8]) -> Option<String> {
    let mut lines = std::str::from_utf8(message).ok()?.split('\n');
    let (ours, version) = (lines.next()?, lines.next()?);
    let action = lines.nth(2)?;
    let plain = !action.is_empty() && action.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    (ours == "powermove-person" && version == "1" && plain)
        .then(|| format!("{}.{}", pm_environment::BUNDLE_ID, action.replace('_', "-")))
}
