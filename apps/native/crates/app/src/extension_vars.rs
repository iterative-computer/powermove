//! The values a person entered for an extension's declared `vars` in the
//! shipped app, as first launch migrated them, for `api.vars`. As the shipped
//! app's main process: `extensions-provenance.json` names each extension
//! folder's env key, `env/<key>.env` holds its values (plain, or sealed with
//! `enc:`), and a sealed value is the Keychain item first launch wrote for it
//! (registered in the profile's secret locators). Read per activation, off the
//! main thread; a value this Mac cannot open is absent, as the shipped app left it.
use pm_environment::here;
use std::{collections::BTreeMap, path::Path};

/// Reads Keychain items: (service, account) to bytes.
pub(crate) type Items = dyn Fn(&str, &str) -> Option<Vec<u8>> + Send + Sync;

/// The Keychain service this build keeps migrated extension values under:
/// its own bundle's. A profile copied from another build (a lane or debug
/// run handed a real profile) carries that build's locators; they are never
/// opened here, so such a run reads no production item and nobody is asked
/// by macOS to let it.
pub(crate) fn own_service() -> String {
    service_of(&crate::platform::bundle_id().unwrap_or_default())
}
fn service_of(bundle: &str) -> String {
    format!("{bundle} migration secrets")
}

/// The declared `keys` of extension `id` that have a non-empty value.
/// `service`: the only Keychain service a sealed value may be read from
/// ([`own_service`]).
pub(crate) fn values(
    profile: &Path,
    id: &str,
    keys: &[String],
    service: &str,
    items: &Items,
) -> BTreeMap<String, String> {
    if !older_values_apply(profile, id) {
        return BTreeMap::new();
    }
    let Some(file) = env_key(profile, id).and_then(|key| env_file(&key)) else {
        return BTreeMap::new();
    };
    let Ok(text) = std::fs::read_to_string(profile.join("env").join(&file)) else {
        return BTreeMap::new();
    };
    let mut values = BTreeMap::new();
    for (key, stored) in lines(&text) {
        if !keys.contains(&key) {
            continue;
        }
        let value = match stored {
            Stored::Plain(value) => Some(value),
            Stored::Sealed(payload) => sealed(profile, &file, &key, &payload, service, items),
        };
        // A later line for the same key replaces an earlier one.
        match value.filter(|value| !value.is_empty()) {
            Some(value) => values.insert(key, value),
            None => values.remove(&key),
        };
    }
    values
}

/// Who the settings saved for Store extension `id` belong to: the publisher
/// of the release in its folder. Settings are kept per publisher, so another
/// publisher's release under the same id never sees them.
fn publisher(profile: &Path, id: &str) -> Option<String> {
    if !pm_compat_runner::manifest::extension_id(id) {
        return None;
    }
    let marker = pm_compat_runner::store_host::marker(&profile.join("extensions").join(id))?;
    pm_compat_runner::provenance::publisher(&marker)
}

/// Whether settings saved before they were tied to a publisher are for the
/// extension in `id`'s folder now: always for one made on this Mac; for a
/// Store release, only if its publisher is the one they were tied to.
fn older_values_apply(profile: &Path, id: &str) -> bool {
    let record = pm_compat_runner::provenance::read(profile);
    let owns = |publisher: &str| pm_compat_runner::provenance::owns_older_values(&record, id, publisher);
    publisher(profile, id).is_none_or(|publisher| {
        owns(&publisher) || listing(profile, id).is_some_and(|listing| owns(&listing))
    })
}

/// The identity the shipped app's install of Store extension `id`'s listing
/// had: its settings are this listing's owner's, and carry on into the
/// owner's releases of it (never another listing's under the same id).
fn listing(profile: &Path, id: &str) -> Option<String> {
    if !pm_compat_runner::manifest::extension_id(id) {
        return None;
    }
    let marker = pm_compat_runner::store_host::marker(&profile.join("extensions").join(id))?;
    pm_compat_runner::provenance::listing(&marker)
}

/// Keychain keys for Store settings written on this Mac. The profile hash
/// keeps Scratch and the normal library from sharing each other's values;
/// the publisher's keeps one publisher's from another's under the same id.
fn store_account(profile: &Path, id: &str, publisher: Option<&str>) -> String {
    let profile = profile
        .canonicalize()
        .unwrap_or_else(|_| profile.to_owned());
    let digest = blake3::hash(profile.as_os_str().as_encoded_bytes());
    match publisher {
        Some(publisher) => format!("store:{digest}:{id}:{}", blake3::hash(publisher.as_bytes())),
        None => format!("store:{digest}:{id}"),
    }
}

pub(crate) fn store_values(
    profile: &Path,
    id: &str,
    service: &str,
    items: &Items,
) -> BTreeMap<String, String> {
    let read = |account: String| -> BTreeMap<String, String> {
        items(service, &account)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    };
    let publisher = publisher(profile, id);
    let mut values = if older_values_apply(profile, id) {
        read(store_account(profile, id, None))
    } else {
        BTreeMap::new()
    };
    if let Some(publisher) = &publisher {
        // Saved by the shipped app's install of this listing, then by its
        // owner's releases: the newer wins.
        if let Some(listing) = listing(profile, id).filter(|listing| listing != publisher) {
            values.extend(read(store_account(profile, id, Some(&listing))));
        }
        values.extend(read(store_account(profile, id, Some(publisher))));
    }
    values
}

pub(crate) fn save_store_values(
    profile: &Path,
    id: &str,
    values: Vec<(String, String)>,
) -> Result<(), String> {
    let service = own_service();
    save_with(
        profile,
        id,
        values,
        |account| crate::cloud::keychain::read(&service, account).map_err(drop),
        |account, bytes| crate::cloud::keychain::write(&service, account, bytes).map_err(drop),
    )?;
    pm_compat_runner::host::reload_all(id);
    Ok(())
}

/// Saves `values` for `id` under its publisher's account, through `read` and
/// `write` (the Keychain in the app).
fn save_with(
    profile: &Path,
    id: &str,
    values: Vec<(String, String)>,
    read: impl Fn(&str) -> Result<Option<Vec<u8>>, ()>,
    write: impl Fn(&str, &[u8]) -> Result<(), ()>,
) -> Result<(), String> {
    static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITES
        .lock()
        .map_err(|_| "Powermove couldn’t save extension settings.")?;
    let account = store_account(profile, id, publisher(profile, id).as_deref());
    let read =
        read(&account).map_err(|()| here!("Powermove couldn’t open extension settings in Keychain."))?;
    let mut saved: BTreeMap<String, String> = match read {
        Some(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Powermove couldn’t read extension settings.")?,
        None => BTreeMap::new(),
    };
    saved.extend(values);
    let bytes =
        serde_json::to_vec(&saved).map_err(|_| "Powermove couldn’t read extension settings.")?;
    write(&account, &bytes)
        .map_err(|()| here!("Powermove couldn’t save extension settings in Keychain."))?;
    Ok(())
}

/// The env key the provenance file gives extension folder `id`.
fn env_key(profile: &Path, id: &str) -> Option<String> {
    let text = std::fs::read_to_string(profile.join("extensions-provenance.json")).ok()?;
    let file: serde_json::Value = serde_json::from_str(&text).ok()?;
    let key = file.get(id)?.get("envKey")?.as_str()?;
    (!key.is_empty()).then(|| key.to_owned())
}

/// `local:<uuid>` is `local_<uuid>.env`; a key that could leave `env/` is refused.
fn env_file(key: &str) -> Option<String> {
    if key.len() > 200 {
        return None;
    }
    let name = key.replace([':', '/'], "_");
    let mut chars = name.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_alphanumeric() || matches!(first, '_' | '-'))
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    valid.then(|| format!("{name}.env"))
}

enum Stored {
    Plain(String),
    /// Base64 of the safeStorage ciphertext.
    Sealed(String),
}

/// `KEY=value` lines; comments, blanks and malformed keys are not values.
fn lines(text: &str) -> Vec<(String, Stored)> {
    text.lines()
        .filter_map(|raw| {
            let trimmed = raw.trim();
            let equals = raw.find('=')?;
            if trimmed.is_empty() || trimmed.starts_with('#') || equals == 0 {
                return None;
            }
            let key = raw[..equals].trim();
            let mut chars = key.chars();
            let first = chars.next()?;
            let valid = (first.is_ascii_alphabetic() || first == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
            valid.then(|| (key.to_owned(), decode(&raw[equals + 1..])))
        })
        .collect()
}

/// The right-hand side as the shipped app's `decodeStored` reads it.
fn decode(stored: &str) -> Stored {
    let value = stored.trim();
    if value.starts_with('"') {
        if let Ok(serde_json::Value::String(parsed)) = serde_json::from_str(value) {
            return Stored::Plain(parsed);
        }
        return Stored::Plain(value.to_owned());
    }
    if let Some(payload) = value.strip_prefix("enc:") {
        return Stored::Sealed(payload.to_owned());
    }
    // An unquoted value ends at an inline ` # comment`, as in dotenv.
    let comment = value
        .char_indices()
        .zip(value.chars().skip(1))
        .find(|((_, c), next)| c.is_whitespace() && *next == '#')
        .map(|((at, _), _)| at);
    Stored::Plain(match comment {
        Some(at) => value[..at].trim_end().to_owned(),
        None => value.to_owned(),
    })
}

/// The plaintext first launch stored for this sealed value: its locator is
/// `env/<file>/<KEY>` at the ciphertext's version, in this build's own
/// `service`. A locator that names another service is another build's item:
/// refused before the Keychain is asked for anything.
fn sealed(
    profile: &Path,
    file: &str,
    key: &str,
    payload: &str,
    service: &str,
    items: &Items,
) -> Option<String> {
    use base64::Engine;
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .ok()?;
    let version = blake3::hash(&ciphertext).to_hex().to_string();
    let locators =
        pm_kernel::profile::registered_secrets(profile, &format!("env/{file}/{key}")).ok()?;
    let locator = locators
        .into_iter()
        .find(|l| l.version == version && l.service == service)?;
    String::from_utf8(items(&locator.service, &locator.account)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn plain_and_sealed_values_are_read_as_the_shipped_app_wrote_them() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        fs::write(
            root.join("extensions-provenance.json"),
            r#"{"needs-key":{"localId":"needs-key","envKey":"local:1234"},"other":{"envKey":"local:5678"}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("env")).unwrap();
        let ciphertext = b"v10sealed-bytes";
        use base64::Engine;
        let sealed = base64::engine::general_purpose::STANDARD.encode(ciphertext);
        fs::write(
            root.join("env/local_1234.env"),
            format!(
                "# values\nMODEL=gpt-image-1 # default\nQUOTED=\" spaced # kept \"\nAPI_KEY=enc:{sealed}\nEMPTY=\nUNDECLARED=x\nMODEL=m-2\n"
            ),
        )
        .unwrap();
        fs::write(root.join("env/local_5678.env"), "API_KEY=other\n").unwrap();
        let version = blake3::hash(ciphertext).to_hex().to_string();
        fs::write(
            root.join("secret-locators.json"),
            serde_json::json!([{"id":"env/local_1234.env/API_KEY","version":version,"service":"svc","account":"acct"}])
                .to_string(),
        )
        .unwrap();
        let items = |service: &str, account: &str| {
            (service == "svc" && account == "acct").then(|| b"sk-synthetic".to_vec())
        };
        let keys: Vec<String> = ["API_KEY", "MODEL", "QUOTED", "EMPTY", "MISSING"]
            .map(str::to_owned)
            .to_vec();
        let got = values(root, "needs-key", &keys, "svc", &items);
        assert_eq!(
            got,
            BTreeMap::from([
                ("API_KEY".to_owned(), "sk-synthetic".to_owned()),
                ("MODEL".to_owned(), "m-2".to_owned()),
                ("QUOTED".to_owned(), " spaced # kept ".to_owned()),
            ])
        );
        // A sealed value this Mac can't open is absent; so is an unknown folder.
        let none = |_: &str, _: &str| None;
        assert!(!values(root, "needs-key", &keys, "svc", &none).contains_key("API_KEY"));
        assert!(values(root, "unknown", &keys, "svc", &items).is_empty());
        assert!(env_file("../escape").is_none());
    }

    /// A lane or debug build handed a profile copied from the shipped app's
    /// (its provenance, env files and secret locators) opens none of that
    /// build's Keychain items: a locator naming another build's service is
    /// refused before the Keychain is asked, so nothing is read and macOS
    /// shows no prompt. The same profile in the build it belongs to reads it.
    #[test]
    fn a_copied_profiles_keychain_locators_are_never_opened_by_another_build() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        fs::write(
            root.join("extensions-provenance.json"),
            r#"{"needs-key":{"envKey":"local:1234"}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("env")).unwrap();
        let ciphertext = b"v10sealed-bytes";
        use base64::Engine;
        let sealed = base64::engine::general_purpose::STANDARD.encode(ciphertext);
        fs::write(
            root.join("env/local_1234.env"),
            format!("API_KEY=enc:{sealed}\nMODEL=plain\n"),
        )
        .unwrap();
        let shipped = service_of("com.example.shipped");
        fs::write(
            root.join("secret-locators.json"),
            serde_json::json!([{"id":"env/local_1234.env/API_KEY",
                "version":blake3::hash(ciphertext).to_hex().to_string(),
                "service":shipped,"account":"acct"}])
            .to_string(),
        )
        .unwrap();
        static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let asked = &ASKED;
        let items = |_: &str, _: &str| {
            ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(b"sk-production".to_vec())
        };
        let keys: Vec<String> = ["API_KEY", "MODEL"].map(str::to_owned).to_vec();
        for lane in [service_of("com.example.dev.lane"), service_of("")] {
            let got = values(root, "needs-key", &keys, &lane, &items);
            assert_eq!(
                got,
                BTreeMap::from([("MODEL".to_owned(), "plain".to_owned())]),
                "only the plain value: {lane:?}"
            );
        }
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "the Keychain was asked for another build's item"
        );
        let own = values(root, "needs-key", &keys, &shipped, &items);
        assert_eq!(
            own.get("API_KEY").map(String::as_str),
            Some("sk-production")
        );
        assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    /// Settings saved for one publisher's release never reach another
    /// publisher's under the same id; ones saved before settings were kept
    /// per publisher stay with the publisher installed when they were tied.
    /// Final review 14: what the shipped app's install of a listing saved
    /// carries on into its owner's releases of that listing, and only those.
    #[test]
    fn a_listings_older_settings_carry_on_into_its_owners_releases() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        let folder = root.join("extensions/glow");
        fs::create_dir_all(&folder).unwrap();
        let marker = |value: serde_json::Value| {
            fs::write(folder.join(pm_compat_runner::store_host::STORE_MARKER), value.to_string()).unwrap();
        };
        let keychain: &'static std::sync::Mutex<BTreeMap<String, Vec<u8>>> = Box::leak(Box::default());
        let put = |account: String, values: &[(&str, &str)]| {
            let map: BTreeMap<_, _> = values.iter().copied().collect();
            keychain.lock().unwrap().insert(account, serde_json::to_vec(&map).unwrap());
        };
        let items = |_: &str, account: &str| keychain.lock().unwrap().get(account).cloned();
        // Installed by the shipped app: no publisher, tied to its listing.
        marker(serde_json::json!({"repoId": "r"}));
        put(store_account(root, "glow", None), &[("OLDEST", "1")]);
        let listing = "powermove-store-v1:r";
        put(store_account(root, "glow", Some(listing)), &[("KEY", "legacy")]);
        pm_compat_runner::provenance::change(root, |record| {
            record["glow"]["valuesPublisher"] = serde_json::json!(listing);
        })
        .unwrap();
        // Updated to its owner's release of the same listing.
        marker(serde_json::json!({"repoId": "r", "publisher": "owner"}));
        let values = store_values(root, "glow", "svc", &items);
        assert_eq!(values.get("KEY").map(String::as_str), Some("legacy"));
        assert_eq!(values.get("OLDEST").map(String::as_str), Some("1"));
        // Another listing's release under the same id sees none of it.
        marker(serde_json::json!({"repoId": "s", "publisher": "owner"}));
        assert!(store_values(root, "glow", "svc", &items).is_empty());
    }

    #[test]
    fn settings_belong_to_the_publisher_they_were_saved_for() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        let folder = root.join("extensions/glow");
        fs::create_dir_all(&folder).unwrap();
        let install = |publisher: &str| {
            fs::write(
                folder.join(pm_compat_runner::store_host::STORE_MARKER),
                serde_json::json!({"publisher": publisher, "repoId": "r"}).to_string(),
            )
            .unwrap();
        };
        let keychain: &'static std::sync::Mutex<BTreeMap<String, Vec<u8>>> =
            Box::leak(Box::default());
        let older = |values: &[(&str, &str)]| {
            let map: BTreeMap<_, _> = values.iter().copied().collect();
            keychain.lock().unwrap().insert(
                store_account(root, "glow", None),
                serde_json::to_vec(&map).unwrap(),
            );
        };
        let items = |_: &str, account: &str| keychain.lock().unwrap().get(account).cloned();
        let save = |values: &[(&str, &str)]| {
            save_with(
                root,
                "glow",
                values
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                |account| Ok(keychain.lock().unwrap().get(account).cloned()),
                |account, bytes| {
                    keychain
                        .lock()
                        .unwrap()
                        .insert(account.to_owned(), bytes.to_vec());
                    Ok(())
                },
            )
            .unwrap()
        };
        let read = || store_values(root, "glow", "svc", &items);
        let pairs = |values: &[(&str, &str)]| -> BTreeMap<String, String> {
            values
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };

        install("alice");
        older(&[("API_KEY", "alice-old")]);
        pm_compat_runner::provenance::migrate(root);
        assert_eq!(read(), pairs(&[("API_KEY", "alice-old")]));
        save(&[("MODEL", "a")]);
        assert_eq!(read(), pairs(&[("API_KEY", "alice-old"), ("MODEL", "a")]));

        install("mallory");
        pm_compat_runner::provenance::migrate(root);
        assert_eq!(read(), BTreeMap::new(), "another publisher sees nothing");
        save(&[("MODEL", "m")]);
        assert_eq!(read(), pairs(&[("MODEL", "m")]));

        install("alice");
        assert_eq!(read(), pairs(&[("API_KEY", "alice-old"), ("MODEL", "a")]));
    }
}
