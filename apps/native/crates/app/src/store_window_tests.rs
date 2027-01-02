//! Window ▸ Store against a fixture Store on this Mac that follows the
//! registry's wire contract (packages/registry/src/wire) and signs its
//! releases with a test key, driven by clicks as a person would.
use crate::store_window::{Load, Page, Services, StoreWindow};
use pm_services::surfaces::store::KINDS;
use ed25519_dalek::{Signer, SigningKey};
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use pm_compat_runner::store_install;
use pm_design::{Accessibility, Scheme, Tokens};
use pm_kernel::{Kernel, KernelConfig};
use pm_store_host::{
    artifact::{FileSeal, ReleaseStatement, SignedRelease, TrustStore},
    identity::ExtensionId,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const GLOW_REPO: &str = "5a1c0000-0000-4000-8000-000000000001";
pub const NOTES_REPO: &str = "5a1c0000-0000-4000-8000-000000000002";
pub const GLOW_OLD: &str = "5a1c0000-0000-4000-8000-0000000000a1";
pub const GLOW_NEW: &str = "5a1c0000-0000-4000-8000-0000000000a2";
/// Soft Glow 1.2.0: served by id only, never listed, for a test that needs
/// the original's next release after 1.1.0.
pub const GLOW_NEXT: &str = "5a1c0000-0000-4000-8000-0000000000a3";
pub const NOTES_ONE: &str = "5a1c0000-0000-4000-8000-0000000000b1";
pub const TALLY_REPO: &str = "5a1c0000-0000-4000-8000-000000000003";
pub const TALLY_ONE: &str = "5a1c0000-0000-4000-8000-0000000000c1";
#[path = "store_profile_tests.rs"]
mod profile;

const PUBLISHER: &str = "fixture-publisher";
const KEY_ID: &str = "fixture-key";
const SEED: [u8; 32] = [9; 32];
const GLOW_ICON_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
// Valid 1x1 transparent PNG.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// A release: (id, repo, extension id, name, version, published).
type Release = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);
const RELEASES: [Release; 5] = [
    (
        GLOW_OLD,
        GLOW_REPO,
        "soft-glow",
        "Soft Glow",
        "1.0.0",
        "2026-10-01T09:00:00Z",
    ),
    (
        GLOW_NEW,
        GLOW_REPO,
        "soft-glow",
        "Soft Glow",
        "1.1.0",
        "2026-11-02T09:00:00Z",
    ),
    (
        NOTES_ONE,
        NOTES_REPO,
        "shot-notes",
        "Shot Notes",
        "2.0.0",
        "2026-09-19T09:00:00Z",
    ),
    (
        TALLY_ONE,
        TALLY_REPO,
        "tally-panel",
        "Tally",
        "1.0.0",
        "2026-10-20T09:00:00Z",
    ),
    (
        GLOW_NEXT,
        GLOW_REPO,
        "soft-glow",
        "Soft Glow",
        "1.2.0",
        "2026-12-01T09:00:00Z",
    ),
];
/// The extension API a release is written for: Tally is a v4 surface.
fn api_version(release: &Release) -> u64 {
    if release.1 == TALLY_REPO { 4 } else { 3 }
}
/// Tally: a v4 panel that counts clicks, offers a command, adds a null layer
/// (an editing command, under `project:write`), and asks for the home folder,
/// which a Store extension is refused (it needs full access). It declares the
/// clipboard and `project:write`, which installing it grants.
const TALLY_TSX: &str = "import { Section } from 'powermove/ui';
import { useState } from 'powermove/hooks';

let ctx: any;
export function activate(context: any) {
  ctx = context;
  context.commands.register({ id: 'reset', title: 'Reset Tally' }, () => {});
}

export function view() {
  const [count, setCount] = useState(0);
  const [note, setNote] = useState('');
  const findHome = () =>
    ctx.fs.homeDir().then(setNote, (e: any) => setNote(String(e?.message ?? e)));
  const addNull = () =>
    ctx.workspace.runCommand('newNull').then(
      () => setNote('Added a null layer'),
      (e: any) => setNote(String(e?.message ?? e)),
    );
  return (
    <Section title=\"Tally\">
      <text id=\"tally:count\">{`Tallied ${count}`}</text>
      <button id=\"tally:add\" role=\"button\" label=\"Tally\" onClick={() => setCount(count + 1)}>Tally</button>
      <button id=\"tally:home\" role=\"button\" label=\"Find home folder\" onClick={findHome}>Find home folder</button>
      <button id=\"tally:null\" role=\"button\" label=\"Add null layer\" onClick={addNull}>Add null layer</button>
      <text id=\"tally:note\">{note}</text>
    </Section>
  );
}
";
fn files(release: &Release) -> Vec<(String, Vec<u8>)> {
    let (_, _, id, name, version, _) = *release;
    if id == "tally-panel" {
        let manifest = json!({"id":id,"name":name,"version":version,"apiVersion":4,
            "entry":"index.tsx","permissions":["clipboard","project:write"]});
        return vec![
            ("manifest.json".into(), manifest.to_string().into_bytes()),
            ("index.tsx".into(), TALLY_TSX.as_bytes().to_vec()),
        ];
    }
    let network = release.0 == GLOW_NEW || release.0 == GLOW_NEXT;
    let manifest = json!({"id":id,"name":name,"version":version,"apiVersion":3,
        "permissions": if network { vec!["network"] } else { Vec::new() },
        "links": if network { vec!["https://preview.example"] } else { Vec::new() }});
    let source = if id == "soft-glow" {
        "export default function(api: any){api.effects.register({id:'glow',label:'Soft Glow',group:'Stylize',params:[{k:'amount',label:'Amount',min:0,max:1,def:0.5}],frag:'o = src(v_uv) * (1.0 + u_amount);'});}"
    } else {
        "export default function(api: any){api.commands.register({id:'note',label:'Add Shot Note',run(){}});}"
    };
    let mut files = vec![
        ("manifest.json".into(), manifest.to_string().into_bytes()),
        ("index.ts".into(), source.as_bytes().to_vec()),
    ];
    if id == "soft-glow" {
        files.push(("shaders/glow.frag".into(), GLOW_FRAG.as_bytes().to_vec()));
    }
    if id == "shot-notes" {
        files.push(("README.md".into(), NOTES_README.as_bytes().to_vec()));
    }
    files
}
/// What the listing's page reads under its table.
const NOTES_README: &str = "# Shot Notes

Notes beside every shot. They stay with the **project**, and `Add Shot Note` puts one at \
the playhead.

## Use it

1. Park the playhead on a shot.
2. Choose **Add Shot Note** from the command palette.
3. Type, then press Return.
   - Notes sort by timecode.
   - An empty note removes itself.

> Works best with one note a shot.

### Fields

| Name | Shown as | What it does |
| --- | --- | --- |
| Note | Text | What to remember about the shot |
| Status | Tag | Whether it still needs work |

```ts
api.commands.register({ id: 'note', label: 'Add Shot Note' });
```

## Credits

Based on the [slate notes](https://example.com/slate).
";
/// A shader in a folder, so the Store page's file list has one to open.
const GLOW_FRAG: &str = "precision mediump float;

uniform sampler2D u_source;
uniform float u_amount;
varying vec2 v_uv;

// Highlights above the knee bloom outwards; the rest passes through.
const float KNEE = 0.62;

vec3 bloom(vec2 uv) {
\tvec3 sum = vec3(0.0);
\tfor (int i = -4; i <= 4; i++) {
\t\tsum += max(texture2D(u_source, uv + vec2(float(i) * 0.004, 0.0)).rgb - KNEE, 0.0);
\t}
\treturn sum / 9.0;
}

void main() {
\tvec4 base = texture2D(u_source, v_uv);
\tgl_FragColor = vec4(base.rgb + bloom(v_uv) * u_amount, base.a);
}
";
fn archive(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, name, bytes.as_slice())
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}
fn signed(release: &Release) -> (SignedRelease, Vec<u8>) {
    let files = files(release);
    let bytes = archive(&files);
    let statement = ReleaseStatement {
        format: 1,
        key_id: KEY_ID.into(),
        publisher: PUBLISHER.into(),
        extension: ExtensionId::new(release.2).unwrap(),
        release_id: release.0.into(),
        archive_sha256: format!("{:x}", Sha256::digest(&bytes)),
        files: files
            .iter()
            .map(|(name, data)| {
                let seal = FileSeal {
                    sha256: format!("{:x}", Sha256::digest(data)),
                    bytes: data.len() as u64,
                };
                (name.clone(), seal)
            })
            .collect(),
    };
    let signature = SigningKey::from_bytes(&SEED)
        .sign(&statement.signing_bytes().unwrap())
        .to_vec();
    (
        SignedRelease {
            statement,
            signature,
        },
        bytes,
    )
}
/// A release as the Store keeps it in Git: its commit (after the release
/// before it in its listing), its tree, and its objects as `/objects`
/// frames them.
/// A fixture release's files and commit, as the Store serves them.
pub fn release_files(id: &str) -> (Vec<(String, Vec<u8>)>, String) {
    let release = RELEASES.iter().find(|r| r.0 == id).unwrap();
    (files(release), git(release).0)
}
fn git(release: &Release) -> (String, String, Vec<u8>) {
    use pm_services::surfaces::publish_tree::{self, Input, Kind};
    let inputs: Vec<Input> = files(release)
        .into_iter()
        .map(|(path, bytes)| Input { path, bytes })
        .collect();
    let snapshot = publish_tree::snapshot(&inputs).unwrap();
    let parent = RELEASES
        .iter()
        .take_while(|r| r.0 != release.0)
        .filter(|r| r.1 == release.1)
        .last()
        .map(|r| git(r).0);
    let message = format!("fixture/{} {}", release.2, release.4);
    let commit = publish_tree::encode_commit(
        &snapshot.tree_sha,
        parent.as_deref(),
        "fixture",
        1_790_000_000,
        &message,
    );
    let sha = publish_tree::hash_object(Kind::Commit, &commit);
    let mut frames = Vec::new();
    let all = std::iter::once((sha.clone(), Kind::Commit, commit)).chain(
        snapshot
            .objects
            .into_iter()
            .map(|o| (o.sha, o.kind, o.body)),
    );
    for (id, kind, body) in all {
        let loose = publish_tree::encode_loose(kind, &body);
        frames.extend((0..20).map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap()));
        frames.extend((loose.len() as u32).to_be_bytes());
        frames.extend(loose);
    }
    (sha, snapshot.tree_sha, frames)
}
fn summary(release: &Release) -> Value {
    let files = files(release);
    let size = archive(&files).len();
    json!({"id":release.0,"version":release.4,"publishedAt":release.5,"apiVersion":api_version(release),"sizeBytes":size,"fileCount":files.len(),"yankedAt":null})
}
/// A fixture Store from before Soft Glow 1.1.0 (`serve_fixture_store`, for
/// installing the older release on screen and then updating it).
static BEFORE_UPDATE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
fn released() -> impl DoubleEndedIterator<Item = &'static Release> {
    let before = BEFORE_UPDATE.load(std::sync::atomic::Ordering::Relaxed);
    RELEASES
        .iter()
        .filter(move |r| r.0 != GLOW_NEXT && !(before && r.0 == GLOW_NEW))
}
fn listing(repo: &str) -> Value {
    let latest = released().rev().find(|r| r.1 == repo).unwrap();
    let (category, tagline, permissions) = match repo {
        GLOW_REPO => (
            "effects",
            "A soft bloom for highlights.",
            // Only 1.1.0 asks for it.
            if latest.0 == GLOW_NEW { json!(["network"]) } else { json!([]) },
        ),
        TALLY_REPO => (
            "panels",
            "Count anything, one click at a time.",
            json!(["clipboard", "project:write"]),
        ),
        _ => ("panels", "Notes beside every shot.", json!([])),
    };
    let icon_url = if repo == GLOW_REPO {
        json!(format!("/v1/store/icons/{GLOW_ICON_HASH}.png"))
    } else {
        Value::Null
    };
    json!({"repoId":repo,"owner":{"id":"5a1c0000-0000-4000-8000-0000000000ff","handle":"fixture","tombstoned":false,"verified":true,
            "name":"Mara Lindqvist","avatarUrl":profile::picture_path()},
        "slug":latest.2,"name":latest.3,"tagline":tagline,"category":category,"iconUrl":icon_url,"visibility":"public",
        "latest":summary(latest),"permissions":permissions,"installCount":3,"forkCount":0,"licence":"MIT",
        "forkedFrom":(repo == TALLY_REPO).then(|| profile::tally_origin()),"createdAt":"2026-09-01T00:00:00Z","updatedAt":latest.5})
}
fn detail(repo: &str) -> Value {
    let mut value = listing(repo);
    value["about"] = Value::Null;
    value["moderation"] = json!("none");
    value["releases"] = released()
        .rev()
        .filter(|r| r.1 == repo)
        .map(|r| {
            let mut release = summary(r);
            let (commit, tree, _) = git(r);
            release["repoId"] = json!(repo);
            release["commitSha"] = json!(commit);
            release["treeSha"] = json!(tree);
            release["notes"] = json!(if r.4 == "1.1.0" {
                "Smoother falloff."
            } else {
                "First release."
            });
            release["manifest"] = json!({"id":r.2,"name":r.3,"version":r.4,"apiVersion":api_version(r),
                "contributes":[match repo { GLOW_REPO => "effects", TALLY_REPO => "panels", _ => "commands" }],
                "vars":[],"permissions": match r.0 { GLOW_NEW => vec!["network"], TALLY_ONE => vec!["clipboard", "project:write"], _ => Vec::new() },"links": if r.0 == GLOW_NEW { vec!["https://preview.example"] } else { Vec::new() },"forkedFrom":null,
                "description":"Synthetic fixture extension."});
            release
        })
        .collect();
    value
}
/// A published release: (version, commit, tree, parent commit).
pub type Published = (String, String, String, Option<String>);
/// The account side of the fixture: one person, sessions by bearer token.
#[derive(Default)]
pub struct Account {
    challenges: std::collections::BTreeMap<String, String>,
    sessions: std::collections::BTreeSet<String>,
    email: String,
    handle: Option<String>,
    remember: bool,
    pub installs: Vec<(String, String)>,
    pub deleted: bool,
    /// Workspaces others are in, whose only owner the account is.
    pub alone: Vec<Value>,
    /// Uploaded objects, each inflated and checked against its id.
    pub objects: std::collections::BTreeMap<String, Vec<u8>>,
    /// Published releases by `handle/slug`: (version, commit, tree, parent).
    pub releases: std::collections::BTreeMap<String, Vec<Published>>,
    /// A Store that answers for one release with another's envelope and archive.
    pub replay: Option<(&'static str, &'static str)>,
    /// A Store from before releases were served as git objects.
    pub no_objects: bool,
    /// The release each new listing named as its origin (`originReleaseId`).
    pub origins: std::collections::BTreeMap<String, String>,
    /// What a fork's first release named in `forkedFrom`: its lineage,
    /// which every later release must name too.
    pub lineage: std::collections::BTreeMap<String, String>,
    /// What they saved on their public profile.
    pub person: serde_json::Map<String, Value>,
    /// Withdrawn releases, as `handle/slug@version`.
    pub withdrawn: std::collections::BTreeSet<String>,
}
/// The manifest of an uploaded commit's tree, as the registry reads it.
fn uploaded_manifest(a: &Account, commit: &str) -> Option<Value> {
    let inflated = |sha: &str| -> Option<&[u8]> {
        let object = a.objects.get(sha)?;
        Some(&object[object.iter().position(|b| *b == 0)? + 1..])
    };
    let body = std::str::from_utf8(inflated(commit)?).ok()?;
    let tree = body.lines().next()?.strip_prefix("tree ")?;
    let mut rest = inflated(tree)?;
    while !rest.is_empty() {
        let nul = rest.iter().position(|b| *b == 0)?;
        let name = &rest[rest.iter().position(|b| *b == b' ')? + 1..nul];
        let sha: String = rest[nul + 1..nul + 21].iter().map(|b| format!("{b:02x}")).collect();
        if name == b"manifest.json" {
            return serde_json::from_slice(inflated(&sha)?).ok();
        }
        rest = &rest[nul + 21..];
    }
    None
}
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
/// A git object id of inflated `<type> <size>\0<body>` bytes.
mod sha1_smol_free {
    pub fn hash(bytes: &[u8]) -> String {
        use sha1::Digest;
        sha1::Sha1::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}
impl Account {
    pub fn sessions_clear(&mut self) {
        self.sessions.clear();
    }
}
/// The model server's API key.
pub const MODEL_KEY: &str = "fixture-model-key";
/// The emailed code the fixture accepts.
pub const CODE: &str = "424242";
fn cloud(
    method: &str,
    path: &str,
    head: &str,
    body: &[u8],
    account: &Mutex<Account>,
) -> Option<(u16, Vec<u8>)> {
    use base64::Engine;
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let request: Value = serde_json::from_slice(body).unwrap_or_default();
    let mut a = account.lock().unwrap();
    let bearer = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("authorization")
            .then(|| v.trim().strip_prefix("Bearer ").map(str::to_owned))?
    });
    let authed = bearer.as_ref().is_some_and(|t| a.sessions.contains(t));
    let json = |v: Value| Some((200, v.to_string().into_bytes()));
    let fail =
        |status: u16, code: &str| Some((status, json!({ "error": code }).to_string().into_bytes()));
    let session = |a: &mut Account| {
        let token = format!("fixture-session-{}", a.sessions.len() + 1);
        a.sessions.insert(token.clone());
        json!({"token":token,"expiresAt":"2099-01-01T00:00:00.000Z"})
    };
    let me = |a: &Account| {
        json!({"user":{"id":"fixture-user","name":null,"email":a.email,"image":null},
        "publisher":a.handle.as_ref().map(|h| json!({"id":"5a1c0000-0000-4000-8000-0000000000ee","handle":h,"tombstoned":false,"verified":false})),
        "settings":{"rememberInstalls":a.remember}})
    };
    // An OpenAI-compatible model server: any key but a wrong one.
    let wrong_key = bearer
        .as_deref()
        .is_some_and(|k| k != MODEL_KEY && !a.sessions.contains(k));
    match (method, path) {
        ("GET", "/v1/models") if wrong_key => fail(401, "unauthorized"),
        ("GET", "/v1/models") => json(json!({"data":[{"id":"fixture-chat"},
            {"id":"fixture-vision","architecture":{"input_modalities":["text","image"]}},
            {"id":"no-tools","supported_parameters":["temperature"]}]})),
        ("POST", "/v1/chat/completions") if wrong_key => fail(401, "unauthorized"),
        ("POST", "/v1/chat/completions") => match request["model"].as_str() {
            Some("fixture-chat" | "fixture-vision") => {
                json(json!({"choices":[{"message":{"role":"assistant","content":"OK"}}]}))
            }
            _ => fail(404, "not_found"),
        },
        ("GET", p) if p.starts_with("/v1/store/x/") => {
            let coordinate = p.strip_prefix("/v1/store/x/")?;
            let releases = a.releases.get(coordinate)?;
            let (handle, slug) = coordinate.split_once('/')?;
            let id = |i: usize| format!("5a1c0000-0000-4000-8000-{:012x}", 0x100 + i);
            let withdrawn = |version: &str| a.withdrawn.contains(&format!("{coordinate}@{version}"));
            let latest = (0..releases.len()).rev().find(|i| !withdrawn(&releases[*i].0))?;
            // As the registry: only the owner reads the listing's head.
            let head = (authed && a.handle.as_deref() == Some(handle))
                .then(|| releases.last().map(|r| r.1.clone()))
                .flatten();
            let lineage = a.lineage.get(coordinate).and_then(|from| {
                let (origin, version) = from.rsplit_once('@')?;
                let (handle, slug) = origin.split_once('/')?;
                Some(json!({"handle":handle,"slug":slug,"version":version}))
            });
            json(json!({"repoId":"5a1c0000-0000-4000-8000-0000000000dd","head":head,
                "owner":{"id":"5a1c0000-0000-4000-8000-0000000000ee","handle":handle,"tombstoned":false,"verified":false},
                "slug":slug,"name":slug,"tagline":"","category":"effects","iconUrl":null,"visibility":"public",
                "latest":{"id":id(latest),"version":releases[latest].0,"publishedAt":"2026-11-09T00:00:00Z","apiVersion":3,"yankedAt":null},
                "permissions":[],"installCount":0,"forkCount":0,"licence":"MIT","forkedFrom":lineage,
                "createdAt":"2026-11-09T00:00:00Z","updatedAt":"2026-11-09T00:00:00Z","about":null,"moderation":"none",
                "releases":releases.iter().enumerate().rev().map(|(i, r)| json!({"id":id(i),"version":r.0,"commitSha":r.1,
                    "publishedAt":"2026-11-09T00:00:00Z","yankedAt":withdrawn(&r.0).then_some("2026-11-10T00:00:00Z"),
                    "notes":null,"apiVersion":3,"manifest":{}})).collect::<Vec<_>>()}))
        }
        // The registry's Google page, played by the review: it answers with
        // the return link a browser would follow.
        ("GET", "/v1/auth/desktop") => {
            let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
            let get = |k: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == k)
                    .map(|(_, v)| v.clone())
            };
            let (state, challenge) = (get("state")?, get("challenge")?);
            a.challenges.insert(state.clone(), challenge);
            Some((
                302,
                format!("powermove://auth?state={state}&token=browser-{state}").into_bytes(),
            ))
        }
        ("POST", "/v1/auth/desktop/exchange") => {
            let state = request["state"].as_str()?.to_owned();
            let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(request["verifier"].as_str()?)
                .ok()?;
            let challenge =
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
            if a.challenges.remove(&state) != Some(challenge)
                || request["token"].as_str() != Some(&format!("browser-{state}"))
            {
                return fail(401, "unauthorized");
            }
            a.email = "fixture@example.com".into();
            a.deleted = false;
            json(session(&mut a))
        }
        ("POST", "/v1/auth/email/send") => {
            a.email = request["email"].as_str()?.to_owned();
            json(json!({"ok":true}))
        }
        ("POST", "/v1/auth/email/verify") => {
            if request["otp"].as_str() != Some(CODE) || request["email"] != a.email.as_str() {
                return fail(401, "unauthorized");
            }
            a.deleted = false;
            json(session(&mut a))
        }
        (_, p)
            if p.starts_with("/v1/me")
                || p.starts_with("/v1/installs")
                || p.starts_with("/v1/objects")
                || p.starts_with("/v1/repos/")
                || p == "/v1/auth/sign-out" =>
        {
            if !authed {
                return fail(401, "unauthorized");
            }
            match (method, p) {
                ("GET", "/v1/me") => json(me(&a)),
                ("DELETE", "/v1/me") => {
                    let left = |w: &Value| request["workspaces"].as_array().is_none_or(|all| !all.contains(&w["id"]));
                    a.alone.retain(left);
                    if !a.alone.is_empty() {
                        let refused = json!({"error":"sole_owner","workspaces":a.alone});
                        return Some((409, refused.to_string().into_bytes()));
                    }
                    a.sessions.clear();
                    a.deleted = true;
                    a.handle = None;
                    Some((204, vec![]))
                }
                ("POST", "/v1/me/handle") => match request["handle"].as_str()? {
                    "taken" => fail(409, "handle_taken"),
                    "powermove" => fail(400, "handle_reserved"),
                    handle => {
                        a.handle = Some(handle.to_owned());
                        json(json!({"publisher":me(&a)["publisher"]}))
                    }
                },
                ("PATCH", "/v1/me/settings") => {
                    a.remember = request["rememberInstalls"].as_bool()?;
                    if !a.remember {
                        a.installs.clear();
                    }
                    json(json!({"settings":{"rememberInstalls":a.remember}}))
                }
                ("PATCH", "/v1/me/profile") => {
                    if request["name"] == "Powermove" {
                        return fail(400, "name_reserved");
                    }
                    for (key, value) in request.as_object()? {
                        let (key, value) = match key.as_str() {
                            "avatarPng" if value.is_null() => ("avatarUrl", Value::Null),
                            "avatarPng" => ("avatarUrl", json!(profile::picture_path())),
                            key => (key, value.clone()),
                        };
                        a.person.insert(key.to_owned(), value);
                    }
                    let mut publisher = profile::fixture(&[]);
                    publisher.as_object_mut()?.extend(a.person.clone());
                    json(json!({ "publisher": publisher }))
                }
                ("POST", "/v1/auth/sign-out") => {
                    if let Some(token) = &bearer {
                        a.sessions.remove(token);
                    }
                    json(json!({"ok":true}))
                }
                // Held to the app's API, as the Store holds every install
                // route: it answers with the listing's count as it stands.
                ("POST", "/v1/installs") if query.contains("api=4") => {
                    let repo = request["repoId"].as_str()?.to_owned();
                    let changed = !a.installs.iter().any(|(r, _)| *r == repo);
                    a.installs.retain(|(r, _)| *r != repo);
                    a.installs.push((repo.clone(), request["releaseId"].as_str()?.to_owned()));
                    let count = a.installs.iter().filter(|(r, _)| *r == repo).count();
                    json(json!({"changed":changed,"installCount":count}))
                }
                ("POST", "/v1/objects/missing") => {
                    let missing: Vec<&str> = request["shas"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|sha| !a.objects.contains_key(*sha))
                        .collect();
                    json(json!({ "missing": missing }))
                }
                ("POST", "/v1/objects") => {
                    let boundary = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-type")
                            .then(|| v.split("boundary=").nth(1).map(|b| b.trim().to_owned()))?
                    })?;
                    let mut stored = Vec::new();
                    let marker = format!("--{boundary}");
                    let text = body;
                    let mut at = 0;
                    while let Some(start) =
                        find(&text[at..], marker.as_bytes()).map(|i| at + i + marker.len())
                    {
                        let Some(end) = find(&text[start..], marker.as_bytes()).map(|i| start + i)
                        else {
                            break;
                        };
                        let part = &text[start..end];
                        at = end;
                        let Some(split) = find(part, b"\r\n\r\n") else {
                            continue;
                        };
                        let headers = String::from_utf8_lossy(&part[..split]);
                        let sha = headers
                            .split("name=\"")
                            .nth(1)?
                            .split('"')
                            .next()?
                            .to_owned();
                        let data = &part[split + 4..part.len() - 2];
                        let mut inflated = Vec::new();
                        use std::io::Read;
                        flate2::read::ZlibDecoder::new(data)
                            .read_to_end(&mut inflated)
                            .ok()?;
                        let actual = {
                            use sha1_smol_free::hash;
                            hash(&inflated)
                        };
                        if actual != sha {
                            return Some((200, json!({"stored":[],"present":[],"rejected":[{"sha":sha,"code":"hash_mismatch"}]}).to_string().into_bytes()));
                        }
                        a.objects.insert(sha.clone(), inflated);
                        stored.push(sha);
                    }
                    json(json!({"stored":stored,"present":[],"rejected":[]}))
                }
                ("PUT", p) if p.starts_with("/v1/repos/") => {
                    let rest = p.strip_prefix("/v1/repos/")?.strip_suffix("/releases")?;
                    let (handle, _) = rest.split_once('/')?;
                    if a.handle.as_deref() != Some(handle) {
                        return fail(403, "not_owner");
                    }
                    let commit = request["commitSha"].as_str()?.to_owned();
                    let Some(object) = a.objects.get(&commit) else {
                        return fail(422, "commit_missing");
                    };
                    let text = String::from_utf8_lossy(object).into_owned();
                    let body = text.split_once('\0')?.1;
                    let tree = body.lines().next()?.strip_prefix("tree ")?.to_owned();
                    let parent = body
                        .lines()
                        .nth(1)
                        .and_then(|l| l.strip_prefix("parent "))
                        .map(str::to_owned);
                    if !a.objects.contains_key(&tree) {
                        return fail(422, "object_missing");
                    }
                    let version = request["version"].as_str()?.to_owned();
                    // As the registry: a release goes on the listing's head,
                    // and a fork's always names its lineage.
                    let forked = uploaded_manifest(&a, &commit)
                        .and_then(|m| m["forkedFrom"].as_str().map(str::to_owned));
                    let head = a.releases.get(rest).and_then(|r| r.last()).map(|r| r.1.clone());
                    if a.releases.contains_key(rest) && parent != head {
                        return fail(409, "head_moved");
                    }
                    match a.lineage.get(rest) {
                        Some(lineage) if forked.as_ref() != Some(lineage) => {
                            return fail(422, "manifest_invalid");
                        }
                        _ => {}
                    }
                    if let Some(origin) = request["originReleaseId"].as_str() {
                        a.origins.insert(rest.to_owned(), origin.to_owned());
                        if let Some(from) = forked {
                            a.lineage.insert(rest.to_owned(), from);
                        }
                    }
                    let releases = a.releases.entry(rest.to_owned()).or_default();
                    if releases.iter().any(|r| r.0 == version) {
                        return fail(409, "version_exists");
                    }
                    releases.push((version.clone(), commit.clone(), tree.clone(), parent));
                    let id = format!(
                        "5a1c0000-0000-4000-8000-{:012x}",
                        0x100 + releases.len() - 1
                    );
                    json(
                        json!({"repo":{"repoId":"5a1c0000-0000-4000-8000-0000000000dd"},
                        "release":{"id":id,"version":version,"commitSha":commit,"treeSha":tree}}),
                    )
                }
                ("DELETE", p) if query.contains("api=4") => {
                    let repo = p.strip_prefix("/v1/installs/")?;
                    let before = a.installs.len();
                    a.installs.retain(|(r, _)| r != repo);
                    json(json!({"changed":a.installs.len() < before,"installCount":0}))
                }
                _ => None,
            }
        }
        _ => None,
    }
}
fn route(method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let json = |v: Value| (200, v.to_string().into_bytes());
    // As the registry: an app that names no extension API runs up to 3, and
    // is offered only what it can run.
    let api: u64 = url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "api")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(3);
    let runs = |release: &Release| api_version(release) <= api;
    let all: Vec<&str> = [GLOW_REPO, NOTES_REPO, TALLY_REPO]
        .into_iter()
        .filter(|repo| released().rev().find(|r| r.1 == *repo).is_some_and(runs))
        .collect();
    let listed = |repos: &[&str]| -> Vec<Value> {
        repos.iter().filter(|r| all.contains(r)).map(|r| listing(r)).collect()
    };
    match (method, path) {
        ("GET", "/v1/store/browse") => json(json!({"sections":[
            {"id":"featured","title":"Featured","items":listed(&[GLOW_REPO, NOTES_REPO, TALLY_REPO])},
            {"id":"new","title":"New","items":listed(&[GLOW_REPO])},
            {"id":"panels","title":"Panels","items":listed(&[NOTES_REPO, TALLY_REPO])}]})),
        ("GET", "/v1/store/extensions") => {
            let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
            let get = |k: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == k)
                    .map(|(_, v)| v.clone())
            };
            let items: Vec<Value> = all
                .iter()
                .map(|repo| listing(repo))
                .filter(|l| get("category").is_none_or(|c| l["category"] == c.as_str()))
                .filter(|l| {
                    get("q").is_none_or(|q| {
                        l["name"]
                            .as_str()
                            .unwrap()
                            .to_lowercase()
                            .contains(&q.to_lowercase())
                    })
                })
                .collect();
            json(json!({"items":items,"nextCursor":null}))
        }
        ("POST", "/v1/store/versions") => {
            let request: Value = serde_json::from_slice(body).unwrap_or_default();
            let items: Vec<Value> = request["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    let repo = item["repoId"].as_str().unwrap_or_default();
                    let newest = released().rev().find(|r| r.1 == repo);
                    let latest = newest.filter(|r| runs(r));
                    json!({"repoId":repo,"state":if newest.is_some() {"ok"} else {"removed"},
                        "ownerPublisherId":"5a1c0000-0000-4000-8000-0000000000ff","current":{"yanked":false},
                        "latest":latest.map(|r| json!({"releaseId":r.0,"version":r.4,"treeSha":"a".repeat(40),
                            "tarSha256":format!("{:x}", Sha256::digest(signed(r).1)),"apiVersion":api_version(r)})),
                        "handle":"fixture","slug":newest.map(|r| r.2)})
                })
                .collect();
            json(json!({ "items": items }))
        }
        ("GET", path) => {
            if path == format!("/v1/store/icons/{GLOW_ICON_HASH}.png") {
                return (200, TINY_PNG.to_vec());
            }
            if path == profile::picture_path() {
                return (200, profile::picture());
            }
            if let Some(handle) = path.strip_prefix("/v1/store/publishers/") {
                return match handle {
                    "fixture" => json(profile::fixture(&listed(&all))),
                    "plain" => json(profile::plain()),
                    "new" => json(profile::new()),
                    "prolific" => json(profile::prolific(&listed(&all))),
                    _ => (404, br#"{"error":"not_found"}"#.to_vec()),
                };
            }
            if let Some(rest) = path.strip_prefix("/v1/store/x/fixture/") {
                return match all.iter().find(|repo| listing(repo)["slug"] == rest) {
                    Some(repo) => json(detail(repo)),
                    None => (404, br#"{"error":"not_found"}"#.to_vec()),
                };
            }
            let release = path.strip_prefix("/v1/store/releases/").and_then(|rest| {
                let (id, what) = rest.split_once('/').unwrap_or((rest, ""));
                Some((RELEASES.iter().find(|r| r.0 == id)?, what))
            });
            match release {
                // The registry's record of a release.
                Some((r, "")) => {
                    let (commit, tree, _) = git(r);
                    json(
                        json!({"id":r.0,"repoId":r.1,"version":r.4,"commitSha":commit,"treeSha":tree,
                        "tarSha256":format!("{:x}", Sha256::digest(signed(r).1)),"manifest":{"id":r.2},
                        "handle":"fixture","slug":r.2}),
                    )
                }
                Some((release, "signature")) => {
                    json(serde_json::to_value(signed(release).0).unwrap())
                }
                Some((release, "tar")) => (200, signed(release).1),
                Some((release, "objects")) => (200, git(release).2),
                _ => (404, br#"{"error":"not_found"}"#.to_vec()),
            }
        }
        _ => (404, br#"{"error":"not_found"}"#.to_vec()),
    }
}
/// Serves the fixture Store on loopback, with the account the test reads back.
pub fn serve_with(port: u16, account: Arc<Mutex<Account>>) -> String {
    serve_delayed(port, account, Duration::ZERO)
}

fn serve_delayed(port: u16, account: Arc<Mutex<Account>>, delay: Duration) -> String {
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let origin = format!(
        "http://127.0.0.1:{}/",
        listener.local_addr().unwrap().port()
    );
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let account = account.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut data = Vec::new();
                let mut buffer = [0; 8192];
                let (head, body) = loop {
                    let n = stream.read(&mut buffer).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&buffer[..n]);
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..end]).into_owned();
                        let length = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        while data.len() < end + 4 + length {
                            let n = stream.read(&mut buffer).unwrap_or(0);
                            if n == 0 {
                                break;
                            }
                            data.extend_from_slice(&buffer[..n]);
                        }
                        break (head, data[end + 4..].to_vec());
                    }
                };
                let mut line = head.lines().next().unwrap_or_default().split(' ');
                let (method, path) = (line.next().unwrap_or(""), line.next().unwrap_or(""));
                if method == "GET" && path.starts_with("/v1/store/") && !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                let replay = account.lock().unwrap().replay;
                let path = &match replay {
                    Some((asked, served)) => path.replace(asked, served),
                    None => path.to_owned(),
                };
                let no_objects = account.lock().unwrap().no_objects;
                // The app names its API version on every Store read (`?api=4`).
                let bare = path.split_once('?').map_or(path.as_str(), |(bare, _)| bare);
                let (status, reply) = if no_objects && bare.ends_with("/objects") {
                    (404, br#"{"error":"not_found"}"#.to_vec())
                } else {
                    cloud(method, path, &head, &body, &account)
                        .unwrap_or_else(|| route(method, path, &body))
                };
                // A redirect's body is where it goes.
                let location = if status == 302 {
                    format!("Location: {}\r\n", String::from_utf8_lossy(&reply))
                } else {
                    String::new()
                };
                let kind = if bare.ends_with("/tar") {
                    "application/gzip"
                } else {
                    "application/json"
                };
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {status} OK\r\n{location}Content-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.len()
                    )
                    .as_bytes(),
                );
                let _ = stream.write_all(&reply);
            });
        }
    });
    origin
}
/// `publisher:key-id:<hex>`, the `--dev-store-key` a development build takes.
pub fn key_spec() -> String {
    let key = SigningKey::from_bytes(&SEED).verifying_key();
    let hex: String = key.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{PUBLISHER}:{KEY_ID}:{hex}")
}

/// For on-screen reviews: `cargo test -p pm-native-app serve_fixture_store --
/// --ignored --nocapture` serves until stopped and prints the arguments.
#[test]
#[ignore]
fn serve_fixture_store() {
    let port = std::env::var("PM_FIXTURE_STORE_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(4170);
    let delay = std::env::var("PM_FIXTURE_STORE_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(Duration::ZERO, Duration::from_millis);
    BEFORE_UPDATE.store(
        std::env::var_os("PM_FIXTURE_STORE_BEFORE_UPDATE").is_some(),
        std::sync::atomic::Ordering::Relaxed,
    );
    let origin = serve_delayed(port, Arc::default(), delay);
    println!("--dev-store-origin {origin} --dev-store-key {}", key_spec());
    println!("emailed sign-in code: {CODE}");
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

struct Fixture {
    profile: tempfile::TempDir,
    kernel: Arc<Mutex<Kernel>>,
    origin: &'static str,
}
fn fixture() -> Fixture {
    fixture_with(Arc::default())
}
fn fixture_with(account: Arc<Mutex<Account>>) -> Fixture {
    Fixture {
        profile: tempfile::tempdir().unwrap(),
        kernel: Arc::new(Mutex::new(Kernel::new(KernelConfig::default()))),
        origin: Box::leak(serve_with(0, account).into_boxed_str()),
    }
}
fn services(f: &Fixture, signed: bool) -> Services {
    let origin = f.origin;
    let mut trust = TrustStore::default();
    trust
        .trust(
            PUBLISHER.into(),
            KEY_ID.into(),
            SigningKey::from_bytes(&SEED).verifying_key(),
        )
        .unwrap();
    Services {
        client: Arc::new(move || {
            let transport: Box<dyn pm_services::store::StoreTransport + Send> =
                Box::new(Loopback { origin });
            pm_services::store::StoreClient::new(origin, transport)
        }),
        kernel: f.kernel.clone(),
        // Publishing has its own tests (cloud_tests); signed out here.
        account: {
            let profile = f.profile.path().to_owned();
            Arc::new(move || crate::cloud::Http::new(origin, Box::new(NoVault), profile.clone()))
        },
        profile: f.profile.path().canonicalize().unwrap(),
        source: signed.then(|| {
            Arc::new(store_install::Source {
                origin,
                trust,
                signed: true,
            })
        }),
    }
}
/// A build without a Store key: releases install by the registry's record.
fn registry(f: &Fixture) -> Services {
    Services {
        source: Some(Arc::new(store_install::Source {
            origin: f.origin,
            trust: TrustStore::default(),
            signed: false,
        })),
        ..services(f, true)
    }
}
struct NoVault;
impl crate::cloud::Vault for NoVault {
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn write(&mut self, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn delete(&mut self) -> Result<(), String> {
        Ok(())
    }
}
/// The window's transport is the system HTTP stack held to one origin; the
/// fixture reaches it the same way.
struct Loopback {
    origin: &'static str,
}
impl pm_services::store::StoreTransport for Loopback {
    fn send(
        &mut self,
        request: pm_services::store::Request,
        max: usize,
    ) -> pm_services::Result<pm_services::store::Response> {
        let post = request.method == pm_services::store::Method::PostVersions;
        let response = pm_compat_runner::net::send(
            pm_runtime_v8::FetchRequest {
                url: request.url.into(),
                method: if post { "POST" } else { "GET" }.into(),
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: request
                    .body
                    .map(|b| serde_json::to_vec(&b).unwrap())
                    .unwrap_or_default(),
                max_response_bytes: max,
                deadline: Instant::now() + Duration::from_secs(10),
            },
            pm_compat_runner::net::Reach::Origin(self.origin),
        )
        .map_err(|e| {
            pm_services::ServiceError::message(
                pm_services::ServiceErrorCode::Offline,
                e.to_string(),
            )
        })?;
        Ok(pm_services::store::Response {
            status: response.status,
            body: response.body,
        })
    }
}
fn open(
    cx: &mut TestAppContext,
    services: Services,
) -> (Entity<StoreWindow>, &mut VisualTestContext) {
    let tokens = Tokens::new(Scheme::Light, Accessibility::default());
    cx.add_window_view(move |_, cx| StoreWindow::new(services, tokens, cx))
}
/// Waits on the worker threads for real; the test scheduler can't see them.
fn settle(
    view: &Entity<StoreWindow>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&StoreWindow) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |v, _| done(v)) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "never settled: {what}: {:?} {:?}",
            view.read_with(cx, |v, _| v.detail.as_ref().map(|d| d.1.clone())),
            view.read_with(cx, |v, _| v.message.clone())
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
/// What a test's window shows: the stand-in where it hosts no controls (the
/// Mac), the control itself where that is drawn too.
fn on_screen(stand_in: &'static str, control: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { stand_in } else { control }
}
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}
fn ready<T>(load: &crate::store_window::Load<T>) -> bool {
    matches!(load, crate::store_window::Load::Ready(_))
}

/// Waits for a worker's answer to put `selector` on screen.
fn shown(cx: &mut VisualTestContext, selector: &'static str) {
    let start = Instant::now();
    while {
        cx.run_until_parked();
        cx.debug_bounds(selector).is_none()
    } {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{selector} never showed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[::core::prelude::v1::test]
fn store_source_browses_folders_and_opens_files_in_the_page() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    shown(cx, "store-row-soft-glow");
    click(cx, "store-row-soft-glow");
    shown(cx, "store-source-toggle");
    settle(&view, cx, "files ahead", |v| v.source_ready());
    // A release without a README has its listing's About.
    assert!(cx.debug_bounds("store-about").is_some());
    assert!(cx.debug_bounds("store-readme").is_none());
    assert!(cx.debug_bounds("store-api").is_some());

    // Read 3 Files: the facts and About give way to the tree, open on the
    // release's entry file.
    click(cx, "store-source-toggle");
    shown(cx, "store-code-lines");
    assert!(cx.debug_bounds("store-source-toggle").is_none());
    assert!(cx.debug_bounds("store-about").is_none());
    let bounds = |cx: &mut VisualTestContext, id| cx.debug_bounds(id);
    let folder = bounds(cx, "store-folder-shaders").unwrap();
    let nested = bounds(cx, "store-file-2").unwrap();
    let file = bounds(cx, "store-file-1").expect("index.ts");
    assert!(folder.top() < nested.top() && nested.top() < file.top());

    // A folder closes over its files and opens again; the text stays.
    click(cx, "store-folder-shaders");
    assert!(cx.debug_bounds("store-file-2").is_none());
    assert!(cx.debug_bounds("store-code").is_some());
    click(cx, "store-folder-shaders");
    click(cx, "store-file-2");
    shown(cx, "store-code-lines");

    // Details: the facts and About return.
    click(cx, "store-source-back");
    assert!(cx.debug_bounds("store-source-toggle").is_some());
    assert!(cx.debug_bounds("store-code").is_none());
    assert!(cx.debug_bounds("store-about").is_some());

    // One with a README shows that, not About.
    click(cx, "store-back");
    shown(cx, "store-row-shot-notes");
    click(cx, "store-row-shot-notes");
    shown(cx, "store-readme");
    assert!(cx.debug_bounds("store-about").is_none());
}

#[::core::prelude::v1::test]
fn slow_detail_keeps_its_page_shape_and_stale_replies_cannot_replace_it() {
    let f = Fixture {
        origin: Box::leak(
            serve_delayed(0, Arc::default(), Duration::from_millis(350)).into_boxed_str(),
        ),
        ..fixture()
    };
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    cx.run_until_parked();
    assert!(cx.debug_bounds("store-skeleton").is_some());
    settle(&view, cx, "storefront", |v| ready(&v.shelves));
    click(cx, "store-row-soft-glow");
    assert!(cx.debug_bounds("store-back").is_some());
    assert!(cx.debug_bounds("store-skeleton").is_some());
    click(cx, "store-back");
    click(cx, "store-row-shot-notes");
    assert!(cx.debug_bounds("store-skeleton").is_some());
    settle(&view, cx, "second detail", |v| {
        v.detail
            .as_ref()
            .is_some_and(|(item, load)| item.slug == "shot-notes" && ready(load))
    });
    assert!(cx.debug_bounds("store-skeleton").is_none());
}

#[::core::prelude::v1::test]
fn browse_open_an_extension_and_install_it_with_a_click() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront", |v| {
        ready(&v.shelves) && ready(&v.library)
    });
    click(cx, "store-row-soft-glow");
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });
    assert!(cx.debug_bounds("store-trust-info").is_some());
    // Version history shows every release, newest first.
    click(cx, "store-version-history");
    assert!(cx.debug_bounds("store-version-1.1.0").is_some());
    assert!(cx.debug_bounds("store-version-1.0.0").is_some());
    let action = view.read_with(cx, |v, _| {
        let crate::store_window::Load::Ready(detail) = &v.detail.as_ref().unwrap().1 else {
            unreachable!()
        };
        v.action(detail)
    });
    assert_eq!(action.label(), "Install");
    // Final review 2: it asks for network, and with no alert to ask in,
    // nothing installs.
    crate::store_window::consent_answer::set(None);
    click(cx, "store-action");
    settle(&view, cx, "unasked", |v| v.message.is_some());
    assert!(
        view.read_with(cx, |v, _| v.message.clone())
            .is_some_and(|m| m.contains("couldn’t ask you"))
    );
    assert!(!f.profile.path().join("extensions/soft-glow").exists());
    crate::store_window::consent_answer::set(Some(true));
    click(cx, "store-action");
    settle(&view, cx, "install", |v| {
        v.busy.is_none() && v.message.as_deref().is_some_and(|m| m.contains("installed"))
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some("Soft Glow is installed.")
    );
    // The install is a sealed Store folder that discovery finds with its marker.
    let found = pm_compat_runner::discovery::scan(&[f.profile.path().join("extensions")]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].store.as_ref().unwrap()["releaseId"], GLOW_NEW);
    settle(
        &view,
        cx,
        "library",
        |v| matches!(&v.library, crate::store_window::Load::Ready(items) if items.len() == 1),
    );
    // Installed and its secondary actions share the same header row.
    let action = cx.debug_bounds("store-action").expect("primary action");
    let menu = cx
        .debug_bounds("store-detail-more")
        .expect("secondary menu");
    assert_eq!(menu.center().y, action.center().y);
    assert!(menu.left() >= action.right());
    assert!(cx.debug_bounds("store-uninstall").is_none());
    click(cx, "store-back");
    assert!(view.read_with(cx, |v, _| v.detail.is_none()));
}

/// A v4 extension shared through the Store: installed with a click, it runs
/// in its confined helper and its panel is drawn from the surface it commits,
/// as a local one's is; what it calls passes its grants first.
#[::core::prelude::v1::test]
fn a_v4_extension_installs_from_the_store_and_runs_confined() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront", |v| {
        ready(&v.shelves) && ready(&v.library)
    });
    click(cx, "store-row-tally-panel");
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });
    crate::store_window::consent_answer::set(Some(true));
    click(cx, "store-action");
    settle(&view, cx, "install", |v| {
        v.busy.is_none() && v.message.is_some()
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some("Tally is installed.")
    );
    let found = pm_compat_runner::discovery::scan(&[f.profile.path().join("extensions")]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].store.as_ref().unwrap()["releaseId"], TALLY_ONE);

    // A window on this profile: the extension host compiles it as a confined
    // surface, and the panel host mounts it with its grants.
    let actor = pm_kernel::KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r##"{"id":"tally","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[],"fx":[]}"##).unwrap();
    kernel
        .open("tally", pm_kernel::OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let host = pm_compat_runner::host::ExtensionHost::start(pm_compat_runner::host::HostConfig {
        kernel: kernel.clone(),
        project: "tally".into(),
        roots: crate::extensions::roots(f.profile.path()),
        cache: f.profile.path().join("extension-cache"),
        owner: None,
        text: None,
        frames: None,
        rasters: None,
        clipboard: None,
        vars: None,
        wake: Arc::new(|| {}),
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let surface = loop {
        if let Some(surface) = host
            .surfaces()
            .into_iter()
            .find(|s| s["id"] == "tally-panel")
        {
            break surface;
        }
        assert!(Instant::now() < deadline, "{:?}", host.records());
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(surface["graph"]["confined"], true);
    // Installing from the page that listed its permissions granted them.
    let admit = host.store_admission()("tally-panel").unwrap();
    admit("platform.enqueue/ext.clipboard.writeText").unwrap();
    admit("platform.enqueue/ext.workspace.runCommand").unwrap();
    assert!(admit("platform.enqueue/ext.net.fetch").is_err());
    let mut panels = pm_builtins::Builtins::new(kernel.clone(), "tally", || {}).unwrap();
    panels.confine_store(host.store_admission());
    let finish = |ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = ticket.try_take() {
                return result.unwrap();
            }
            assert!(Instant::now() < deadline, "the extension did not answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    finish(
        panels
            .mount_extension("tally-panel", &surface["graph"], None)
            .unwrap(),
    );
    let until = |panels: &mut pm_builtins::Builtins, wanted: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let found = panels.take_publications().into_iter().rev().find(|p| {
                p.surface
                    .nodes()
                    .values()
                    .any(|node| node.text.contains(wanted))
            });
            if let Some(found) = found {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "{wanted}: {:?}",
                panels.take_errors()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let press = |panels: &pm_builtins::Builtins, p: &pm_builtins::Publication, id: &str| {
        let node = p
            .surface
            .nodes()
            .values()
            .find(|node| node.props.get("id") == Some(&json!(id)))
            .unwrap()
            .id;
        let event = "click";
        finish(
            panels
                .event(
                    "tally-panel",
                    p.generation,
                    p.surface.revision(),
                    node,
                    event,
                    Default::default(),
                )
                .unwrap(),
        );
    };
    let shown = until(&mut panels, "Tallied 0");
    let (_, commands) = panels.commands_since(0).unwrap();
    assert_eq!(commands[0]["title"], "Reset Tally");
    press(&panels, &shown, "tally:add");
    let counted = until(&mut panels, "Tallied 1");
    // An editing command runs under the granted project:write.
    press(&panels, &counted, "tally:null");
    let deadline = Instant::now() + Duration::from_secs(20);
    let request = loop {
        if let Some(found) = panels
            .take_platform_requests()
            .into_iter()
            .find(|r| r.operation == "ext.workspace.runCommand")
        {
            break found;
        }
        assert!(Instant::now() < deadline, "{:?}", panels.take_errors());
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(request.input["name"], "newNull");
    // The home folder is outside what a Store extension can reach.
    press(&panels, &counted, "tally:home");
    // The panel shows one plain sentence, never the host's error chain.
    let refused = "Tally needs full access to do this.";
    let shown = until(&mut panels, refused);
    let texts: Vec<_> = shown.surface.nodes().values().map(|n| &n.text).collect();
    assert!(texts.iter().any(|text| *text == refused), "{texts:?}");
    assert!(
        !texts.iter().any(|text| text.contains("Host(")),
        "{texts:?}"
    );
    panels.unmount_extension("tally-panel");
    panels.close();
    drop(host);
    actor.shutdown();
}

#[::core::prelude::v1::test]
fn kinds_and_search_narrow_the_catalog() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront", |v| ready(&v.shelves));
    // The kind is the header's text action, a menu (as Home's sort).
    assert!(cx.debug_bounds(on_screen("store-kind", "store.kinds")).is_some());
    assert!(cx.debug_bounds("store-sort").is_some());
    let panels = KINDS.iter().position(|(kind, _)| *kind == "panels");
    view.update(cx, |v, cx| v.set_kind_filter(panels, cx));
    settle(&view, cx, "panels", |v| {
        v.page == Page::Extensions && cx_rows(v) == ["shot-notes", "tally-panel"]
    });
    view.update(cx, |v, cx| v.set_kind_filter(None, cx));
    assert_eq!(view.read_with(cx, |v, _| v.page), Page::Extensions);
    view.update(cx, |v, cx| v.set_query("glow", cx));
    settle(&view, cx, "search", |v| cx_rows(v) == ["soft-glow"]);
    assert!(cx.debug_bounds("store-row-soft-glow").is_some());
    view.update(cx, |v, cx| v.set_query("nothing like it", cx));
    settle(&view, cx, "no results", |v| cx_rows(v).is_empty());
}
/// The Store's count after an install or uninstall shows at once in every
/// copy of its listing, not after the cached pages expire: the count it
/// answered with, never one added here (an update, or a report the Store
/// had already, counts nothing).
#[::core::prelude::v1::test]
fn a_counted_install_shows_at_once() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront", |v| ready(&v.shelves));
    let counts = |v: &StoreWindow, repo: &str| -> Vec<u64> {
        let Load::Ready(shelves) = &v.shelves else { return vec![] };
        shelves
            .iter()
            .flat_map(|s| &s.listings)
            .filter(|l| l.repo_id == repo)
            .map(|l| l.install_count)
            .collect()
    };
    let (repo, before) = view.read_with(cx, |v, _| {
        let Load::Ready(shelves) = &v.shelves else { unreachable!() };
        let listing = &shelves[0].listings[0];
        (listing.repo_id.clone(), counts(v, &listing.repo_id))
    });
    assert!(!before.is_empty());
    // The count the Store answered with, as it is: never one added here.
    for _ in 0..2 {
        view.update(cx, |v, _| v.counted(&repo, 7));
    }
    let after = view.read_with(cx, |v, _| counts(v, &repo));
    assert_eq!(after, vec![7; before.len()]);
    // Its page, too: the count there is the page's own copy.
    let glow = pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO)).unwrap();
    view.update(cx, |v, cx| v.open_detail(glow, cx));
    settle(&view, cx, "detail", |v| v.detail.as_ref().is_some_and(|d| ready(&d.1)));
    let page = |v: &StoreWindow| match &v.detail {
        Some((_, Load::Ready(detail))) => detail.listing.install_count,
        _ => unreachable!(),
    };
    view.update(cx, |v, _| v.counted(GLOW_REPO, 2));
    assert_eq!(view.read_with(cx, |v, _| page(v)), 2);
}
fn cx_rows(v: &StoreWindow) -> Vec<String> {
    v.rows_for_tests()
}

#[::core::prelude::v1::test]
fn library_shows_an_update_notice_and_updates_then_uninstall_archives() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    // An earlier install of 1.0.0.
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::Updates, cx));
    settle(&view, cx, "update notice", |v| {
        matches!(&v.library, crate::store_window::Load::Ready(items)
            if items.len() == 1 && items[0].update.as_ref().is_some_and(|u| u.0 == "1.1.0"))
    });
    click(cx, "store-update-soft-glow");
    settle(&view, cx, "update", |v| {
        v.busy.is_none()
            && matches!(&v.library, crate::store_window::Load::Ready(items)
                if items.len() == 1 && items[0].version == "1.1.0" && items[0].update.is_none())
    });
    // The replaced 1.0.0 folder is archived, never deleted.
    assert_eq!(
        std::fs::read_dir(profile.join("extensions/.archive"))
            .unwrap()
            .count(),
        1
    );
    // Uninstall (what the confirmation's Uninstall runs) archives it too.
    view.update(cx, |v, cx| {
        v.uninstall(
            "soft-glow".into(),
            "Soft Glow".into(),
            Some(GLOW_REPO.into()),
            cx,
        )
    });
    settle(&view, cx, "uninstall", |v| {
        v.busy.is_none()
            && matches!(&v.library, crate::store_window::Load::Ready(items) if items.is_empty())
    });
    assert!(!profile.join("extensions/soft-glow").exists());
    assert_eq!(
        std::fs::read_dir(profile.join("extensions/.archive"))
            .unwrap()
            .count(),
        2
    );
}

/// An update through the Store's git objects merges edits made on this Mac,
/// and the message line says what became of them.
fn update_with_an_edit(edit: (&str, &str), said: &str, then: impl FnOnce(&std::path::Path)) {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = registry(&f).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let history = pm_ext_history::History::new(&profile);
    let key = pm_ext_history::store_key(GLOW_REPO, "soft-glow");
    let release = Some(git(&RELEASES[0]).0);
    let named = |id: Option<pm_ext_history::ObjectId>| id.map(|id| id.to_string());
    assert_eq!(named(history.head(&key).unwrap().map(|v| v.id)), release);
    assert_eq!(named(history.tag(&key, "1.0.0").unwrap()), release);
    let folder = profile.join("extensions/soft-glow");
    std::fs::write(folder.join(edit.0), edit.1).unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, registry(&f));
    view.update(cx, |v, cx| v.set_page(Page::Updates, cx));
    settle(&view, cx, "update notice", |v| {
        matches!(&v.library, crate::store_window::Load::Ready(items)
            if items.len() == 1 && items[0].update.as_ref().is_some_and(|u| u.0 == "1.1.0"))
    });
    click(cx, "store-update-soft-glow");
    settle(&view, cx, "update", |v| {
        v.busy.is_none() && v.message.is_some()
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some(said)
    );
    // Edits that clashed are a click away, in the extension's History.
    if said.contains("History") {
        shown(cx, "store-show-history");
    } else {
        cx.run_until_parked();
        assert!(cx.debug_bounds("store-show-history").is_none());
    }
    let manifest = std::fs::read_to_string(folder.join("manifest.json")).unwrap();
    assert!(manifest.contains("1.1.0"), "{manifest}");
    assert_eq!(
        named(history.remote_head(&key).unwrap()),
        Some(git(&RELEASES[1]).0)
    );
    then(&folder);
}

#[::core::prelude::v1::test]
fn an_update_keeps_an_edit_that_fits_the_new_release_and_says_so() {
    let edited = GLOW_FRAG.replace("KNEE = 0.62", "KNEE = 0.5");
    update_with_an_edit(
        ("shaders/glow.frag", &edited),
        "Soft Glow is updated, and your edits are kept.",
        |folder| {
            assert_eq!(
                std::fs::read_to_string(folder.join("shaders/glow.frag")).unwrap(),
                edited
            );
        },
    );
}

#[::core::prelude::v1::test]
fn a_clashing_edit_installs_the_update_and_says_where_the_edit_is() {
    update_with_an_edit(
        (
            "manifest.json",
            r#"{"id":"soft-glow","name":"Soft Glow","version":"1.0.0","apiVersion":3,"description":"Mine"}"#,
        ),
        "Soft Glow is updated. Your edits to manifest.json clashed with it, so they’re in History, one version back.",
        |folder| {
            let manifest = std::fs::read_to_string(folder.join("manifest.json")).unwrap();
            assert!(!manifest.contains("Mine"));
        },
    );
}

#[::core::prelude::v1::test]
fn a_store_without_release_objects_still_installs_from_its_archive() {
    let account = Arc::new(Mutex::new(Account {
        no_objects: true,
        ..Account::default()
    }));
    let f = fixture_with(account);
    let profile = f.profile.path().canonicalize().unwrap();
    let installed = store_install::install_from(
        &registry(&f).source.unwrap(),
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_NEW,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.1.0",
            declared: Some(&["network".to_owned()]),
            approved: &["network".to_owned()],
        },
    )
    .unwrap();
    assert_eq!(installed.id, "soft-glow");
    assert!(
        profile
            .join("extensions/soft-glow/shaders/glow.frag")
            .is_file()
    );
    let history = pm_ext_history::History::new(&profile);
    let key = pm_ext_history::store_key(GLOW_REPO, "soft-glow");
    assert_eq!(history.remote_head(&key).unwrap(), None);

    // Its page still shows the release's files: this Mac's history has them.
    let mut cx = TestAppContext::single();
    let (_view, cx) = open(&mut cx, services(&f, true));
    shown(cx, "store-row-soft-glow");
    click(cx, "store-row-soft-glow");
    shown(cx, "store-source-toggle");
    click(cx, "store-source-toggle");
    shown(cx, "store-folder-shaders");
}

/// The files are fetched when the listing opens, so reading them shows them
/// at once.
#[::core::prelude::v1::test]
fn a_listings_files_are_ready_before_they_are_asked_for() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    shown(cx, "store-row-soft-glow");
    click(cx, "store-row-soft-glow");
    shown(cx, "store-source-toggle");
    settle(&view, cx, "files ahead", |v| v.source_ready());
    assert!(cx.debug_bounds("store-folder-shaders").is_none());
    click(cx, "store-source-toggle");
    assert!(cx.debug_bounds("store-folder-shaders").is_some());
    // Two highlights in the tree never touch.
    let upper = cx.debug_bounds("store-folder-shaders").unwrap();
    let lower = cx.debug_bounds("store-file-2").unwrap();
    assert!(lower.top() - upper.bottom() >= gpui::px(1.));
}

/// A release not installed here, on a Store that doesn't send git objects,
/// still shows its files: read from its archive, held to the registry's
/// record of it.
#[::core::prelude::v1::test]
fn a_release_on_a_store_without_objects_shows_its_files_from_its_archive() {
    let f = fixture_with(Arc::new(Mutex::new(Account {
        no_objects: true,
        ..Account::default()
    })));
    let mut cx = TestAppContext::single();
    let (_view, cx) = open(&mut cx, services(&f, true));
    shown(cx, "store-row-soft-glow");
    click(cx, "store-row-soft-glow");
    shown(cx, "store-source-toggle");
    click(cx, "store-source-toggle");
    shown(cx, "store-folder-shaders");
}

/// PM-435: a Library card that just runs has its switch in the corner and
/// turns the extension off and on without uninstalling it; its "…" menu has
/// v1.2.0's rest (Check for Updates, Show in Finder, Uninstall…).
#[::core::prelude::v1::test]
fn a_library_card_turns_its_extension_off_and_on_and_has_a_menu() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_NEW,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.1.0",
            declared: Some(&["network".to_owned()]),
            approved: &["network".to_owned()],
        },
    )
    .unwrap();
    let running = |f: &Fixture| {
        pm_compat_runner::StoreAuthority::state(f.kernel.as_ref())
            .extensions
            .get("soft-glow")
            .is_some_and(|e| e.enabled && !e.stopped_this_run())
    };
    assert!(running(&f));
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::Installed, cx));
    settle(
        &view,
        cx,
        "library",
        |v| matches!(&v.library, crate::store_window::Load::Ready(items) if items.len() == 1),
    );
    click(cx, on_screen("store-switch-soft-glow", "store.switch.soft-glow"));
    settle(&view, cx, "off", |_| !running(&f));
    assert!(
        profile.join("extensions/soft-glow").exists(),
        "off without uninstalling"
    );
    click(cx, on_screen("store-switch-soft-glow", "store.switch.soft-glow"));
    settle(&view, cx, "on again", |_| running(&f));
    // The "…" menu is the system's: Uninstall… after a separator.
    click(cx, "store-more-soft-glow");
    let rows: Vec<String> = crate::v4_native::last_menu()
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(rows[0], "Check for Updates", "{rows:?}");
    // Edited here, it can be published as the person's own version.
    assert_eq!(rows[1], "Publish Your Version…", "{rows:?}");
    assert_eq!(rows[rows.len() - 2..], ["", "Uninstall…"], "{rows:?}");
    assert!(
        !rows.iter().any(|r| r.starts_with("Turn")),
        "the switch is the corner: {rows:?}"
    );
    // A drawn menu stays open until the person closes it.
    assert_eq!(
        view.read_with(cx, |v, _| v.card_menu.is_none()),
        cfg!(target_os = "macos"),
        "closed unchosen"
    );
    assert!(running(&f));
}

/// An install that couldn't start says so where it's listed, in plain
/// words, with the way to its details; and Made by You reads this Mac again
/// each time it's shown.
#[::core::prelude::v1::test]
fn a_broken_install_says_it_couldnt_start_and_made_by_you_reloads() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let health = |record: &str| {
        use pm_compat_runner::StoreAuthority;
        let kernel = f.kernel.as_ref();
        let mut entry = kernel.state().extensions["soft-glow"].clone();
        if let Some(source) = entry.source.as_object_mut() {
            source.insert("hostRecord", pm_model::json::parse(record).unwrap());
        }
        kernel
            .transact(pm_kernel::state::StateTransaction {
                ops: vec![pm_kernel::state::StateOp::Extension(entry)],
                ..Default::default()
            })
            .unwrap();
    };
    health(
        r#"{"health":{"state":"activation-error","error":"JavaScript(\"Host(\\\"Store registration backend not attached for this kind\\\")\")"}}"#,
    );
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::Installed, cx));
    shown(cx, "store-details-soft-glow");
    assert_eq!(
        view.read_with(cx, |v, _| v.start_problem("soft-glow")).as_deref(),
        Some("It uses something Store extensions can’t do yet.")
    );
    // Files that don't build say so in plain words; the compiler's are for
    // the log.
    health(r#"{"health":{"state":"build-error","error":"index.ts:3:4: ERROR: Expected \";\" but found \"}\""}}"#);
    assert_eq!(
        view.read_with(cx, |v, _| v.start_problem("soft-glow")).as_deref(),
        Some("Its code couldn’t be built, so it can’t start.")
    );
    // Made by You: a folder added since the window opened is listed when
    // the page is shown again.
    let folder = profile.join("extensions/made-later");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"made-later","name":"Made Later","version":"1.0.0","apiVersion":3}"#,
    )
    .unwrap();
    std::fs::write(folder.join("index.ts"), "export default function () {}\n").unwrap();
    view.update(cx, |v, cx| v.set_page(Page::MadeByYou, cx));
    settle(&view, cx, "made by you", |v| {
        v.yours.iter().any(|item| item.id == "made-later")
    });
    shown(cx, "store-yours-made-later");
    // What an action said floats over the page's foot: nothing under it moves.
    let before = cx.debug_bounds("store-yours-made-later").unwrap();
    view.update(cx, |v, cx| {
        v.message = Some("Made Later is ready in Made by You.".into());
        cx.notify();
    });
    shown(cx, "store-message");
    assert_eq!(cx.debug_bounds("store-yours-made-later").unwrap(), before);
    // Back from a page opened over Made by You reads this Mac again too.
    let glow = pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO)).unwrap();
    view.update(cx, |v, cx| v.open_detail(glow, cx));
    let folder = profile.join("extensions/made-on-back");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"made-on-back","name":"Made On Back","version":"1.0.0","apiVersion":3}"#,
    )
    .unwrap();
    std::fs::write(folder.join("index.ts"), "export default function () {}\n").unwrap();
    view.update(cx, |v, cx| v.back(cx));
    settle(&view, cx, "made by you after back", |v| {
        v.yours.iter().any(|item| item.id == "made-on-back")
    });
}

/// Hand run D: an install whose files ask for access the person hasn't
/// allowed (an edit here) says it waits for their OK, with Allow…; allowed,
/// it is listed as any other.
#[::core::prelude::v1::test]
fn an_install_waiting_on_the_persons_ok_says_so_with_allow() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let manifest_path = profile.join("extensions/soft-glow/manifest.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["permissions"] = json!(["clipboard"]);
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::Installed, cx));
    shown(cx, "store-allow-soft-glow");
    assert_eq!(
        pm_services::surfaces::store::waiting_text(&["clipboard".into()]),
        "Waiting for your OK to use the clipboard"
    );
    assert_eq!(
        crate::store_window::waiting_words("Soft Glow", &["clipboard".into()]).0,
        "Allow Soft Glow to use the clipboard?"
    );
    store_install::allow_waiting(f.kernel.as_ref(), &profile, "soft-glow", &["clipboard".into()]).unwrap();
    view.update(cx, |v, cx| v.set_page(Page::Installed, cx));
    settle(&view, cx, "allowed", |v| {
        matches!(&v.library, crate::store_window::Load::Ready(items)
            if items.iter().any(|item| item.id == "soft-glow" && item.waiting.is_empty()))
    });
    assert!(cx.debug_bounds("store-allow-soft-glow").is_none());
}

/// PM-503: Turn Off / Turn On (the card menu's rows, the switch) never waits
/// on the kernel where it is asked: the write runs on a worker. Waiting on
/// the main thread, inside the menu's mouse-up, aborted the app.
#[::core::prelude::v1::test]
fn turning_an_extension_off_never_waits_on_the_kernel_where_it_is_asked() {
    struct Counting {
        inner: Arc<Mutex<Kernel>>,
        writes: std::sync::atomic::AtomicUsize,
    }
    impl pm_compat_runner::StoreAuthority for Counting {
        fn state(&self) -> Arc<pm_kernel::state::StateSnapshot> {
            pm_compat_runner::StoreAuthority::state(self.inner.as_ref())
        }
        fn transact(&self, tx: pm_kernel::state::StateTransaction) -> Result<(), String> {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            pm_compat_runner::StoreAuthority::transact(self.inner.as_ref(), tx)
        }
        fn project(&self, project: &str) -> Option<(u64, pm_model::Value)> {
            pm_compat_runner::StoreAuthority::project(self.inner.as_ref(), project)
        }
    }
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_NEW,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.1.0",
            declared: Some(&["network".to_owned()]),
            approved: &["network".to_owned()],
        },
    )
    .unwrap();
    let counting = Arc::new(Counting {
        inner: f.kernel.clone(),
        writes: Default::default(),
    });
    let mut s = services(&f, true);
    s.kernel = counting.clone();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, s);
    let during = view.update(cx, |v, cx| {
        v.turn("soft-glow", false, cx);
        counting.writes.load(std::sync::atomic::Ordering::SeqCst)
    });
    assert_eq!(
        during, 0,
        "the kernel was waited on where Turn Off was asked"
    );
    settle(&view, cx, "written", |_| {
        counting.writes.load(std::sync::atomic::Ordering::SeqCst) == 1
    });
    let off = pm_compat_runner::StoreAuthority::state(f.kernel.as_ref())
        .extensions
        .get("soft-glow")
        .is_some_and(|e| !e.enabled || e.stopped_this_run());
    assert!(off, "and it is off");
}

#[::core::prelude::v1::test]
fn an_update_answered_with_an_older_signed_release_is_refused_and_keeps_the_install() {
    let account = Arc::new(Mutex::new(Account::default()));
    let f = fixture_with(account.clone());
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    // The Store offers 1.1.0, then answers its download with 1.0.0's valid
    // envelope and archive.
    account.lock().unwrap().replay = Some((GLOW_NEW, GLOW_OLD));
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::Updates, cx));
    settle(&view, cx, "update notice", |v| {
        matches!(&v.library, crate::store_window::Load::Ready(items)
            if items.len() == 1 && items[0].update.as_ref().is_some_and(|u| u.0 == "1.1.0"))
    });
    click(cx, "store-update-soft-glow");
    settle(&view, cx, "refused", |v| {
        v.busy.is_none() && v.message.is_some()
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some("Couldn’t update Soft Glow. This release isn't the one the Store page offered, so it wasn't installed.")
    );
    assert!(!profile.join("extensions/.archive").exists());
    let manifest =
        std::fs::read_to_string(profile.join("extensions/soft-glow/manifest.json")).unwrap();
    assert!(manifest.contains("1.0.0"));
}

#[::core::prelude::v1::test]
fn a_build_without_a_store_key_refuses_installs_and_says_why() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, false));
    settle(&view, cx, "storefront", |v| {
        ready(&v.shelves) && ready(&v.library)
    });
    click(cx, "store-row-shot-notes");
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });
    click(cx, "store-action");
    assert!(view.read_with(cx, |v, _| v.busy.is_none()));
    assert!(!f.profile.path().join("extensions/shot-notes").exists());
    assert!(cx.debug_bounds("store-signing").is_some());
}

#[cfg(target_os = "macos")]
#[::core::prelude::v1::test]
#[ignore = "writes synthetic review captures"]
fn capture_utility_store() {
    let f = fixture();
    for failed in [false, true] {
        let mut svc = services(&f, false);
        if failed {
            svc.client = Arc::new(|| {
                Err(pm_services::ServiceError::message(
                    pm_services::ServiceErrorCode::Offline,
                    "Synthetic offline failure",
                ))
            });
        }
        crate::utility_capture_tests::capture(
            if failed { "store-failure" } else { "store" },
            |_, cx| {
                cx.new(|cx| {
                    let mut view = StoreWindow::new(svc, pm_shell::tokens(), cx);
                    if failed {
                        view.shelves =
                            crate::store_window::Load::Failed("Synthetic offline failure".into());
                    }
                    view
                })
            },
        );
    }
    // The Library with an install the Store has an update for, and a kind's page.
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &f.profile.path().canonicalize().unwrap(),
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let glow = pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO)).unwrap();
    let svc = services(&f, true);
    crate::utility_capture_tests::capture("store-detail", |_, cx| {
        cx.new(|cx| {
            let mut view = StoreWindow::new(svc, pm_shell::tokens(), cx);
            view.open_detail(glow, cx);
            view
        })
    });
    for (name, page) in [
        ("store-library", Page::Installed),
        ("store-updates", Page::Updates),
    ] {
        let svc = services(&f, true);
        crate::utility_capture_tests::capture(name, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(svc, pm_shell::tokens(), cx);
                view.set_page(page, cx);
                view
            })
        });
    }
}

#[::core::prelude::v1::test]
fn offline_store_and_catalog_retry_without_exposing_transport_details() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let f = fixture();
    let mut svc = services(&f, false);
    let blocked = Arc::new(AtomicBool::new(true));
    let factory = svc.client.clone();
    svc.client = {
        let blocked = blocked.clone();
        Arc::new(move || {
            if blocked.load(Ordering::SeqCst) {
                Err(pm_services::ServiceError::message(
                    pm_services::ServiceErrorCode::Offline,
                    "synthetic transport detail",
                ))
            } else {
                factory()
            }
        })
    };
    let mut test = TestAppContext::single();
    let (view, cx) = open(&mut test, svc);
    settle(&view, cx, "offline storefront", |v| {
        matches!(v.shelves, crate::store_window::Load::Failed(_))
    });
    assert!(cx.debug_bounds("store-retry").is_some());
    let logged = view.update(cx, |_, cx| {
        crate::error_log::shared(cx)
            .borrow()
            .entries
            .iter()
            .any(|entry| {
                entry.source == "Store" && entry.message.contains("Synthetic transport detail")
            })
    });
    assert!(logged);
    blocked.store(false, Ordering::SeqCst);
    click(cx, "store-retry");
    settle(&view, cx, "retried storefront", |v| ready(&v.shelves));
    blocked.store(true, Ordering::SeqCst);
    view.update(cx, |v, cx| v.set_kind_filter(Some(2), cx));
    settle(&view, cx, "offline catalog", |v| {
        matches!(
            v.catalog_state_for_tests(),
            pm_services::surfaces::store::CatalogState::Failed(_)
        )
    });
    blocked.store(false, Ordering::SeqCst);
    click(cx, "store-retry");
    settle(&view, cx, "retried catalog", |v| {
        cx_rows(v) == ["shot-notes", "tally-panel"]
    });
}

/// A transport that holds every request until the test lets them through.
struct Held {
    inner: Loopback,
    open: Arc<(Mutex<bool>, std::sync::Condvar)>,
}
impl pm_services::store::StoreTransport for Held {
    fn send(
        &mut self,
        request: pm_services::store::Request,
        max: usize,
    ) -> pm_services::Result<pm_services::store::Response> {
        let (open, wake) = &*self.open;
        let mut through = open.lock().unwrap();
        while !*through {
            through = wake.wait(through).unwrap();
        }
        drop(through);
        self.inner.send(request, max)
    }
}
type Gate = Arc<(Mutex<bool>, std::sync::Condvar)>;
fn held(f: &Fixture) -> (Services, Gate) {
    let mut svc = services(f, true);
    let gate: Gate = Arc::default();
    let origin = f.origin;
    svc.client = {
        let gate = gate.clone();
        Arc::new(move || {
            let transport: Box<dyn pm_services::store::StoreTransport + Send> = Box::new(Held {
                inner: Loopback { origin },
                open: gate.clone(),
            });
            pm_services::store::StoreClient::new(origin, transport)
        })
    };
    (svc, gate)
}
fn let_through(gate: &Gate) {
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}
/// A stalled connection fails only at its 30-second deadline. The page says
/// it is slow well before that, with a way to ask again (#514).
#[::core::prelude::v1::test]
fn a_load_that_runs_long_says_so_and_can_be_tried_again() {
    use crate::store_window::SLOW_LOAD;
    let f = fixture();
    let (svc, gate) = held(&f);
    let mut test = TestAppContext::single();
    let (view, cx) = open(&mut test, svc);
    let pass = |cx: &mut VisualTestContext, time| {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    };
    cx.run_until_parked();
    assert!(cx.debug_bounds("store-skeleton").is_some());
    pass(cx, SLOW_LOAD - Duration::from_millis(100));
    assert!(cx.debug_bounds("store-slow").is_none());
    pass(cx, Duration::from_millis(200));
    assert!(cx.debug_bounds("store-slow").is_some());
    assert!(cx.debug_bounds("store-skeleton").is_some());

    // Trying again is a new load, quiet until it runs long too.
    click(cx, "store-retry");
    assert!(cx.debug_bounds("store-skeleton").is_some());
    assert!(cx.debug_bounds("store-slow").is_none());
    pass(cx, SLOW_LOAD + Duration::from_millis(100));
    assert!(cx.debug_bounds("store-slow").is_some());

    // Both requests now answer, and the list takes the notice's place.
    let_through(&gate);
    shown(cx, "store-row-soft-glow");
    assert!(cx.debug_bounds("store-slow").is_none());

    // An extension's own page does the same.
    *gate.0.lock().unwrap() = false;
    click(cx, "store-row-soft-glow");
    assert!(cx.debug_bounds("store-slow").is_none());
    pass(cx, SLOW_LOAD + Duration::from_millis(100));
    assert!(cx.debug_bounds("store-slow").is_some());
    let_through(&gate);
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });
    assert!(cx.debug_bounds("store-slow").is_none());
}

#[cfg(target_os = "macos")]
#[::core::prelude::v1::test]
#[ignore = "writes synthetic review captures"]
fn capture_a_slow_store() {
    use crate::utility_capture_tests::capture;
    if std::env::var("PM_UTILITY_CAPTURE").is_err() {
        return;
    }
    for (name, slow) in [("store-redesign-loading", false), ("store-redesign-slow", true)] {
        // Its own profile: a storefront seen before would draw at once.
        let f = fixture();
        let (svc, gate) = held(&f);
        capture(name, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(svc, pm_shell::tokens(), cx);
                if slow {
                    view.wait_long_for_tests();
                }
                view
            })
        });
        let_through(&gate);
    }
}

fn shelf_titles(v: &StoreWindow) -> Option<Vec<String>> {
    match &v.shelves {
        crate::store_window::Load::Ready(shelves) => {
            Some(shelves.iter().map(|shelf| shelf.title.clone()).collect())
        }
        _ => None,
    }
}

/// The Store draws the storefront it last showed the moment it opens, and
/// keeps it when the Store cannot be reached.
#[::core::prelude::v1::test]
fn the_storefront_last_seen_draws_at_once_and_stays_up_offline() {
    let f = fixture();
    let mut first = TestAppContext::single();
    let (view, cx) = open(&mut first, services(&f, true));
    settle(&view, cx, "storefront", |v| ready(&v.shelves));
    let seen = view.read_with(cx, |v, _| shelf_titles(v)).unwrap();
    assert!(!seen.is_empty());
    assert!(!seen.iter().any(|t| t == "New"));

    let mut offline = services(&f, true);
    offline.client = Arc::new(|| {
        Err(pm_services::ServiceError::message(
            pm_services::ServiceErrorCode::Offline,
            "synthetic offline",
        ))
    });
    let mut second = TestAppContext::single();
    let (view, cx) = open(&mut second, offline);
    assert_eq!(
        view.read_with(cx, |v, _| shelf_titles(v)),
        Some(seen.clone())
    );
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        cx.run_until_parked();
        let failed = view.update(cx, |_, cx| {
            crate::error_log::shared(cx)
                .borrow()
                .entries
                .iter()
                .any(|e| e.message.contains("synthetic offline"))
        });
        if failed {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // The storefront stays; the one offline state with Try Again leads the
    // list, seen without scrolling (hand run 2: it sat under the last row).
    shown(cx, "store-retry");
    assert_eq!(view.read_with(cx, |v, _| shelf_titles(v)), Some(seen));
    if let Some(row) = cx.debug_bounds("store-row-soft-glow") {
        assert!(cx.debug_bounds("store-retry").unwrap().top() < row.top());
    }
}

/// What the Store installed here is listed before the Store has answered
/// which of it has updates; the update fills in after.
#[::core::prelude::v1::test]
fn the_library_lists_installs_before_the_store_answers() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let (svc, gate) = held(&f);
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, svc);
    settle(&view, cx, "installs while the Store is held", |v| {
        matches!(&v.library, crate::store_window::Load::Ready(items)
            if items.len() == 1 && items[0].update.is_none())
    });
    let_through(&gate);
    settle(&view, cx, "the update filled in", |v| {
        matches!(&v.library, crate::store_window::Load::Ready(items)
            if items.len() == 1 && items[0].update.as_ref().is_some_and(|u| u.0 == "1.1.0"))
    });
}

/// An extension's page opened while the storefront is still loading does
/// not cost the storefront: Back finds it drawn.
#[::core::prelude::v1::test]
fn a_page_opened_while_the_storefront_loads_keeps_it() {
    let f = fixture();
    let (svc, gate) = held(&f);
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, svc);
    let glow = pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO)).unwrap();
    view.update(cx, |v, cx| v.open_detail(glow, cx));
    let_through(&gate);
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });
    view.update(cx, |v, cx| v.back(cx));
    settle(&view, cx, "storefront after Back", |v| ready(&v.shelves));
}

/// PM-505: an extension made here whose manifest can't be loaded is listed
/// as broken, with why, never as a healthy card.
#[::core::prelude::v1::test]
fn a_made_extension_with_a_broken_manifest_says_why() {
    let profile = tempfile::tempdir().unwrap();
    let folder = profile.path().join("extensions/acc-tint");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"acc-tint","name":"Acceptance Tint","version":"1.0.0","apiVersion":3,"author":"acceptance"}"#,
    )
    .unwrap();
    let made = crate::store_window::yours(profile.path());
    assert_eq!(made.len(), 1);
    let why = made[0].broken.clone().expect("listed as broken");
    assert!(why.contains("author") && why.contains("\"user\""), "{why}");
}

#[::core::prelude::v1::test]
fn publish_sign_in_can_reach_its_parent_after_the_click() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, false));
    let opened = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|window, cx| {
        let parent = window.window_handle();
        let opened = opened.clone();
        view.update(cx, |v, cx| {
            v.message = Some(crate::publish::SIGN_IN.into());
            v.request_publish_sign_in(cx, move |cx| {
                // Like sign_in::open, look the parent up by updating its handle.
                opened.set(parent.update(cx, |_, _, _| ()).is_ok());
            });
        });
    });
    cx.run_until_parked();
    assert!(opened.get());
    assert!(view.read_with(cx, |v, _| v.message.is_none()));
}

#[::core::prelude::v1::test]
fn words_signed_out_publish_offers_sign_in_in_an_app_window() {
    use crate::store_window::publish_sign_in_message;
    assert_eq!(
        publish_sign_in_message(true, true),
        (crate::publish::SIGN_IN, true)
    );
    assert_eq!(publish_sign_in_message(true, false).1, false);
    assert_eq!(
        publish_sign_in_message(false, true),
        (
            "Publishing needs a Powermove account, which isn't available in this build yet.",
            false,
        )
    );
}

#[::core::prelude::v1::test]
fn made_by_you_opens_from_publish_without_a_new_extension_action() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, false));
    click(cx, "store-publish-start");
    assert_eq!(view.read_with(cx, |v, _| v.page), Page::MadeByYou);
    settle(&view, cx, "library", |v| ready(&v.library));
    assert!(cx.debug_bounds("store-new-extension").is_none());
}

#[::core::prelude::v1::test]
fn words_a_manifest_lists_each_invalid_field() {
    let profile = tempfile::tempdir().unwrap();
    let folder = profile.path().join("extensions/acc-tint");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"acc-tint","apiVersion":3,"author":"acceptance"}"#,
    )
    .unwrap();
    let made = crate::store_window::yours(profile.path());
    let issues = made[0].broken.as_deref().expect("listed as broken");
    assert_eq!(issues.lines().count(), 3);
    for field in ["name", "version", "author"] {
        assert!(issues.contains(&format!("\"{field}\"")), "{issues}");
    }
}

#[cfg(target_os = "macos")]
#[::core::prelude::v1::test]
#[ignore = "writes synthetic review captures"]
fn capture_words_extension_library() {
    let f = fixture();
    let folder = f.profile.path().join("extensions/acc-tint");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"acc-tint","apiVersion":3,"author":"acceptance"}"#,
    )
    .unwrap();
    for (capture, signed_out) in [
        ("store-extension-library", false),
        ("store-extension-publish", true),
    ] {
        crate::utility_capture_tests::capture(capture, |_, cx| {
            cx.new(|cx| {
                let mut v = StoreWindow::new(services(&f, false), pm_shell::tokens(), cx);
                v.set_page(Page::MadeByYou, cx);
                if signed_out {
                    v.message = Some(crate::publish::SIGN_IN.to_owned());
                }
                v
            })
        });
    }
}

#[::core::prelude::v1::test]
fn words_publish_with_no_account_service_has_no_dead_sign_in_button() {
    let f = fixture();
    let folder = f.profile.path().join("extensions/made-here");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"made-here","name":"Made Here","version":"1.0.0","apiVersion":3,"author":"user"}"#,
    )
    .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::MadeByYou, cx));
    settle(&view, cx, "library", |v| {
        v.yours.iter().any(|y| y.id == "made-here")
    });
    click(cx, "store-publish-made-here");
    settle(&view, cx, "signed-out answer", |v| {
        v.message.is_some() && v.busy.is_none()
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some(crate::publish::SIGN_IN)
    );
    assert!(cx.debug_bounds("store-sign-in").is_none());
}

#[::core::prelude::v1::test]
fn store_window_populates_listing_detail_and_library_sizes() {
    let f = fixture();
    crate::store_window::consent_answer::set(Some(true));
    let folder = f.profile.path().join("extensions/made-here");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"made-here","name":"Made Here","version":"1.0.0","apiVersion":3,"author":"user"}"#,
    )
    .unwrap();
    std::fs::write(folder.join("index.ts"), "export default function() {}").unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "shelves", |v| {
        matches!(v.shelves, crate::store_window::Load::Ready(_))
    });
    let listing = view.read_with(cx, |v, _| match &v.shelves {
        crate::store_window::Load::Ready(shelves) => shelves[0].listings[0].clone(),
        _ => panic!("shelves not ready"),
    });
    assert!(listing.size_bytes.is_some_and(|b| b > 0));
    view.update(cx, |v, cx| v.open_detail(listing.clone(), cx));
    settle(&view, cx, "detail", |v| {
        matches!(v.detail, Some((_, crate::store_window::Load::Ready(_))))
    });
    view.read_with(cx, |v, _| {
        let Some((_, crate::store_window::Load::Ready(detail))) = &v.detail else {
            panic!("detail not ready");
        };
        assert!(detail.listing.size_bytes.is_some_and(|b| b > 0));
        assert!(
            detail
                .releases
                .iter()
                .all(|r| r.size_bytes.is_some_and(|b| b > 0))
        );
    });
    click(cx, "store-action");
    settle(&view, cx, "installed", |v| {
        v.busy.is_none()
            && matches!(
                &v.library,
                crate::store_window::Load::Ready(items) if !items.is_empty()
            )
    });
    view.read_with(cx, |v, _| {
        let crate::store_window::Load::Ready(items) = &v.library else {
            panic!("library not ready");
        };
        assert!(items.iter().all(|i| i.size_bytes > 0));
        let yours = v.yours.iter().find(|y| y.id == "made-here").unwrap();
        assert!(yours.size_bytes > 0);
    });
}

#[::core::prelude::v1::test]
fn made_by_you_lists_newest_first_even_after_replacing_an_older_folder() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("extensions");
    let create = |id: &str| {
        let folder = root.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            json!({"id":id,"name":id,"version":"1.0.0","apiVersion":3,"author":"user"}).to_string(),
        )
        .unwrap();
    };
    create("alpha");
    let history = pm_ext_history::History::new(profile.path());
    std::fs::create_dir_all(history.root().join("local~alpha")).unwrap();
    std::thread::sleep(Duration::from_millis(10));
    create("zulu");
    let ids = || {
        crate::store_window::yours(profile.path())
            .into_iter()
            .map(|item| item.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(), ["zulu", "alpha"]);
    std::fs::rename(root.join("alpha"), profile.path().join("previous")).unwrap();
    create("alpha");
    assert_eq!(ids(), ["zulu", "alpha"]);
}

#[::core::prelude::v1::test]
fn yours_reads_published_coordinate_from_provenance() {
    let profile = tempfile::tempdir().unwrap();
    let folder = profile.path().join("extensions/my-ext");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"my-ext","name":"My Ext","version":"1.0.0","apiVersion":3,"author":"user"}"#,
    )
    .unwrap();
    std::fs::write(
        profile.path().join("extensions-provenance.json"),
        r#"{"my-ext":{"published":{"version":"1.0.0","coordinate":"zellzoi/my-ext"}}}"#,
    )
    .unwrap();
    let made = crate::store_window::yours(profile.path());
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].published.as_deref(), Some("1.0.0"));
    assert_eq!(made[0].coordinate.as_deref(), Some("zellzoi/my-ext"));
}

#[::core::prelude::v1::test]
fn an_extension_made_here_with_the_same_id_is_not_the_listing_and_blocks_install() {
    let f = fixture();
    let folder = f.profile.path().join("extensions/soft-glow");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"soft-glow","name":"Soft Glow","version":"0.9.0","apiVersion":3,"author":"agent"}"#,
    )
    .unwrap();
    std::fs::write(folder.join("index.ts"), "export default 'local';").unwrap();

    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront and local library", |v| {
        ready(&v.shelves) && ready(&v.library) && v.yours.iter().any(|y| y.id == "soft-glow")
    });

    click(cx, "store-row-soft-glow");
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });

    let action = view.read_with(cx, |v, _| {
        let crate::store_window::Load::Ready(detail) = &v.detail.as_ref().unwrap().1 else {
            unreachable!()
        };
        v.action(detail)
    });
    // Only sharing the id, it isn't this listing: not "Installed".
    assert_eq!(action, pm_services::surfaces::store::DetailAction::Install);
    assert!(
        cx.debug_bounds("store-detail-more").is_none(),
        "local extensions must not expose Store Uninstall"
    );

    // Get says why it can't install, and never overwrites the local files.
    click(cx, "store-action");
    assert!(view.read_with(cx, |v, _| v.busy.is_none()));
    assert_eq!(
        std::fs::read_to_string(folder.join("index.ts")).unwrap(),
        "export default 'local';"
    );

    // Even a direct install call is refused clearly without hitting the Store.
    view.update(cx, |v, cx| {
        v.install(
            crate::store_window::Pick {
                release: GLOW_NEW.into(),
                repo: GLOW_REPO.into(),
                extension: "soft-glow".into(),
                version: "1.1.0".into(),
                name: "Soft Glow".into(),
                declared: Some(vec![]),
                approved: vec![],
                handle: None,
                replace: false,
            },
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| v.busy.is_none()));
    let message = view
        .read_with(cx, |v, _| v.message.clone())
        .unwrap_or_default();
    assert_eq!(
        message,
        "Soft Glow can’t be installed beside the Soft Glow you made on this Mac. Delete yours in Settings › Mods & Extensions first."
    );
}

#[::core::prelude::v1::test]
fn already_installed_store_extension_blocks_reinstall() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_NEW,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.1.0",
            declared: Some(&["network".to_owned()]),
            approved: &["network".to_owned()],
        },
    )
    .unwrap();

    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront and library", |v| {
        ready(&v.shelves)
            && matches!(&v.library, crate::store_window::Load::Ready(items) if items.len() == 1)
    });

    click(cx, "store-row-soft-glow");
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });

    let action = view.read_with(cx, |v, _| {
        let crate::store_window::Load::Ready(detail) = &v.detail.as_ref().unwrap().1 else {
            unreachable!()
        };
        v.action(detail)
    });
    assert_eq!(
        action,
        pm_services::surfaces::store::DetailAction::Installed
    );
    assert!(!action.enabled());
    assert!(cx.debug_bounds("store-detail-more").is_some());

    // Direct install of the same already-installed release is refused immediately.
    view.update(cx, |v, cx| {
        v.install(
            crate::store_window::Pick {
                release: GLOW_NEW.into(),
                repo: GLOW_REPO.into(),
                extension: "soft-glow".into(),
                version: "1.1.0".into(),
                name: "Soft Glow".into(),
                declared: Some(vec![]),
                approved: vec![],
                handle: None,
                replace: false,
            },
            cx,
        );
    });
    assert!(view.read_with(cx, |v, _| v.busy.is_none()));
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some("Soft Glow is already installed.")
    );
}

#[::core::prelude::v1::test]
fn store_window_fetches_and_caches_listing_icons_and_omits_new_shelf() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "shelves", |v| ready(&v.shelves));

    let (titles, listing) = view.read_with(cx, |v, _| {
        let titles = shelf_titles(v).unwrap();
        let crate::store_window::Load::Ready(shelves) = &v.shelves else {
            panic!("shelves not ready");
        };
        let listing = shelves[0]
            .listings
            .iter()
            .find(|l| l.repo_id == GLOW_REPO)
            .expect("soft glow listing")
            .clone();
        (titles, listing)
    });
    assert!(!titles.iter().any(|t| t == "New"));
    let icon_url = listing
        .icon_url
        .as_deref()
        .expect("glow listing should expose iconUrl")
        .to_string();
    assert!(icon_url.ends_with(&format!("/v1/store/icons/{GLOW_ICON_HASH}.png")));

    settle(&view, cx, "listing icon loaded", |v| {
        v.icons.get(&icon_url).is_some_and(|image| image.is_some())
    });

    let cached = f
        .profile
        .path()
        .join("caches")
        .join("store-icons")
        .join(format!("{GLOW_ICON_HASH}.png"));
    assert_eq!(std::fs::read(&cached).unwrap(), TINY_PNG);

    view.update(cx, |v, cx| v.open_detail(listing.clone(), cx));
    settle(&view, cx, "detail with icon", |v| {
        matches!(v.detail, Some((_, crate::store_window::Load::Ready(_))))
    });
}

const SOURCE_SAMPLE: &str = r##"import { defineEffect, type Params } from "@powermove/api";
import frag from "./shaders/glow.frag";

/** How far the glow spreads, in pixels. */
const MAX_RADIUS = 128;

interface GlowParams extends Params {
  radius: number;
  tint?: string;
}

// One pass: blur what's bright, then add it back.
export default defineEffect<GlowParams>({
  id: "soft-glow",
  name: "Soft Glow",
  params: { radius: { type: "number", default: 24, max: MAX_RADIUS } },
  async render(ctx, { radius, tint = "#ffffff" }) {
    const pass = await ctx.shader(frag);
    if (radius <= 0 || !pass) return null;
    return pass.draw({ u_radius: Math.min(radius, MAX_RADIUS), tint: `${tint}ff` });
  },
});
"##;

#[cfg(target_os = "macos")]
#[::core::prelude::v1::test]
#[ignore = "writes synthetic review captures"]
fn capture_store_redesign() {
    use crate::utility_capture_tests::{capture, capture_with_hover};
    if std::env::var("PM_UTILITY_CAPTURE").is_err() {
        return;
    }
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let made = profile.join("extensions/spectrum");
    std::fs::create_dir_all(&made).unwrap();
    std::fs::write(
        made.join("manifest.json"),
        r#"{"id":"spectrum","name":"Spectrum","author":"user","version":"1.0.0","apiVersion":3,"contributes":["effects"]}"#,
    )
    .unwrap();
    std::fs::write(made.join("index.ts"), "export default function() {}").unwrap();

    for (name, page) in [
        ("store-redesign-extensions", Page::Extensions),
        ("store-redesign-installed", Page::Installed),
        ("store-redesign-updates", Page::Updates),
        ("store-redesign-made-by-you", Page::MadeByYou),
    ] {
        capture(name, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services(&f, true), pm_shell::tokens(), cx);
                view.store_capture_account();
                view.set_page(page, cx);
                view
            })
        });
    }

    capture("store-redesign-filter-panels", |_, cx| {
        cx.new(|cx| {
            let mut view = StoreWindow::new(services(&f, true), pm_shell::tokens(), cx);
            view.store_capture_account();
            view.set_kind_filter(Some(2), cx);
            view
        })
    });
    for (name, hover, owner) in [
        ("store-redesign-detail", None, false),
        ("store-redesign-owner", None, true),
    ] {
        capture_with_hover(name, hover, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services(&f, true), pm_shell::tokens(), cx);
                view.store_capture_account();
                let item =
                    pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO)).unwrap();
                if owner {
                    view.store_capture_owner(item, cx);
                } else {
                    view.open_detail(item, cx);
                }
                view
            })
        });
    }

    let paths: Vec<String> = files(&RELEASES[1])
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    for (name, file) in [
        ("store-redesign-source", ("index.ts", SOURCE_SAMPLE)),
        ("store-redesign-source-shader", ("shaders/glow.frag", GLOW_FRAG)),
    ] {
        capture(name, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services(&f, true), pm_shell::tokens(), cx);
                view.store_capture_account();
                let item =
                    pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO)).unwrap();
                view.open_detail(item, cx);
                view.store_capture_source(paths.clone(), (file.0.into(), file.1.into()));
                view
            })
        });
    }

    // The same pages while the Store hasn't answered.
    let slow = Fixture {
        origin: Box::leak(
            serve_delayed(0, Arc::default(), Duration::from_secs(60)).into_boxed_str(),
        ),
        ..fixture()
    };
    for (name, detail) in [
        ("store-redesign-loading", false),
        ("store-redesign-detail-loading", true),
    ] {
        capture(name, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services(&slow, true), pm_shell::tokens(), cx);
                if detail {
                    let item =
                        pm_services::surfaces::store::Listing::from_value(&listing(GLOW_REPO))
                            .unwrap();
                    view.open_detail(item, cx);
                }
                view
            })
        });
    }

    for (name, failed, progress) in [
        ("store-redesign-publish-open", false, false),
        ("store-redesign-publish-check-expanded", true, false),
        ("store-redesign-publishing", false, true),
    ] {
        capture(name, |_, cx| {
            cx.new(|cx| {
                let mut view = StoreWindow::new(services(&f, false), pm_shell::tokens(), cx);
                view.store_capture_publish(failed, progress);
                if failed {
                    view.store_capture_issues();
                }
                view
            })
        });
    }

    let agent_profile = tempfile::tempdir().unwrap();
    let fake_provider = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../builtins/fixtures/fake-provider.py");
    let bundled = agent_profile.path().join("Resources/codex/bin");
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::copy(&fake_provider, bundled.join("codex")).unwrap();
    let agent_actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let mut agent_builtins =
        pm_builtins::Builtins::application(agent_actor.handle(), || {}, None).unwrap();
    agent_builtins.set_agent_environment(
        pm_agents::launch::Environment {
            profile: agent_profile.path().to_path_buf(),
            resources: Some(agent_profile.path().join("Resources")),
            app_version: "test".into(),
            executable: std::path::PathBuf::from("/bin/false"),
            vars: std::collections::BTreeMap::from([
                ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
                ("PM_FAKE_PROVIDER".into(), "ok".into()),
                (
                    "CLAUDE_BINARY".into(),
                    fake_provider.to_string_lossy().into_owned(),
                ),
            ]),
            tools: vec!["get_project_state".into()],
            composition_tools: vec!["get_project_state".into()],
            compatible: None,
            aero: None,
            powermove: None,
            secrets: None,
            net: None,
            media: None,
            keychain_prefix: String::new(),
            user_mcp: Default::default(),
            runtime_updates: Default::default(),
        },
        Arc::new(|_| Ok(())),
    );
    let wait_eval = |ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if let Some(res) = ticket.try_take() {
                res.unwrap();
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "agent mount timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    wait_eval(agent_builtins.mount("agent").unwrap());
    wait_eval(agent_builtins.show("agent").unwrap());
    let agent_runtime = Arc::new(agent_builtins);
    let sample_prompt = "Fix the publish check issues in my \"Spectrum\" extension (spectrum):\n- Doesn’t run in the sandbox yet — make sure it loads and runs cleanly.\n- Undeclared network access at index.ts:1 — declare it in manifest.json or remove the call.";
    // Wait briefly for account checks so model + reasoning pickers populate.
    let account_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if agent_runtime.take_publications().into_iter().any(|p| {
            p.panel == "agent"
                && p.surface.nodes().values().any(|n| {
                    n.props.get("id").and_then(serde_json::Value::as_str) == Some("agent-effort")
                })
        }) {
            break;
        }
        if std::time::Instant::now() >= account_deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    agent_runtime.draft_agent_prompt(sample_prompt).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let agent_pub = loop {
        if let Some(publication) = agent_runtime
            .take_publications()
            .into_iter()
            .rev()
            .find(|p| {
                p.panel == "agent"
                    && p.surface.nodes().values().any(|n| {
                        n.props.get("id").and_then(serde_json::Value::as_str)
                            == Some("agent-composer-text")
                            && n.props.get("value").and_then(serde_json::Value::as_str)
                                == Some(sample_prompt)
                    })
            })
        {
            break publication;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "agent sidebar publication"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    capture("store-redesign-publish-agent-sidebar", move |window, cx| {
        let tokens = pm_shell::tokens();
        let agent_view = cx.new(|cx| {
            crate::v4_view::SurfaceView::new(
                agent_runtime,
                agent_pub,
                tokens.clone(),
                crate::v4_view::Natives::default(),
                window,
                cx,
            )
        });
        cx.new(|cx| {
            let mut view = StoreWindow::new(services(&f, false), tokens, cx);
            view.store_capture_publish_agent(agent_view, cx);
            view
        })
    });
}

#[::core::prelude::v1::test]
fn publish_unifies_failed_checks_and_opens_dismissible_agent_sidebar() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, false));
    settle(&view, cx, "storefront", |v| {
        ready(&v.shelves) && ready(&v.library)
    });
    view.update(cx, |v, cx| {
        // As `open`: reading the Mac's own appearance needs the main thread.
        let mut tokens = Tokens::new(Scheme::Light, Accessibility::default());
        tokens.accessibility.reduce_motion = true;
        v.set_tokens(tokens, cx);
        v.store_capture_publish(true, false);
        cx.notify();
    });
    cx.run_until_parked();

    // Multiple failed checks are unified into one compact error card with Fix with Agent,
    // hiding passing check rows and collapsing details until expanded.
    assert!(cx.debug_bounds("store-publish-issues").is_some());
    assert!(cx.debug_bounds("store-fix-with-agent").is_some());
    assert!(cx.debug_bounds("store-declare-permission").is_none());
    assert!(cx.debug_bounds("store-publish-recheck").is_none());
    assert!(cx.debug_bounds("store-publish-issues-details").is_none());
    assert!(cx.debug_bounds("store-publish-check-Sandbox").is_none());
    assert!(cx.debug_bounds("store-publish-check-Access").is_none());
    assert!(cx.debug_bounds("store-publish-check-Secrets").is_none());
    assert!(!view.read_with(cx, |v, _| v.store_publish_agent_open()));

    // Expanding the card reveals the issue details.
    click(cx, "store-publish-issues-toggle");
    assert!(cx.debug_bounds("store-publish-issues-details").is_some());

    // Clicking Fix with Agent opens the dismissible Agent sidebar and drafts a prompt.
    click(cx, "store-fix-with-agent");
    assert!(view.read_with(cx, |v, _| v.store_publish_agent_open()));
    let prompt = view
        .read_with(cx, |v, _| v.store_publish_agent_prompt().map(str::to_owned))
        .expect("drafted agent prompt");
    assert!(prompt.contains("Spectrum"));
    assert!(prompt.contains("index.ts:1"));
    assert!(cx.debug_bounds("store-publish-agent-sidebar").is_some());

    // Clicking the sidebar close button dismisses only the Agent sidebar.
    click(cx, "store-agent-sidebar-close");
    assert!(!view.read_with(cx, |v, _| v.store_publish_agent_open()));
    assert!(cx.debug_bounds("store-publish-issues").is_some());
}

/// Code loaded at run time is named under the checks as a note: the checks
/// still pass and publishing stays open.
#[::core::prelude::v1::test]
fn publish_notes_code_loaded_at_run_time_without_failing_a_check() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, false));
    settle(&view, cx, "storefront", |v| ready(&v.shelves) && ready(&v.library));
    view.update(cx, |v, cx| {
        v.store_capture_publish(false, false);
        v.store_capture_dynamic_imports(&["index.ts:4", "panel.ts:9"]);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("store-publish-dynamic-imports").is_some());
    assert!(cx.debug_bounds("store-publish-check-Access").is_some());
    assert!(cx.debug_bounds("store-publish-issues").is_none());
}

/// An original and its fork share an extension id: the fork's listing isn't
/// "Installed" because the original is, Get asks before replacing it, and
/// the original's history stays in History.
#[::core::prelude::v1::test]
fn a_fork_is_not_installed_because_its_original_is_and_replacing_it_asks_first() {
    const FORK_REPO: &str = "5a1c0000-0000-4000-8000-0000000000f1";
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront and library", |v| {
        ready(&v.shelves) && matches!(&v.library, Load::Ready(items) if items.len() == 1)
    });
    click(cx, "store-row-soft-glow");
    settle(&view, cx, "detail", |v| {
        v.detail.as_ref().is_some_and(|(_, load)| ready(load))
    });
    let (original, fork) = view.read_with(cx, |v, _| {
        let Load::Ready(detail) = &v.detail.as_ref().unwrap().1 else {
            unreachable!()
        };
        let mut fork = detail.clone();
        fork.listing.repo_id = FORK_REPO.into();
        fork.listing.handle = "forker".into();
        (v.action(detail), v.action(&fork))
    });
    assert_ne!(original, pm_services::surfaces::store::DetailAction::Install);
    assert_eq!(fork, pm_services::surfaces::store::DetailAction::Install);

    let pick = |replace| crate::store_window::Pick {
        release: GLOW_NEW.into(),
        repo: FORK_REPO.into(),
        extension: "soft-glow".into(),
        version: "1.1.0".into(),
        name: "Soft Glow".into(),
        declared: Some(vec!["network".into()]),
        approved: vec!["network".into()],
        handle: Some("forker".into()),
        replace,
    };
    // Never replaced unasked.
    view.update(cx, |v, cx| v.install(pick(false), cx));
    assert!(view.read_with(cx, |v, _| v.busy.is_none()));
    let marker = profile.join("extensions/soft-glow").join(pm_ext_history::STORE_MARKER);
    let repo_of = || -> String {
        let marker: Value = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        marker["repoId"].as_str().unwrap_or_default().to_owned()
    };
    assert_eq!(repo_of(), GLOW_REPO);
    // Agreed to: the fork replaces it, and the original's history is kept.
    view.update(cx, |v, cx| v.install(pick(true), cx));
    settle(&view, cx, "replaced", |v| v.busy.is_none() && v.message.is_some());
    assert_eq!(
        view.read_with(cx, |v, _| v.message.clone()).as_deref(),
        Some("Soft Glow by @forker is installed.")
    );
    assert_eq!(repo_of(), FORK_REPO);
    let history = pm_ext_history::History::new(&profile);
    let kept = pm_ext_history::store_key(GLOW_REPO, "soft-glow");
    assert!(history.keys().contains(&kept), "{:?}", history.keys());
    assert!(!history.log(&kept, 10).unwrap().is_empty());
}

#[::core::prelude::v1::test]
fn replacing_words_name_both_publishers_and_the_kept_history() {
    let (title, body) = crate::store_window::replace_words("Shot Notes", Some("mara"), Some("powermove"));
    assert_eq!(title, "Replace Shot Notes by @mara with @powermove’s version?");
    assert!(body.contains("History"));
    assert!(!body.contains("git") && !body.contains("commit"));
    let (title, _) = crate::store_window::replace_words("Shot Notes", None, None);
    assert_eq!(title, "Replace Shot Notes with this version?");
}

fn offline_services(f: &Fixture) -> Services {
    let mut svc = services(f, true);
    svc.client = Arc::new(|| {
        Err(pm_services::ServiceError::message(
            pm_services::ServiceErrorCode::Offline,
            "synthetic offline",
        ))
    });
    svc
}

/// Offline, Updates says the Store can't be reached (with Try Again), never
/// "Everything is up to date" with nothing installed from it.
#[::core::prelude::v1::test]
fn updates_offline_shows_the_offline_state_not_up_to_date() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, offline_services(&f));
    view.update(cx, |v, cx| v.set_page(Page::Updates, cx));
    shown(cx, "store-retry");
    // One place says it: the page, not a toast too.
    assert_eq!(view.read_with(cx, |v, _| v.message.clone()), None);
}

/// Offline with Store installs: their update check fails, so Updates shows
/// the offline state.
#[::core::prelude::v1::test]
fn updates_offline_with_installs_shows_the_offline_state() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, offline_services(&f));
    view.update(cx, |v, cx| v.set_page(Page::Updates, cx));
    shown(cx, "store-retry");
    // Installed works offline: the same state leads its page, above the
    // installs, and no toast says it again.
    view.update(cx, |v, cx| v.set_page(Page::Installed, cx));
    shown(cx, "store-retry");
    let row = cx.debug_bounds("store-installed-soft-glow").unwrap();
    assert!(cx.debug_bounds("store-retry").unwrap().top() < row.top());
    assert_eq!(view.read_with(cx, |v, _| v.message.clone()), None);
}

#[::core::prelude::v1::test]
fn made_by_you_offline_shows_the_offline_state() {
    let f = fixture();
    let folder = f.profile.path().join("extensions/my-ext");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"my-ext","name":"My Ext","version":"1.0.0","apiVersion":3,"author":"user"}"#,
    )
    .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, offline_services(&f));
    view.update(cx, |v, cx| v.set_page(Page::MadeByYou, cx));
    shown(cx, "store-retry");
    // What was made here still shows, under it.
    let row = cx.debug_bounds("store-yours-my-ext").unwrap();
    assert!(cx.debug_bounds("store-retry").unwrap().top() < row.top());
}

/// Leaving the catalogue clears its search: no other page filters by it.
#[::core::prelude::v1::test]
fn another_section_clears_the_catalogue_search() {
    let f = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_query("glow", cx));
    view.update(cx, |v, cx| v.set_page(Page::Installed, cx));
    assert_eq!(view.read_with(cx, |v, _| v.query.clone()), "");
}

/// Back from an editor or Finder: the page that is open reads this Mac again
/// (an edit made meanwhile shows without leaving the page), and a busy
/// Store doesn't.
#[::core::prelude::v1::test]
fn returning_to_the_store_reads_this_mac_again() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    view.update(cx, |v, cx| v.set_page(Page::MadeByYou, cx));
    settle(&view, cx, "made by you", |v| matches!(v.library, Load::Ready(_)));
    let folder = profile.join("extensions/made-elsewhere");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"id":"made-elsewhere","name":"Made Elsewhere","version":"1.0.0","apiVersion":3}"#,
    )
    .unwrap();
    std::fs::write(folder.join("index.ts"), "export default function () {}\n").unwrap();
    view.update(cx, |v, cx| v.returned(cx));
    settle(&view, cx, "made by you", |v| {
        v.yours.iter().any(|item| item.id == "made-elsewhere")
    });
    shown(cx, "store-yours-made-elsewhere");
}

#[::core::prelude::v1::test]
fn screen_fork_store_navigation_uses_current_catalogue_rows() {
    let f = fixture();
    let profile = f.profile.path().canonicalize().unwrap();
    // An earlier install of 1.0.0.
    let source = services(&f, true).source.unwrap();
    store_install::install_from(
        &source,
        f.kernel.as_ref(),
        &profile,
        "native",
        &store_install::Request {
            release: GLOW_OLD,
            repo: GLOW_REPO,
            extension: "soft-glow",
            version: "1.0.0",
            declared: Some(&[]),
            approved: &[],
        },
    )
    .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx) = open(&mut cx, services(&f, true));
    settle(&view, cx, "storefront", |v| ready(&v.shelves));
    view.update(cx, |v, cx| {
        let state = v.screen_state();
        assert_eq!(state["page"], "extensions");
        assert!(state["items"].as_array().unwrap().iter().any(|i| i["id"] == GLOW_REPO));
        v.screen_action("open", "missing", cx).unwrap();
        assert_eq!(v.screen_page(), "extensions");
        v.screen_action("open", GLOW_REPO, cx).unwrap();
        assert_eq!(v.screen_page(), "detail");
        assert_eq!(v.screen_state()["detail"], GLOW_REPO);
        assert_eq!(v.screen_state()["busy"], true);
        v.detail.as_mut().unwrap().1 = crate::store_window::Load::Failed("Offline".into());
        assert_eq!(v.screen_state()["error"], "Offline");
        v.screen_action("back", "", cx).unwrap();
        for page in ["installed", "updates", "madeByYou", "extensions"] {
            v.screen_action(page, "", cx).unwrap();
            assert_eq!(v.screen_page(), page);
        }
        assert!(v.screen_action("settings", "", cx).is_err());
        v.screen_action("installed", "", cx).unwrap();
    });
    settle(&view, cx, "installed library", |v| ready(&v.library));
    view.update(cx, |v, cx| {
        assert_eq!(v.screen_state()["items"][0]["openable"], true);
        v.screen_action("open", "soft-glow", cx).unwrap();
        assert_eq!(v.screen_state()["detail"], GLOW_REPO);
    });
}
