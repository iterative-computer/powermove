//! S079–S082 publish payload: the registry's git snapshot of an extension
//! folder, its loose objects and commit, and the secret and permission scans
//! the shipped app ran before uploading (v1.2.0 packages/registry snapshot.ts,
//! git/objects.ts, scan.ts and main/cloud/permission-scan.ts). Pure CPU.
use regex::{Regex, bytes};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{collections::BTreeMap, sync::LazyLock};

/// `REGISTRY_LIMITS` of the shipped registry.
pub const MAX_FILES: usize = 400;
pub const MAX_TREE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PATH_BYTES: usize = 200;
/// Commit identities use the handle at this domain (v1 `HANDLE_MAIL_DOMAIN`).
pub const HANDLE_MAIL_DOMAIN: &str = "users.trypowermove.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Blob,
    Tree,
    Commit,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Blob => "blob",
            Self::Tree => "tree",
            Self::Commit => "commit",
        }
    }
}
fn object_bytes(kind: Kind, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("{} {}\0", kind.name(), body.len()).into_bytes();
    bytes.extend_from_slice(body);
    bytes
}
/// The git object id: SHA-1 of `<type> <size>\0<body>`.
pub fn hash_object(kind: Kind, body: &[u8]) -> String {
    format!("{:x}", Sha1::digest(object_bytes(kind, body)))
}
/// A zlib-deflated loose object, as the registry's upload route takes it.
pub fn encode_loose(kind: Kind, body: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = encoder.write_all(&object_bytes(kind, body));
    encoder.finish().unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotProblem {
    BadPath,
    PathTooLong,
    DuplicatePath,
    CaseCollision,
    FileDirCollision,
    TooManyFiles,
    FileTooLarge,
    TreeTooLarge,
    EmptyTree,
}
impl SnapshotProblem {
    /// v1.2.0 `snapshotText`, for the person publishing.
    pub fn text(self, path: &str) -> String {
        match self {
            Self::BadPath => {
                format!("“{path}” isn’t a name the Store accepts. Rename it and try again.")
            }
            Self::PathTooLong => format!("“{path}” has too long a name. Shorten it and try again."),
            Self::DuplicatePath | Self::CaseCollision => {
                format!("Two files are named “{path}” apart from letter case. Rename one.")
            }
            Self::FileDirCollision => format!("“{path}” is both a file and a folder. Rename one."),
            Self::TooManyFiles => format!("The Store takes up to {MAX_FILES} files."),
            Self::FileTooLarge => {
                format!("“{path}” is larger than 2 MB, the most one file can be.")
            }
            Self::TreeTooLarge => {
                "The extension is larger than 8 MB, the most the Store takes.".into()
            }
            Self::EmptyTree => "This extension has no files to publish.".into(),
        }
    }
}
pub struct Input {
    pub path: String,
    pub bytes: Vec<u8>,
}
pub struct Object {
    pub sha: String,
    pub kind: Kind,
    pub body: Vec<u8>,
}
pub struct Snapshot {
    pub tree_sha: String,
    pub files: Vec<(String, String, usize)>,
    pub objects: Vec<Object>,
    pub total_bytes: usize,
}
/// Dot-segments and `node_modules` in any ASCII case never publish (History
/// leaves them out too: pm-ext-history `ignored`).
pub fn excluded(path: &str) -> bool {
    path.split('/')
        .any(|s| s.starts_with('.') || s.eq_ignore_ascii_case("node_modules"))
}
#[derive(Default)]
struct Node {
    files: BTreeMap<String, String>,
    dirs: BTreeMap<String, Node>,
}
/// The registry's tree of `inputs`: excluded paths dropped, limits checked,
/// blobs and trees in upload order.
pub fn snapshot(inputs: &[Input]) -> Result<Snapshot, (SnapshotProblem, String)> {
    use SnapshotProblem as P;
    let mut selected: Vec<&Input> = Vec::new();
    let mut exact = std::collections::BTreeSet::new();
    let mut folded = std::collections::BTreeSet::new();
    for input in inputs {
        let path = input.path.as_str();
        if path.is_empty()
            || path.starts_with('/')
            || path.contains('\\')
            || path.contains('\0')
            || path
                .split('/')
                .any(|s| s.is_empty() || s == "." || s == "..")
        {
            return Err((P::BadPath, path.into()));
        }
        if excluded(path) {
            continue;
        }
        if path.len() > MAX_PATH_BYTES {
            return Err((P::PathTooLong, path.into()));
        }
        if !exact.insert(path) {
            return Err((P::DuplicatePath, path.into()));
        }
        if !folded.insert(path.to_lowercase()) {
            return Err((P::CaseCollision, path.into()));
        }
        selected.push(input);
    }
    if selected.is_empty() {
        return Err((P::EmptyTree, String::new()));
    }
    if selected.len() > MAX_FILES {
        return Err((P::TooManyFiles, String::new()));
    }
    selected.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    let mut snapshot = Snapshot {
        tree_sha: String::new(),
        files: Vec::new(),
        objects: Vec::new(),
        total_bytes: 0,
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut root = Node::default();
    for input in selected {
        if input.bytes.len() > MAX_FILE_BYTES {
            return Err((P::FileTooLarge, input.path.clone()));
        }
        snapshot.total_bytes += input.bytes.len();
        if snapshot.total_bytes > MAX_TREE_BYTES {
            return Err((P::TreeTooLarge, input.path.clone()));
        }
        let segments: Vec<&str> = input.path.split('/').collect();
        let mut cursor = &mut root;
        for segment in &segments[..segments.len() - 1] {
            if cursor.files.contains_key(*segment) {
                return Err((P::FileDirCollision, input.path.clone()));
            }
            cursor = cursor.dirs.entry((*segment).into()).or_default();
        }
        let name = segments[segments.len() - 1];
        if cursor.dirs.contains_key(name) {
            return Err((P::FileDirCollision, input.path.clone()));
        }
        let sha = hash_object(Kind::Blob, &input.bytes);
        cursor.files.insert(name.into(), sha.clone());
        snapshot
            .files
            .push((input.path.clone(), sha.clone(), input.bytes.len()));
        if seen.insert(sha.clone()) {
            snapshot.objects.push(Object {
                sha,
                kind: Kind::Blob,
                body: input.bytes.clone(),
            });
        }
    }
    fn write(
        node: &Node,
        out: &mut Snapshot,
        seen: &mut std::collections::BTreeSet<String>,
    ) -> String {
        // Git order: names compared bytewise, a folder's with a trailing `/`.
        let mut entries: Vec<(Vec<u8>, String, &str, String)> = Vec::new();
        for (name, sha) in &node.files {
            entries.push((
                name.as_bytes().to_vec(),
                name.clone(),
                "100644",
                sha.clone(),
            ));
        }
        for (name, child) in &node.dirs {
            let sha = write(child, out, seen);
            let mut key = name.as_bytes().to_vec();
            key.push(b'/');
            entries.push((key, name.clone(), "40000", sha));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut body = Vec::new();
        for (_, name, mode, sha) in entries {
            body.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            body.extend(
                (0..20).map(|i| u8::from_str_radix(&sha[2 * i..2 * i + 2], 16).unwrap_or(0)),
            );
        }
        let sha = hash_object(Kind::Tree, &body);
        if seen.insert(sha.clone()) {
            out.objects.push(Object {
                sha: sha.clone(),
                kind: Kind::Tree,
                body,
            });
        }
        sha
    }
    snapshot.tree_sha = write(&root, &mut snapshot, &mut seen);
    Ok(snapshot)
}
/// The release commit: `tree`, optional parent, the handle as author and
/// committer at `time` (UTC), message `<coordinate> <version>`.
pub fn encode_commit(
    tree: &str,
    parent: Option<&str>,
    handle: &str,
    time: u64,
    message: &str,
) -> Vec<u8> {
    let person = format!("{handle} <{handle}@{HANDLE_MAIL_DOMAIN}> {time} +0000");
    let mut text = format!("tree {tree}\n");
    if let Some(parent) = parent {
        text.push_str(&format!("parent {parent}\n"));
    }
    text.push_str(&format!("author {person}\ncommitter {person}\n\n{message}"));
    text.into_bytes()
}
/// `manifest.json` as the shipped app wrote it: two-space JSON and a newline.
pub fn manifest_text(raw: &Value) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(raw).unwrap_or_default()
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: String,
    pub line: u32,
    pub kind: &'static str,
    /// A `// powermove-secret-ok: <reason>` beside it.
    pub waived: Option<String>,
}
impl Finding {
    /// Plainly a key. Anything else can have a reason to be there.
    pub fn is_key(&self) -> bool {
        RULES.keys.iter().any(|(kind, _)| *kind == self.kind)
    }
}
/// What a secret looks like: the Store's own list.
struct Rules {
    keys: Vec<(&'static str, bytes::Regex)>,
    quoted: Regex,
    length: usize,
    entropy: f64,
    never: Regex,
    settings: Regex,
    setting: Regex,
    named: Regex,
    reason: Regex,
}
static RULES: LazyLock<Rules> = LazyLock::new(|| {
    static LIST: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../../../packages/registry/src/secret-rules.json"
        ))
        .unwrap()
    });
    let text = |value: &'static Value| value.as_str().unwrap();
    let regex = |value| Regex::new(text(value)).unwrap();
    let any_case = |value| Regex::new(&format!("(?i){}", text(value))).unwrap();
    let key = |pattern| bytes::Regex::new(&format!("(?-u){}", text(pattern))).unwrap();
    let keys = LIST["keys"].as_object().unwrap();
    Rules {
        keys: keys.iter().map(|(kind, pattern)| (kind.as_str(), key(pattern))).collect(),
        quoted: regex(&LIST["quoted"]),
        length: LIST["random"]["length"].as_u64().unwrap() as usize,
        entropy: LIST["random"]["entropy"].as_f64().unwrap(),
        never: regex(&LIST["random"]["never"]),
        settings: any_case(&LIST["settings"]),
        setting: regex(&LIST["setting"]),
        named: any_case(&LIST["named"]),
        reason: regex(&LIST["reason"]),
    }
});
/// The kinds of key `text` holds, by their shape.
pub fn keys_in(text: impl AsRef<[u8]>) -> Vec<&'static str> {
    let text = text.as_ref();
    RULES.keys.iter().filter(|(_, key)| key.is_match(text)).map(|(kind, _)| *kind).collect()
}
/// [`keys_in`] a file of any kind and size, also where it has two bytes a
/// letter.
pub fn keys_in_file(mut file: impl std::io::Read) -> std::io::Result<Vec<&'static str>> {
    /// Read again with the next part, for a key across the two.
    const OVERLAP: usize = 4 << 10;
    let mut part = vec![0; 1 << 20];
    let (mut has, mut found) = (0, vec![]);
    loop {
        let read = file.read(&mut part[has..])?;
        has += read;
        if read != 0 && has < part.len() {
            continue;
        }
        let text = &part[..has];
        found.extend(keys_in(text));
        if text.contains(&0) {
            let packed: Vec<u8> = text.iter().copied().filter(|byte| *byte != 0).collect();
            found.extend(keys_in(packed));
        }
        if read == 0 {
            found.sort_unstable();
            found.dedup();
            return Ok(found);
        }
        part.copy_within(has - OVERLAP.., 0);
        has = OVERLAP;
    }
}
fn entropy(s: &str) -> f64 {
    let mut counts = BTreeMap::new();
    let n = s.chars().count() as f64;
    for c in s.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    counts.values().fold(0., |bits, &c| {
        let p = c as f64 / n;
        bits - p * p.log2()
    })
}
fn waiver(lines: &[&str], index: usize, comment: &str) -> Option<String> {
    [Some(lines[index]), index.checked_sub(1).map(|i| lines[i])]
        .into_iter()
        .flatten()
        .find_map(|line| {
            let comment = line.find(comment)?;
            let reason = RULES.reason.captures(&line[comment..])?.get(1)?.as_str().trim();
            (reason.chars().count() >= 3).then(|| reason.to_owned())
        })
}
/// Whether `value` reads as a credential: long, random, and one word.
fn random(value: &str) -> bool {
    value.chars().count() >= RULES.length
        && value.contains(|c: char| c.is_ascii_alphabetic())
        && value.contains(|c: char| c.is_ascii_digit())
        && !RULES.never.is_match(value)
        && keys_in(value).is_empty()
        && entropy(value) > RULES.entropy
}
/// Secrets in a file that leaves this Mac or that an agent saves, whatever it
/// is called: what the Store finds (`packages/registry/src/scan.ts`; both
/// read `secret-rules.json`). One that has a line 0 is in the file's name, or
/// in a file that has no lines. What isn't plainly a key needs a reason in a
/// comment beside it.
pub fn scan_file(path: &str, data: &[u8]) -> Vec<Finding> {
    let found = |line, kind, waived| Finding { path: path.into(), line, kind, waived };
    let mut out: Vec<_> = keys_in(path).into_iter().map(|kind| found(0, kind, None)).collect();
    if data[..data.len().min(8192)].contains(&0) {
        let keys = keys_in_file(data).unwrap_or_default();
        out.extend(keys.into_iter().map(|kind| found(0, kind, None)));
        return out;
    }
    let text = String::from_utf8_lossy(data);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let settings = RULES.settings.is_match(path);
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    for (i, line) in lines.iter().enumerate() {
        let number = i as u32 + 1;
        out.extend(keys_in(line).into_iter().map(|kind| found(number, kind, None)));
        let quoted = RULES.quoted.captures_iter(line).filter_map(|c| (1..=3).find_map(|g| c.get(g)));
        let mut values = vec!["high_entropy"; quoted.filter(|value| random(value.as_str())).count()];
        if values.is_empty()
            && settings
            && let Some(setting) = RULES.setting.captures(line)
            && let Some(name) = setting.get(1).or(setting.get(2))
            && (random(&setting[3])
                || RULES.named.is_match(name.as_str())
                    && setting[3].contains(|c: char| c.is_ascii_digit()))
            && keys_in(&setting[3]).is_empty()
        {
            values.push("setting");
        }
        let comment = if settings { "#" } else { "//" };
        out.extend(values.into_iter().map(|kind| found(number, kind, waiver(&lines, i, comment))));
    }
    out
}
pub use super::publish_scan::{dynamic_imports, permission_findings};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn objects_hash_like_git() {
        // `git hash-object` of "hello\n" and of the empty tree.
        assert_eq!(
            hash_object(Kind::Blob, b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        assert_eq!(
            hash_object(Kind::Tree, b""),
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
        let loose = encode_loose(Kind::Blob, b"hello\n");
        let mut inflated = Vec::new();
        use std::io::Read;
        flate2::read::ZlibDecoder::new(&loose[..])
            .read_to_end(&mut inflated)
            .unwrap();
        assert_eq!(inflated, b"blob 6\0hello\n");
    }
    #[test]
    fn a_tree_is_the_registry_snapshot_and_refuses_what_it_refuses() {
        let input = |path: &str, bytes: &[u8]| Input {
            path: path.into(),
            bytes: bytes.to_vec(),
        };
        let snap = snapshot(&[
            input("manifest.json", b"{}"),
            input("src/index.ts", b"export {}"),
            input(".git/HEAD", b"x"),
            input("node_modules/a.js", b"x"),
            input("lib/Node_Modules/a.js", b"x"),
        ])
        .unwrap();
        assert_eq!(snap.files.len(), 2);
        // Two blobs, the src tree and the root tree.
        assert_eq!(snap.objects.len(), 4);
        // `git mktree` of the same entries agrees (folder sorts as "src/").
        let src = hash_object(Kind::Tree, &{
            let mut b = b"100644 index.ts\0".to_vec();
            b.extend((0..20).map(|i| {
                u8::from_str_radix(&hash_object(Kind::Blob, b"export {}")[2 * i..2 * i + 2], 16)
                    .unwrap()
            }));
            b
        });
        assert_eq!(snap.objects[2].sha, src);
        for (paths, problem) in [
            (vec!["a/../b"], SnapshotProblem::BadPath),
            (vec!["A.ts", "a.ts"], SnapshotProblem::CaseCollision),
            (vec!["a", "a/b"], SnapshotProblem::FileDirCollision),
            (vec![".hidden"], SnapshotProblem::EmptyTree),
        ] {
            let inputs: Vec<_> = paths.iter().map(|p| input(p, b"x")).collect();
            assert_eq!(snapshot(&inputs).err().map(|e| e.0), Some(problem));
        }
        let commit = String::from_utf8(encode_commit(
            &snap.tree_sha,
            None,
            "maker",
            1,
            "maker/x 1.0.0",
        ))
        .unwrap();
        assert!(commit.starts_with(&format!(
            "tree {}\nauthor maker <maker@users.trypowermove.com> 1 +0000\n",
            snap.tree_sha
        )));
    }
    #[test]
    fn scans_find_secrets_and_waivers() {
        let key = format!("const k = \"sk-ant-{}\";", "a".repeat(20));
        assert_eq!(scan_file("index.ts", key.as_bytes())[0].kind, "anthropic_key");
        let random = "const t = \"Zq8Xw2Lp9Rt4Vn7Ks1Mb6Jh3Gf5Dc0Ae2Bq9Wy\";";
        let found = scan_file("index.ts", random.as_bytes());
        assert_eq!(
            (found[0].kind, found[0].waived.is_none()),
            ("high_entropy", true)
        );
        let waived = format!("{random} // powermove-secret-ok: test fixture id");
        assert_eq!(
            scan_file("index.ts", waived.as_bytes())[0].waived.as_deref(),
            Some("test fixture id")
        );
    }
    /// The Store's scan reads the same cases.
    #[test]
    fn the_shared_secret_cases() {
        let list: Value = serde_json::from_str(include_str!(
            "../../../../../../packages/registry/test/fixtures/secret-cases.json"
        ))
        .unwrap();
        let joined = |value: &Value| match value {
            Value::Array(parts) => parts.iter().filter_map(Value::as_str).collect(),
            one => one.as_str().unwrap().to_owned(),
        };
        for case in list["cases"].as_array().unwrap() {
            let text = joined(&case["text"]);
            let data: Vec<u8> = match case["encoding"].as_str() {
                Some("latin1") => text.chars().map(|c| u8::try_from(c).unwrap()).collect(),
                Some("utf16le") => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                _ => text.into_bytes(),
            };
            let mut found: Vec<_> = scan_file(&joined(&case["path"]), &data)
                .into_iter()
                .map(|f| {
                    let reason = f.waived.map(|reason| format!(" {reason}")).unwrap_or_default();
                    format!("{} {}{reason}", f.line, f.kind)
                })
                .collect();
            found.sort();
            assert_eq!(serde_json::json!(found), case["finds"], "{}", case["name"]);
        }
    }
}
