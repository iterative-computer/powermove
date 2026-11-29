#[path = "../src/replay/mod.rs"]
mod replay;
mod support;
use replay::{Difference, Message, Observations};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/replay")
}
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap()
        .to_path_buf()
}

/// Drain both pipes concurrently; neither a stuck MCP process nor a full output
/// pipe can hang the gate. Always kill/reap a timeout before reporting failure.
fn execute(mut command: Command, input: Vec<u8>, timeout: Duration) -> Vec<u8> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn replay process");
    let mut stdin = child.stdin.take().unwrap();
    let write = thread::spawn(move || stdin.write_all(&input));
    let read = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut bytes = vec![];
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let stdout = read(Box::new(child.stdout.take().unwrap()));
    let stderr = read(Box::new(child.stderr.take().unwrap()));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("replay process timed out");
        }
        thread::sleep(Duration::from_millis(10));
    };
    write.join().unwrap().unwrap();
    let bytes = stdout.join().unwrap();
    let err = stderr.join().unwrap();
    assert!(
        status.success(),
        "replay process failed: {}",
        String::from_utf8_lossy(&err)
    );
    bytes
}
fn mcp_binary() -> PathBuf {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(build_mcp_binary).clone()
}
fn build_mcp_binary() -> PathBuf {
    // A prebuilt binary may be provided by CI. Otherwise build the real crate
    // with the inherited alternate lockfile, never add a dependency to agents.
    if let Some(p) = std::env::var_os("PM_REPLAY_MCP_BINARY") {
        return p.into();
    }
    let mut build = Command::new(env!("CARGO"));
    build.current_dir(repo().join("apps/native")).args([
        "build",
        "--locked",
        "-p",
        "pm-mcp",
        "--bin",
        "powermove-mcp",
        "--message-format=json",
    ]);
    let output = execute(build, vec![], Duration::from_secs(180));
    output
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find_map(|v| {
            if v["reason"] == "compiler-artifact" && v["target"]["name"] == "powermove-mcp" {
                v["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .expect("cargo did not report the native MCP executable")
}
fn mcp(fixture: &Value) -> (Observations, Observations) {
    let temp = support::Temp::new();
    let mut command = Command::new(mcp_binary());
    command
        .arg("--profile")
        .arg(temp.0.join("synthetic-profile"))
        .arg("--exports")
        .arg(temp.0.join("synthetic-exports"));
    let mut input = vec![];
    for r in fixture["requests"].as_array().unwrap() {
        input.extend_from_slice(
            if let Some(raw) = r.as_str() {
                raw.as_bytes().to_vec()
            } else {
                serde_json::to_vec(r).unwrap()
            }
            .as_slice(),
        );
        input.push(b'\n');
    }
    let output = execute(command, input, Duration::from_secs(15));
    let mut actual = Observations::default();
    for line in output.split(|b| *b == b'\n').filter(|b| !b.is_empty()) {
        actual.wire.push(Message {
            kind: "out".into(),
            after: 0,
            value: serde_json::from_slice(line).expect("non-JSON on MCP stdout"),
        });
    }
    let expected = Observations {
        wire: fixture["responses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| Message {
                kind: "out".into(),
                after: 0,
                value: v.clone(),
            })
            .collect(),
        ..Observations::default()
    };
    (expected, actual)
}

/// The live MCP catalog is pinned main plus the native Studio, project, media
/// and command contracts. Keep the tagged transcript immutable and its full
/// delta visible, requiring that delta to match these exact source inputs.
fn brand_catalog_copy(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if matches!(key.as_str(), "description" | "instructions") {
                    if let Some(text) = child.as_str() {
                        *child = Value::String(text.replace("Powermove", "Forge"));
                    }
                } else {
                    brand_catalog_copy(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                brand_catalog_copy(item);
            }
        }
        _ => {}
    }
}

fn current_mcp_catalog(reference: &Observations) -> Observations {
    let main = include_bytes!("../../mcp/fixtures/catalog-main-c7f46a056.json");
    assert_eq!(
        replay::sha256(main),
        "8e0ae6094bd7149703ba9a49aec8e334fd21b1d58d75c4d72494fccd1a8ddddd"
    );
    let mut catalog: Value = serde_json::from_slice(main).unwrap();
    // Independently pin every source contract; never derive expected output
    // from the implementation being tested or loosen the transport comparison.
    let source = include_bytes!("../../mcp/fixtures/studio3d-native-catalog.json");
    assert_eq!(
        replay::sha256(source),
        "832cb68bb71286fc0f97e01ee0b62ae25ce11eb13c44ed6c6837c99cb4192350"
    );
    let source: Value = serde_json::from_slice(source).unwrap();
    for replacement in source["tools"].as_array().unwrap() {
        let tool = catalog["tools"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|tool| tool["name"] == replacement["name"])
            .unwrap();
        *tool = replacement.clone();
    }
    let source = include_bytes!("../../mcp/fixtures/project-native-catalog.json");
    assert_eq!(
        replay::sha256(source),
        "09cc13cd70c2fa65a361eed1f6558cc168239af8f5de635a5569f34914fd6cbf"
    );
    let source: Value = serde_json::from_slice(source).unwrap();
    for replacement in source["tools"].as_array().unwrap() {
        let tool = catalog["tools"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|tool| tool["name"] == replacement["name"])
            .unwrap();
        *tool = replacement.clone();
    }
    let source = include_bytes!("../../mcp/fixtures/media-native-catalog.json");
    assert_eq!(
        replay::sha256(source),
        "fa5b4ed613ff2deccf823fa01c2ecee0078edffdf91eadcfc0ef15e426361d4a"
    );
    let source: Value = serde_json::from_slice(source).unwrap();
    for replacement in source["tools"].as_array().unwrap() {
        let tool = catalog["tools"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|tool| tool["name"] == replacement["name"])
            .unwrap();
        *tool = replacement.clone();
    }
    // Composition targeting is an additive, independently pinned protocol
    // contract; the frozen v1 transcript and the full wire comparison stay.
    let source = include_bytes!("../../mcp/fixtures/composition-target-native-catalog.json");
    assert_eq!(
        replay::sha256(source),
        "37292c4c7882d2b0c495724a70e08fa6c7f3a68e3e6b3f8d413fed5f899a1948"
    );
    let source: Value = serde_json::from_slice(source).unwrap();
    for name in source["tools"].as_array().unwrap() {
        let tool = catalog["tools"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|tool| &tool["name"] == name)
            .expect("existing composition-relative tool");
        tool["inputSchema"]["properties"]["compositionId"] = source["compositionId"].clone();
    }
    // Native authoring overrides are pinned independently of the live catalog.
    let authoring: [(&[u8], &str); 2] = [
        (
            include_bytes!("../../mcp/fixtures/viewer-handles-native-catalog.json"),
            "8a91a83136fe5583fdc864670e713f0233d1cf9025cc7a50357c0f58b68d6293",
        ),
        (
            include_bytes!("../../mcp/fixtures/extension-session-native-catalog.json"),
            "7d2bca96086ef06bc0807fb55e0fddfe79d295e66cd2f6f9772686d4519b1b06",
        ),
    ];
    for (source, digest) in authoring {
        assert_eq!(replay::sha256(source), digest);
        let source: Value = serde_json::from_slice(source).unwrap();
        for replacement in source["tools"].as_array().unwrap() {
            let tool = catalog["tools"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|tool| tool["name"] == replacement["name"])
                .expect("existing authoring tool");
            *tool = replacement.clone();
        }
    }
    let source = include_bytes!("../../mcp/fixtures/native-tools.json");
    assert_eq!(
        replay::sha256(source),
        "d2b688edbcd209ce98e043be1fd85120c7ec84d6e192ee35e383dfbd287387ad"
    );
    let source: Value = serde_json::from_slice(source).unwrap();
    catalog["tools"]
        .as_array_mut()
        .unwrap()
        .extend(source.as_array().unwrap().iter().cloned());
    let source = include_bytes!("../../mcp/fixtures/mcp-speed-catalog.json");
    assert_eq!(
        replay::sha256(source),
        "f323b586ad772c8acf483bc5f3fc2c34eb47def0f862e88a4b4d0fde0f493d1d"
    );
    let speed: Value = serde_json::from_slice(source).unwrap();
    let tools = catalog["tools"].as_array_mut().unwrap();
    let composition_tools = [
        "apply_commands",
        "check_project",
        "edit_3d",
        "edit_layer_strips",
        "edit_video",
        "export_captions",
        "export_video",
        "generate_captions",
        "get_3d_scene",
        "get_project_state",
        "get_timeline",
        "import_media_to_timeline",
        "render_frames",
        "select_layers",
    ];
    for tool in tools.iter_mut() {
        let name = tool["name"].as_str().unwrap();
        let overlay = &speed["overlays"][name];
        if composition_tools.contains(&name) {
            tool["inputSchema"]["properties"]["compositionId"] = json!({
                "type":"string","minLength":1,
                "description":"Target composition ID from get_project_state.compositions. Omit for the open composition. Does not navigate the editor."
            });
        }
        if tool["name"] == "apply_commands" {
            let description = tool["description"].as_str().unwrap();
            tool["description"] = json!(format!(
                "{description} Use add_marker only when requested or when a few sparse structural cues would help."
            ));
        }
        if tool["name"] == "render_frames" {
            tool["inputSchema"]["properties"]["width"]["maximum"] = json!(8192);
        }
        if let Some(note) = overlay["note"].as_str() {
            tool["description"] = json!(format!(
                "{note}\n\n{}",
                tool["description"].as_str().unwrap()
            ));
        }
        if let Some(properties) = overlay["properties"].as_object() {
            tool["inputSchema"]["properties"]
                .as_object_mut()
                .unwrap()
                .extend(properties.clone());
        }
    }
    tools.extend(speed["tools"].as_array().unwrap().iter().cloned());
    let lab = include_bytes!("../../mcp/fixtures/effect-lab-native-tool.json");
    assert_eq!(
        replay::sha256(lab),
        "bc75fec554c8a82d0ba598cd76cfe997b039bc50facd0b22251075c042829802"
    );
    tools.push(serde_json::from_slice(lab).unwrap());
    brand_catalog_copy(&mut catalog);
    let mut expected = Observations {
        wire: reference.wire.clone(),
        events: reference.events.clone(),
        lifecycle: reference.lifecycle.clone(),
    };
    let mut lists = 0;
    for message in &mut expected.wire {
        if message.value["result"]["tools"].is_array() {
            message.value["result"]["tools"] = catalog["tools"].clone();
            lists += 1;
        }
    }
    assert_eq!(lists, 1, "the complete tools/list response is checked");
    expected
}

#[test]
fn current_catalog_delta_never_accepts_unknown_catalog_or_transport_changes() {
    let manifest = replay::load_manifest(&root());
    let case = manifest
        .cases
        .iter()
        .find(|case| case.name == "mcp-stdio")
        .unwrap();
    let fixture: Value =
        serde_json::from_slice(&fs::read(root().join(&case.file)).unwrap()).unwrap();
    let reference = Observations {
        wire: fixture["responses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| Message {
                kind: "out".into(),
                after: 0,
                value: value.clone(),
            })
            .collect(),
        ..Observations::default()
    };
    let current = current_mcp_catalog(&reference);
    let allowed = replay::report(case, &reference, &current).differences;
    assert!(
        !allowed.is_empty(),
        "tagged catalog identity is not claimed"
    );
    let list = current
        .wire
        .iter()
        .position(|message| message.value["result"]["tools"].is_array())
        .unwrap();
    for catalog_change in [true, false] {
        let mut changed = current_mcp_catalog(&reference);
        if catalog_change {
            changed.wire[list].value["result"]["tools"][0]["description"] = json!("unexpected");
        } else {
            changed.wire[0].value["unexpected"] = json!(true);
        }
        assert_ne!(
            replay::report(case, &reference, &changed).differences,
            allowed
        );
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KnownDifference {
    rule: String,
    reason: String,
    differences: Vec<Difference>,
}
#[test]
fn replay_all_surfaces_and_check_every_difference() {
    let m = replay::load_manifest(&root());
    let ledger: BTreeMap<String, KnownDifference> =
        serde_json::from_slice(&fs::read(root().join("differences.json")).unwrap()).unwrap();
    let mut reports = vec![];
    let mut source_deltas = BTreeMap::new();
    for c in &m.cases {
        let fixture = serde_json::from_slice(&fs::read(root().join(&c.file)).unwrap()).unwrap();
        let (expected, actual) = if c.surface == "mcp" {
            mcp(&fixture)
        } else {
            replay::provider(c, &fixture)
        };
        if c.name == "mcp-stdio" {
            source_deltas.insert(
                c.name.clone(),
                replay::report(c, &expected, &current_mcp_catalog(&expected)).differences,
            );
        }
        reports.push(replay::report(c, &expected, &actual));
    }
    let serialized = serde_json::to_string_pretty(&reports).unwrap();
    if let Some(path) = std::env::var_os("PM_REPLAY_REPORT") {
        fs::write(path, &serialized).unwrap();
    }
    println!("{serialized}");
    for r in &reports {
        if let Some(expected) = source_deltas.get(&r.name) {
            assert_eq!(
                &r.differences, expected,
                "{}: live MCP differs from pinned main/Studio source contracts",
                r.name
            );
        } else if r.identical {
            assert!(
                !ledger.contains_key(&r.name),
                "stale difference for {}",
                r.name
            );
        } else {
            let known = ledger
                .get(&r.name)
                .unwrap_or_else(|| panic!("unrecorded differences in {} (see report)", r.name));
            assert!(!known.rule.is_empty() && !known.reason.is_empty());
            assert_eq!(
                r.differences, known.differences,
                "{}: new or changed differences",
                r.name
            );
        }
    }
    for name in ledger.keys() {
        assert!(
            reports.iter().any(|r| r.name == *name),
            "orphan difference {name}"
        );
    }
    if std::env::var_os("PM_REPLAY_REQUIRE_IDENTICAL").is_some() {
        assert!(
            reports.iter().all(|r| r.identical),
            "P4 remains open: recorded differences are not an identical replay"
        );
    }
}
#[test]
fn source_hashes_pin_the_frozen_reference_and_recorder() {
    let m = replay::load_manifest(&root());
    for s in m.sources {
        let mut command = Command::new("git");
        command
            .current_dir(repo())
            .args(["show", &format!("{}:{}", replay::BASELINE, s.file)]);
        assert_eq!(
            replay::sha256(&execute(command, vec![], Duration::from_secs(10))),
            s.sha256,
            "tagged source changed: {}",
            s.file
        );
    }
    for recorder in [m.recorder, m.capture] {
        assert_eq!(
            replay::sha256(&fs::read(repo().join(recorder.file)).unwrap()),
            recorder.sha256
        );
    }
}
#[test]
fn differ_rejects_ids_schema_errors_order_omission_and_extras() {
    let golden = json!([
        {"id":1,"result":{"answers":{"colour":{"answers":["Blue"]}}}},
        {"id":"1","error":{"code":-32601,"message":"Unsupported"}}
    ]);
    for changed in [
        json!([{ "id":"1","result":{"answers":{"colour":{"answers":["Blue"]}}}},golden[1]]),
        json!([golden[1], golden[0]]),
        json!([golden[0]]),
        json!([golden[0], golden[1], golden[1]]),
        json!([golden[0],{"id":"1","error":{"code":-32602,"message":"Unsupported"}}]),
        json!([{"id":1,"result":null},golden[1]]),
    ] {
        assert!(!replay::diff(&golden, &changed).is_empty());
    }
    let d = replay::diff(&json!({"a/b~":null}), &json!({}));
    assert_eq!(d[0].path, "/a~1b~0");
    assert_eq!(d[0].expected, Some(Value::Null));
    assert_eq!(d[0].actual, None);
    assert!(replay::diff(&json!({"a":1,"b":2}), &json!({"b":2,"a":1})).is_empty());
}
#[test]
fn unknown_fixture_frames_are_refused() {
    let c = replay::Case {
        name: "unknown".into(),
        surface: "codex".into(),
        file: String::new(),
        sha256: String::new(),
    };
    assert!(std::panic::catch_unwind(||replay::provider(&c,&json!({"baseline":"v1.2.0","source":"synthetic","frames":[{"kind":"future-silently-skipped","value":{}}]}))).is_err());
}

#[test]
fn corpus_keeps_all_required_flows() {
    let m = replay::load_manifest(&root());
    let mut actual = m.cases.iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
    actual.sort_unstable();
    let mut required = vec![
        "codex-happy",
        "codex-question",
        "codex-steer",
        "codex-cancel",
        "codex-compact",
        "codex-async-question",
        "codex-tools",
        "codex-retry",
        "codex-exec",
        "codex-initialize-error",
        "codex-thread-error",
        "codex-turn-error",
        "codex-missing-thread",
        "codex-missing-turn",
        "codex-turn-failed",
        "codex-context-exhausted",
        "claude-control",
        "claude-stream",
        "claude-skipped-withdrawn",
        "claude-compaction-retry",
        "claude-error",
        "mcp-stdio",
        "mcp-tool-errors",
    ];
    required.sort_unstable();
    assert_eq!(
        actual, required,
        "coverage changed: review the gate inventory"
    );
}
#[test]
fn differ_retains_absence_null_and_causal_positions_in_the_ledger() {
    let expected = json!({"a":null,"events":[{"kind":"result","after":5,"value":{"ok":false}}]});
    let actual = json!({"events":[{"kind":"result","after":6,"value":{"ok":false}}]});
    let diffs = replay::diff(&expected, &actual);
    assert_eq!(diffs.len(), 2);
    let encoded = serde_json::to_string(&diffs).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<Difference>>(&encoded).unwrap(),
        diffs
    );
    assert_eq!(diffs[0].expected, Some(Value::Null));
    assert_eq!(diffs[0].actual, None);
    assert_eq!(diffs[1].path, "/events/0/after");
}
#[test]
fn manifest_refuses_unsupported_version_unsafe_paths_and_tampering() {
    let temp = support::Temp::new();
    let original: Value =
        serde_json::from_slice(&fs::read(root().join("manifest.json")).unwrap()).unwrap();
    let first = original["cases"][0]["file"].as_str().unwrap();
    fs::create_dir_all(temp.0.join(first).parent().unwrap()).unwrap();
    fs::copy(root().join(first), temp.0.join(first)).unwrap();
    for changed in [
        {
            let mut v = original.clone();
            v["version"] = json!(2);
            v
        },
        {
            let mut v = original.clone();
            v["cases"][0]["file"] = json!("../outside.json");
            v
        },
        {
            let mut v = original.clone();
            v["cases"][0]["sha256"] = json!("wrong");
            v
        },
        {
            let mut v = original.clone();
            v["synthetic"] = json!(false);
            v
        },
    ] {
        fs::write(
            temp.0.join("manifest.json"),
            serde_json::to_vec(&changed).unwrap(),
        )
        .unwrap();
        assert!(std::panic::catch_unwind(|| replay::load_manifest(&temp.0)).is_err());
    }
}
#[test]
fn process_replay_drains_full_pipes_and_kills_a_stalled_peer() {
    let mut command = Command::new("python3");
    command.args([
        "-c",
        "import sys; sys.stdout.write('x'*131072); sys.stderr.write('y'*131072)",
    ]);
    assert_eq!(
        execute(command, vec![], Duration::from_secs(5)).len(),
        131072
    );
    let before = Instant::now();
    assert!(
        std::panic::catch_unwind(|| {
            let mut stalled = Command::new("python3");
            stalled.args(["-c", "import time; time.sleep(10)"]);
            execute(stalled, vec![], Duration::from_millis(30));
        })
        .is_err()
    );
    assert!(before.elapsed() < Duration::from_secs(3));
}

#[test]
fn provider_callback_boundary_is_strictly_identical_without_losing_inspection() {
    let manifest = replay::load_manifest(&root());
    let mut cases = 0;
    let mut inspected = 0;
    for case in manifest.cases.iter().filter(|c| c.surface != "mcp") {
        let fixture = serde_json::from_slice(&fs::read(root().join(&case.file)).unwrap()).unwrap();
        let (expected, actual, inspection) = replay::provider_callbacks(case, &fixture);
        assert_eq!(expected, actual, "{} callback boundary", case.name);
        // The disjoint native stream must reconstruct every raw observation.
        let (_, raw) = replay::provider(case, &fixture);
        assert_eq!(actual.events, raw.events);
        let mut combined = actual.lifecycle.clone();
        combined.extend(inspection.lifecycle.clone());
        combined.sort_by_key(|m| m.after);
        let mut raw_lifecycle = raw.lifecycle;
        raw_lifecycle.sort_by_key(|m| m.after);
        assert_eq!(combined, raw_lifecycle, "{} inspection lost", case.name);
        cases += 1;
        inspected += inspection.lifecycle.len();
    }
    assert_eq!(cases, 21);
    assert_eq!(inspected, 28);
}
