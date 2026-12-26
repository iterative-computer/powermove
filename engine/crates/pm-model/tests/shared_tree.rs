//! Splitting a project into shareable files and joining it again.

use std::path::PathBuf;

use pm_model::canonical::{canonical_project, realize_project};
use pm_model::json::{Map, Value, parse, to_canonical_string};
use pm_model::shared_tree::{
    Facts, Files, Media, Sequence, Split, TreeError, assign_ids, check_format, claim_comments,
    comment_files, join, media, proxies, split, split_known, split_with, use_own_version,
};

fn fixtures() -> Vec<(String, Value)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/corpus");
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let project = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
            (path.display().to_string(), project)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn assigned() -> Value {
    parse(
        r#"{"id": "p", "compId": "c", "comps": {"c": {"id": "c", "w": 1, "h": 1, "fps": 30, "dur": 1, "layers": [
            {"id": "a", "type": "solid", "p": {"opacity": {"v": 1, "kf": [{"t": 0, "v": 1}, {"t": 1, "v": 2}], "expr": null}},
             "d": {}, "fx": [{"type": "blur", "p": {}}, {"id": "e", "type": "blur", "p": {}}, {"id": "e", "type": "glow", "p": {}}]},
            {"id": "a", "type": "solid", "d": {}},
            {"type": "solid", "d": {}}
        ]}}}"#,
    )
    .unwrap()
}

#[test]
fn records_without_an_id_get_one_that_every_mac_agrees_on() {
    let mut first = assigned();
    let mut second = realize_project(assigned());
    assert!(assign_ids(&mut first) && assign_ids(&mut second));
    same(&first, &second, "ids");
    assert!(!assign_ids(&mut first), "they are given once");
    let layers = first
        .get("comps")
        .unwrap()
        .get("c")
        .unwrap()
        .get("layers")
        .unwrap();
    let layers = layers.as_array().unwrap();
    let ids = |list: &Value, key: &str| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|r| r.get(key).unwrap().as_str().unwrap().to_owned())
            .collect()
    };
    let effects = ids(layers[0].get("fx").unwrap(), "id");
    assert_eq!(effects[1], "e");
    assert!(effects[0] != "e" && effects[2] != "e" && effects[0].len() == 12);
    let opacity = layers[0].get("p").unwrap().get("opacity").unwrap();
    let keys = ids(opacity.get("kf").unwrap(), "i");
    assert_ne!(keys[0], keys[1]);
    assert_eq!(layers[0].get("id").unwrap().as_str(), Some("a"));
    // A tree can be made without them: only what becomes a file needs one.
    assert_eq!(split(&assigned()).unwrap().files.len(), 5);
}

#[test]
fn a_persons_own_comments_carry_their_account_once_claimed() {
    let mut project = furnished();
    assert!(claim_comments(&mut project, "acct_1", "Ada"));
    assert!(!claim_comments(&mut project, "acct_2", "Bo"));
    let comment = split(&project).unwrap().files["comments/c2.json"].clone();
    let comment = String::from_utf8(comment).unwrap();
    assert!(comment.contains(r#""account":"acct_1""#) && comment.contains(r#""name":"Ada""#));
}

/// A project with something of everything that stays on this Mac.
fn furnished() -> Value {
    parse(
        r##"{
        "id": "p1", "name": "Film", "compId": "main", "revision": 9, "edits": [{"label": "secret edit"}],
        "memory": "a private note", "memoryEnabled": true,
        "nativeMemoryArchive": {"memory": "an older private note"},
        "params": {"plugin": {"list": ["x", "/Users/ada/plugin.dat"], "nativeCaptionArchive": ["deleted words"]}},
        "assetFolders": {"f": {"id": "f", "name": "Shots", "link": {"path": "/Users/ada/Shots", "ino": 4}}},
        "nativeAssetOrder": {"z": 0, "A/b": 1},
        "assets": {
            "z": {"id": "z", "name": "z.mov", "kind": "video", "size": 10, "sourcePath": "/Users/ada/z.mov", "fingerprint": "f1"},
            "A/b": {"id": "A/b", "name": "b.png", "kind": "image", "size": 3, "originalVersion": "v2", "link": "file:///Users/ada/b.png"}
        },
        "nativeMediaVersions": {
            "version": 1,
            "originals": {
                "v1": {"sha256": "1111111111111111111111111111111111111111111111111111111111111111", "length": 5, "mime": "image/png"},
                "v2": {"sha256": "2222222222222222222222222222222222222222222222222222222222222222", "length": 3, "mime": "image/png"}
            },
            "baselines": {}, "owners": {"v1": {"path": "/Users/ada/old.png"}}
        },
        "comments": [
            {"id": "c2", "comp": "main", "t": 1, "status": "open", "createdAt": 20, "updatedAt": 20,
             "messages": [{"id": "m", "author": "user", "text": "see /Users/typed/by/hand", "at": 20}],
             "files": [{"name": "r.png", "type": "image/png", "path": "/Users/ada/r.png"}]},
            {"id": "c1", "comp": "main", "t": 2, "status": "open", "createdAt": 10, "updatedAt": 10, "messages": []}
        ],
        "comps": {
            "main": {"id": "main", "name": "Main", "w": 100, "h": 100, "fps": 30, "dur": 2, "layers": [
                {"id": "L2", "type": "text", "name": "Two", "collapsed": true, "solo": true, "d": {"text": "Hi"},
                 "ext": {"mod": {"kept": 1, "file": "/Users/ada/mod.txt"}}},
                {"id": "l2", "type": "captions", "name": "Words", "d": {
                    "cues": [{"id": "q", "start": 0, "end": 1, "text": "kept"}],
                    "nativeCaptionArchive": [{"text": "deleted words"}]}}
            ]},
            "../up": {"id": "../up", "name": "Other", "w": 10, "h": 10, "fps": 30, "dur": 1, "layers": []}
        },
        "somethingNew": {"a": 1}
    }"##,
    )
    .unwrap()
}

fn text(files: &Files) -> String {
    files
        .iter()
        .map(|(path, bytes)| format!("{path}\n{}", std::str::from_utf8(bytes).unwrap()))
        .collect()
}

fn root(value: &mut Value) -> &mut Map {
    value.as_object_mut().unwrap()
}

#[track_caller]
fn same(a: &Value, b: &Value, what: &str) {
    if a.identical(b) {
        return;
    }
    let (a, b) = (to_canonical_string(a), to_canonical_string(b));
    let at = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let near = |s: &str| {
        let bytes = &s.as_bytes()[at.saturating_sub(120)..s.len().min(at + 120)];
        String::from_utf8_lossy(bytes).into_owned()
    };
    panic!("{what} differs at {at}:\n{}\n{}", near(&a), near(&b));
}

#[test]
fn every_fixture_comes_back_whole_with_no_unknown_field() {
    for (name, project) in fixtures() {
        let whole = canonical_project(project);
        let Split {
            files,
            local,
            unknown,
        } = split(&whole).unwrap();
        assert_eq!(unknown, Vec::<String>::new(), "{name}");
        same(&join(&files, &local).unwrap(), &whole, &name);
        // The saved form and the open composition make no difference.
        let stored = split(&realize_project(whole)).unwrap();
        assert!(stored.files == files, "{name}");
        // What is joined splits into the same files.
        let again = split(&join(&files, &Value::Null).unwrap()).unwrap();
        assert!(again.files == files, "{name}");
    }
}

#[test]
fn what_is_private_stays_here_and_comes_back() {
    let project = furnished();
    let split = split(&project).unwrap();
    let shared = text(&split.files);
    for private in [
        "ada",
        "file:",
        "secret edit",
        "private note",
        "deleted words",
        "collapsed",
        "revision",
        "compId",
        "somethingNew",
        "1111",
        "owners\":{\"",
    ] {
        assert!(!shared.contains(private), "{private} is in\n{shared}");
    }
    for kept in [
        "/Users/typed/by/hand",
        "\"solo\":true",
        "2222",
        "\"assets\":[\"z\",\"A/b\"]",
    ] {
        assert!(shared.contains(kept), "{kept} isn't in\n{shared}");
    }
    assert!(split.unknown.iter().any(|u| u == "project.somethingNew"));
    assert!(
        split
            .unknown
            .iter()
            .any(|u| u.starts_with("params.plugin.list"))
    );
    let mut expected = project;
    // Comments are listed in the order they were made.
    let comments = root(&mut expected).get_mut("comments").unwrap();
    comments.as_array_mut().unwrap().reverse();
    same(
        &join(&split.files, &split.local).unwrap(),
        &expected,
        "furnished",
    );
}

#[test]
fn the_open_composition_changes_nothing() {
    let mut project = furnished();
    let before = split(&project).unwrap();
    root(&mut project).insert("compId", Value::from("../up"));
    assert!(split(&project).unwrap().files == before.files);
    assert!(split(&realize_project(project)).unwrap().files == before.files);
}

#[test]
fn without_this_macs_values_the_main_composition_opens() {
    let split = split(&furnished()).unwrap();
    let joined = join(&split.files, &Value::Null).unwrap();
    assert_eq!(joined.get("compId").unwrap().as_str(), Some("main"));
}

#[test]
fn a_path_returns_only_to_the_file_it_was_for() {
    let split = split(&furnished()).unwrap();
    let mut files = split.files;
    let asset = files.get_mut("assets/z.json").unwrap();
    let replaced = std::str::from_utf8(asset)
        .unwrap()
        .replace("\"f1\"", "\"f2\"");
    *asset = replaced.into_bytes();
    // A layer someone deleted takes its Mac-only values with it.
    files.remove("comps/main/layers/+l2.json");
    let comp = files.get_mut("comps/main/comp.json").unwrap();
    *comp = std::str::from_utf8(comp)
        .unwrap()
        .replace("[\"L2\",\"l2\"]", "[\"l2\"]")
        .into_bytes();
    let joined = join(&files, &split.local).unwrap();
    let assets = joined.get("assets").unwrap();
    assert!(assets.get("z").unwrap().get("sourcePath").is_none());
    assert!(assets.get("A/b").unwrap().get("link").is_some());
    let main = joined.get("comps").unwrap().get("main").unwrap();
    assert_eq!(main.get("layers").unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn a_tree_with_names_or_values_the_app_never_writes_is_refused() {
    let good = split(&furnished()).unwrap().files;
    assert!(
        good.contains_key("comps/%2e%2e%2fup/comp.json"),
        "{:?}",
        good.keys()
    );
    let asset = good["assets/z.json"].clone();
    for name in [
        "assets/../../x.json",
        "/etc/passwd",
        "assets/Z.json",
        "assets/z.json/x",
        "assets\\z.json",
        "comps/main/layers/../comp.json",
        "readme.md",
    ] {
        let mut files = good.clone();
        files.insert(name.to_owned(), asset.clone());
        assert_eq!(
            join(&files, &Value::Null),
            Err(TreeError::Name(name.to_owned()))
        );
    }
    let with = |path: &str, from: &str, to: &str| {
        let mut files = good.clone();
        let text = String::from_utf8(files[path].clone()).unwrap();
        assert!(text.contains(from), "{text}");
        files.insert(path.to_owned(), text.replace(from, to).into_bytes());
        join(&files, &Value::Null)
    };
    for (path, from, to) in [
        // A path that would open a file on the reader's Mac.
        (
            "assets/z.json",
            "\"kind\":\"video\"",
            "\"kind\":\"video\",\"sourcePath\":\"/Users/me/x\"",
        ),
        ("project.json", "\"x\",null", "\"/Users/me/x\""),
        ("project.json", "\"z\",\"A/b\"", "\"z\""),
        ("comps/main/comp.json", "\"L2\",\"l2\"", "\"L2\",\"L2\""),
    ] {
        assert!(
            matches!(with(path, from, to), Err(TreeError::Malformed { .. })),
            "{to}"
        );
    }
    let mut missing = good.clone();
    missing.remove("comps/main/comp.json");
    assert!(join(&missing, &Value::Null).is_err());
}

#[test]
fn a_newer_format_is_refused_and_locks_are_left_alone() {
    let mut files = split(&furnished()).unwrap().files;
    files.insert("extensions.lock".into(), b"anything".to_vec());
    files.insert("fonts.lock".into(), b"anything".to_vec());
    check_format(&files).unwrap();
    join(&files, &Value::Null).unwrap();
    let project = String::from_utf8(files["project.json"].clone()).unwrap();
    let newer = project.replacen("\"format\":1", "\"format\":2", 1);
    files.insert("project.json".into(), newer.into_bytes());
    assert_eq!(check_format(&files), Err(TreeError::Newer(2)));
    assert_eq!(join(&files, &Value::Null), Err(TreeError::Newer(2)));
}

#[test]
fn an_asset_says_what_its_bytes_are() {
    let sequence = Media::Sequence(Sequence {
        prefix: "shot_".into(),
        suffix: ".png".into(),
        padding: 4,
        first: 1,
        last: 3,
        rate: [24, 1],
        frames: vec![(1, "a".repeat(64), 7), (3, "b".repeat(64), 8)],
    });
    let facts = Facts {
        id: None,
        assets: [("z".to_owned(), sequence.clone())].into(),
        proxies: [
            ("z".to_owned(), ("d".repeat(64), 2)),
            // Its original isn't known, or it is no asset at all.
            ("c".to_owned(), ("e".repeat(64), 2)),
            ("gone".to_owned(), ("f".repeat(64), 2)),
        ]
        .into(),
        comment_files: [("/Users/ada/r.png".to_owned(), ("c".repeat(64), 9))].into(),
        ..Default::default()
    };
    let mut project = furnished();
    root(root(&mut project).get_mut("assets").unwrap()).insert(
        "c",
        parse(r#"{"id": "c", "name": "c.obj", "kind": "model", "ext": {"mod": {"sha256": "9999999999999999999999999999999999999999999999999999999999999999"}}}"#).unwrap(),
    );
    root(root(&mut project).get_mut("comps").unwrap()).insert(
        "node_modules",
        parse(r#"{"id": "node_modules", "name": "Third", "w": 1, "h": 1, "fps": 30, "dur": 1, "layers": []}"#).unwrap(),
    );
    let split = split_with(&project, &facts).unwrap();
    // The server's test reads the same tree: `apps/cloud/test/links.test.ts`.
    let written = Value::Object(
        split
            .files
            .iter()
            .map(|(path, bytes)| {
                let text = std::str::from_utf8(bytes).unwrap();
                (path.as_str().into(), Value::from(text))
            })
            .collect(),
    );
    let kept = parse(include_str!("fixtures/shared_tree.json")).unwrap();
    same(&written, &kept, "tests/fixtures/shared_tree.json");
    assert_eq!(
        proxies(&split.files).unwrap(),
        [("z".to_owned(), ("d".repeat(64), 2))].into()
    );
    let known = media(&split.files).unwrap();
    assert_eq!(known["z"], sequence);
    assert_eq!(
        known["A/b"],
        Media::Bytes {
            sha256: "2".repeat(64),
            length: 3
        }
    );
    let comment = std::str::from_utf8(&split.files["comments/c2.json"]).unwrap();
    assert!(comment.contains(&"c".repeat(64)) && !comment.contains("ada"));
    // The path comes back beside the hash.
    let joined = join(&split.files, &split.local).unwrap();
    let file = joined.get("comments").unwrap().as_array().unwrap()[1]
        .get("files")
        .unwrap();
    let file = &file.as_array().unwrap()[0];
    assert_eq!(file.get("path").unwrap().as_str(), Some("/Users/ada/r.png"));
    // The open project doesn't say it, and its versions do.
    assert_eq!(comment_files(&project, &split.files), facts.comment_files);
    assert_eq!(split_known(&project, &split.files).unwrap().files["comments/c2.json"], split.files["comments/c2.json"]);
    let threads = root(&mut project).get_mut("comments").unwrap().as_array_mut().unwrap();
    let files = root(&mut threads[0]).get_mut("files").unwrap().as_array_mut().unwrap();
    root(&mut files[0]).insert("name", Value::from("other.png"));
    assert!(comment_files(&project, &split.files).is_empty());
}

/// Frames rendered again in place keep the original's version: here each set
/// has a name of its own, which no tree says.
#[test]
fn a_sequences_frames_have_a_version_of_their_own_only_here() {
    let sequence = |hash: &str| Sequence {
        prefix: "shot_".into(),
        suffix: ".png".into(),
        padding: 4,
        first: 1,
        last: 1,
        rate: [24, 1],
        frames: vec![(1, hash.repeat(64), 7)],
    };
    let version = |project: &Value| {
        let asset = project.get("assets").unwrap().get("A/b").unwrap();
        asset.get("originalVersion").unwrap().as_str().unwrap().to_owned()
    };
    let mut project = furnished();
    let own = use_own_version(&mut project, "A/b", &sequence("a")).unwrap();
    assert_eq!(version(&project), own);
    // The same frames have the same name, and others another.
    assert_eq!(use_own_version(&mut project, "A/b", &sequence("a")).unwrap(), own);
    assert_ne!(use_own_version(&mut project, "A/b", &sequence("b")).unwrap(), own);
    // It has no version to name.
    assert_eq!(use_own_version(&mut project, "z", &sequence("a")), None);

    use_own_version(&mut project, "A/b", &sequence("a"));
    let versions = root(&mut project).get_mut("nativeMediaVersions").unwrap();
    let originals = root(versions).get_mut("originals").unwrap();
    let record = originals.get("v2").unwrap().clone();
    root(originals).insert(own.as_str(), record);
    let facts = Facts {
        assets: [("A/b".to_owned(), Media::Sequence(sequence("a")))].into(),
        ..Default::default()
    };
    let split = split_with(&project, &facts).unwrap();
    assert!(!text(&split.files).contains(&own));
    // Where its frames are here comes back; elsewhere it is the shared one.
    assert_eq!(version(&join(&split.files, &split.local).unwrap()), own);
    assert_eq!(version(&join(&split.files, &Value::Null).unwrap()), "v2");
}
