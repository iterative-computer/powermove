mod support;
use pm_agents::{
    Access, ApprovalMode, Event, Provider,
    launch::{Environment, Request},
    transport::Handle,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};
use support::Temp;

/// Launches a fixture runtime whose Codex and Claude Code configurations list
/// `servers`, and returns what it was started with: Claude's argv or Codex's
/// thread/start params. `failing` names a server the runtime reports as
/// failed to start.
fn launch(
    t: &Temp,
    provider: Provider,
    access: Access,
    user_mcp: bool,
    servers: &[&str],
    failing: Option<&str>,
) -> (Handle, Value) {
    let fake = t.0.join("runtime");
    let capture = t.0.join("capture.json");
    let _ = fs::remove_file(&capture);
    fs::write(
        &fake,
        r##"#!/usr/bin/python3
import json, os, sys
args=sys.argv[1:]
path=os.environ['CAPTURE']
failing=os.environ.get('FAILING')
if 'app-server' not in args:
    with open(path,'w') as f: json.dump(args,f)
    if failing:
        print(json.dumps({'type':'system','subtype':'init','mcp_servers':[{'name':failing,'status':'failed'}]}),flush=True)
    for line in sys.stdin:
        pass
    sys.exit(0)
for line in sys.stdin:
    msg=json.loads(line)
    if 'app-server' in args and msg.get('method')=='thread/start':
        with open(path,'w') as f: json.dump(msg['params'],f)
    if 'id' in msg:
        result={'thread':{'id':'fixture-thread'}} if msg.get('method')=='thread/start' else {}
        print(json.dumps({'id':msg['id'],'result':result}),flush=True)
    if failing and msg.get('method')=='thread/start':
        print(json.dumps({'method':'mcpServer/startupStatus/updated','params':{'server':failing,'status':'failed'}}),flush=True)
"##,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut claude = serde_json::Map::new();
    let mut codex = String::new();
    for name in servers.iter().chain(&["powermove"]) {
        claude.insert(
            (*name).into(),
            json!({"command":"fixture-only-never-execute","env":{"MODE":"fixture-secret-value"}}),
        );
        codex.push_str(&format!(
            "[mcp_servers.{name}]\ncommand='fixture-only-never-execute'\nrequired=true\n"
        ));
    }
    fs::write(
        t.0.join(".claude.json"),
        json!({ "mcpServers": claude }).to_string(),
    )
    .unwrap();
    fs::write(t.0.join("config.toml"), codex).unwrap();
    let mut vars = BTreeMap::from([
        ("HOME".into(), t.0.display().to_string()),
        ("CODEX_HOME".into(), t.0.display().to_string()),
        ("CLAUDE_CONFIG_DIR".into(), t.0.display().to_string()),
        ("CLAUDE_BINARY".into(), fake.display().to_string()),
        ("CODEX_BINARY".into(), fake.display().to_string()),
        ("CAPTURE".into(), capture.display().to_string()),
        ("PM_AGENT_FAKE_SANDBOX".into(), "1".into()),
    ]);
    if let Some(name) = failing {
        vars.insert("FAILING".into(), name.into());
    }
    let env = Environment {
        profile: t.0.join("profile"),
        executable: "/fixture/powermove".into(),
        vars,
        tools: vec!["start_session".into()],
        composition_tools: vec!["get_project_state".into()],
        user_mcp: Arc::new(AtomicBool::new(user_mcp)),
        ..Default::default()
    };
    let h = pm_agents::launch::launch(
        &env,
        Request {
            run: "fixture-run".into(),
            provider,
            access,
            approval: ApprovalMode::Auto,
            computer_consent: access == Access::Computer,
            workspace: t.0.clone(),
            prompt: "Fixture request".into(),
            model: None,
            effort: None,
            images: vec![],
            files: vec![],
            role: None,
            project: None,
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let value: Value = loop {
        if let Ok(s) = fs::read_to_string(&capture) {
            if let Ok(v) = serde_json::from_str(&s) {
                break v;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{provider:?}/{access:?}: no launch capture"
        );
        thread::sleep(Duration::from_millis(5));
    };
    (h, value)
}
/// The MCP servers a launch was started with.
fn servers(provider: Provider, launched: &Value) -> Value {
    if provider == Provider::Claude {
        let args = launched.as_array().unwrap();
        let pos = args.iter().position(|v| v == "--mcp-config").unwrap();
        // A file the run keeps for as long as its handle lives.
        let config = fs::read_to_string(args[pos + 1].as_str().unwrap()).unwrap();
        serde_json::from_str::<Value>(&config).unwrap()["mcpServers"].clone()
    } else {
        launched["config"]["mcp_servers"].clone()
    }
}
fn warned(h: &Handle, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Event::Warning(s)) = h.try_event()
            && s.contains(name)
        {
            return;
        }
        assert!(Instant::now() < deadline, "no startup warning for {name}");
        thread::sleep(Duration::from_millis(5));
    }
}
const LAUNCHES: [(Provider, Access); 6] = [
    (Provider::Claude, Access::Editor),
    (Provider::Claude, Access::Project),
    (Provider::Claude, Access::Computer),
    (Provider::Chatgpt, Access::Editor),
    (Provider::Chatgpt, Access::Project),
    (Provider::Chatgpt, Access::Computer),
];

#[test]
fn fixture_provider_launches_receive_user_servers_without_starting_them() {
    for (provider, access) in LAUNCHES {
        let t = Temp::new();
        let (h, value) = launch(&t, provider, access, true, &["fixture"], None);
        let servers = servers(provider, &value);
        if provider == Provider::Claude {
            let args = value.as_array().unwrap();
            if access == Access::Editor {
                assert!(servers.get("fixture").is_none());
            } else {
                assert_eq!(servers["fixture"]["command"], "fixture-only-never-execute");
                assert_eq!(servers["fixture"]["env"]["MODE"], "fixture-secret-value");
            }
            // What a server is given never shows in Claude Code's arguments.
            assert!(!value.to_string().contains("fixture-secret-value"));
            assert_eq!(servers["powermove"]["command"], "/fixture/powermove");
            if access != Access::Computer {
                assert_eq!(
                    args.iter()
                        .any(|v| v.as_str().is_some_and(|s| s.contains("mcp__fixture__*"))),
                    access == Access::Project
                );
            }
        } else {
            assert_eq!(servers["fixture"]["required"], false);
            assert_eq!(servers["fixture"]["command"], "fixture-only-never-execute");
            assert_eq!(servers["powermove"]["required"], true);
            assert_eq!(servers["powermove"]["command"], "/fixture/powermove");
        }
        drop(h);
    }
}

#[test]
fn user_servers_stay_out_of_every_launch_until_turned_on() {
    assert!(
        !Environment::default()
            .user_mcp
            .load(std::sync::atomic::Ordering::Acquire)
    );
    for (provider, access) in LAUNCHES {
        let t = Temp::new();
        let (h, value) = launch(&t, provider, access, false, &["fixture"], None);
        let servers = servers(provider, &value);
        assert!(
            servers.get("fixture").is_none(),
            "{provider:?}/{access:?}: {servers}"
        );
        assert_eq!(servers["powermove"]["command"], "/fixture/powermove");
        assert!(
            !value.to_string().contains("mcp__fixture__"),
            "{provider:?}/{access:?}"
        );
        drop(h);
    }
}

#[test]
fn a_server_that_failed_to_start_is_left_out_until_relaunch_for_its_harness() {
    for provider in [Provider::Chatgpt, Provider::Claude] {
        let t = Temp::new();
        let servers_of = |failing| {
            let (h, value) = launch(
                &t,
                provider,
                Access::Project,
                true,
                &["flaky", "steady"],
                failing,
            );
            (h, servers(provider, &value))
        };
        let (h, first) = servers_of(Some("flaky"));
        assert!(first.get("flaky").is_some(), "{provider:?}: {first}");
        warned(&h, "flaky");
        drop(h);
        let (h, next) = servers_of(None);
        assert!(next.get("flaky").is_none(), "{provider:?}: {next}");
        assert!(next.get("steady").is_some(), "{provider:?}: {next}");
        drop(h);
    }
}
