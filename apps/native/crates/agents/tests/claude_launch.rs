mod support;
use pm_agents::{
    Access, ApprovalMode, approvals::Authority, claude, claude_launch::Options, launch::RunFiles,
};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt};
use support::Temp;
#[test]
fn native_claude_profiles_preserve_project_arguments_and_confine_editor_tools() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/main-claude-launch.json")).unwrap();
    assert_eq!(
        fixture["reference"],
        "c7f46a05641b23944d3692c9d80f9677c7e1ef1d"
    );
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 15);
    let temp = Temp::new();
    for case in cases {
        let options: Options = serde_json::from_value(case["options"].clone()).unwrap();
        let access: Access = serde_json::from_value(case["access"].clone()).unwrap();
        let approval: ApprovalMode = serde_json::from_value(case["approval"].clone()).unwrap();
        let authority = Authority::new(access, approval, access == Access::Computer).unwrap();
        let files = RunFiles::new(&temp.0.join("workspace")).unwrap();
        let actual = options.argv(&authority, &files).unwrap();
        let mut expected: Vec<String> = serde_json::from_value(case["argv"].clone()).unwrap();
        // Native runs answer in plain text (a schema costs a whole extra
        // request), with only the built-in tools an edit can use: what main
        // passed for each is the pinned v1 evidence.
        let schema = expected.iter().position(|s| s == "--json-schema").unwrap();
        expected.drain(schema..schema + 2);
        let system = expected.iter().position(|s| s == "--system-prompt").unwrap() + 1;
        expected[system] = expected[system]
            .replace("\n\nReturn the final answer only through the requested JSON schema.", "");
        let tools = expected.iter().position(|s| s == "--tools").unwrap() + 1;
        expected[tools] = "Bash,Read,Edit,Write,WebSearch,WebFetch,AskUserQuestion,ToolSearch".into();
        if let Some(allowed) = expected.iter().position(|s| s == "--allowedTools") {
            expected[allowed + 1] = expected[allowed + 1]
                .replace("Glob,Grep,", "")
                .replace("Skill,Agent,Task", "ToolSearch");
        }
        // Native internal Editor authority has no provider filesystem, shell,
        // web or unrelated MCP tools. Preserve the pinned v1 evidence on disk.
        if access == Access::Editor {
            for flag in [
                "--tools",
                "--allowedTools",
                "--disallowedTools",
                "--mcp-config",
            ] {
                let i = expected.iter().position(|s| s == flag).unwrap() + 1;
                expected[i] = match flag {
                    "--tools" => "ToolSearch".into(),
                    "--allowedTools" => {
                        let native = if options.native_tools.is_some() {
                            options.inspection_tool_names.clone()
                        } else {
                            vec![]
                        };
                        std::iter::once("ToolSearch".to_owned())
                            .chain(native)
                            .collect::<Vec<_>>()
                            .join(",")
                    },
                    "--disallowedTools" => "Bash,Monitor,PowerShell,Read,Glob,Grep,Write,Edit,NotebookEdit,WebSearch,WebFetch".into(),
                    _ => {
                        let mut config: Value = serde_json::from_str(&expected[i]).unwrap();
                        config["mcpServers"].as_object_mut().unwrap().retain(|name, _| name == "powermove");
                        config.to_string()
                    }
                };
            }
        }
        if access == Access::Project {
            let at = expected.iter().position(|s| s == "--mcp-config").unwrap() + 2;
            expected.insert(at, "--strict-mcp-config".into());
            // Certificates are checked by macOS's trust service (pip, gh).
            let at = expected.iter().position(|s| s == "--settings").unwrap() + 1;
            let mut settings: Value = serde_json::from_str(&expected[at]).unwrap();
            settings["sandbox"]["enableWeakerNetworkIsolation"] = Value::Bool(true);
            expected[at] = settings.to_string();
        }
        // These CLI values are parsed as JSON; property order has no meaning.
        // The MCP configuration and the system prompt main put in the
        // arguments are files here, with the same content. All flag/value
        // positions and other bytes are compared exactly.
        assert_eq!(actual.len(), expected.len());
        for (i, (a, b)) in actual.iter().zip(&expected).enumerate() {
            let json = |text: &str| serde_json::from_str::<Value>(text).unwrap();
            match if i > 0 { expected[i - 1].as_str() } else { "" } {
                "--mcp-config" => assert_eq!(json(&fs::read_to_string(a).unwrap()), json(b)),
                "--system-prompt" => assert_eq!(&fs::read_to_string(a).unwrap(), b),
                "--settings" => assert_eq!(json(a), json(b)),
                _ if b == "--system-prompt" => assert_eq!(a, "--system-prompt-file"),
                _ => assert_eq!(a, b, "{access:?}/{approval:?} argument {i}"),
            }
        }
        assert_eq!(
            claude::user_message(&options.prompt, &options.image_paths),
            case["message"]
        );
    }
}
#[test]
fn native_launch_requires_instructions_and_valid_mcp_maps() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/main-claude-launch.json")).unwrap();
    let options: Options = serde_json::from_value(fixture["cases"][0]["options"].clone()).unwrap();
    let authority = Authority::new(Access::Project, ApprovalMode::Auto, false).unwrap();
    for invalid in 0..3 {
        let mut changed = options.clone();
        match invalid {
            0 => changed.instructions.clear(),
            1 => changed.external_mcp_servers = Value::Null,
            _ => changed.native_tools = Some(Value::Null),
        }
        let temp = Temp::new();
        let files = RunFiles::new(&temp.0.join("workspace")).unwrap();
        assert!(changed.argv(&authority, &files).is_err());
    }
}
#[test]
fn server_secrets_and_the_system_prompt_reach_claude_as_private_files_not_arguments() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/main-claude-launch.json")).unwrap();
    let mut options: Options =
        serde_json::from_value(fixture["cases"][0]["options"].clone()).unwrap();
    options.instructions = "fixture-instructions".into();
    options.external_mcp_servers = json!({
        "local": {"type": "stdio", "command": "fixture", "env": {"API_KEY": "fixture-secret-key"}},
        "remote": {"type": "http", "url": "https://example.test/mcp",
            "headers": {"Authorization": "Bearer fixture-secret-token"}},
    });
    let temp = Temp::new();
    for access in [Access::Project, Access::Computer] {
        let authority =
            Authority::new(access, ApprovalMode::Auto, access == Access::Computer).unwrap();
        let files = RunFiles::new(&temp.0.join("workspace")).unwrap();
        let argv = options.argv(&authority, &files).unwrap();
        for private in [
            "fixture-secret-key",
            "fixture-secret-token",
            "fixture-instructions",
        ] {
            assert!(
                !argv.iter().any(|a| a.contains(private)),
                "{access:?}: {private}"
            );
        }
        let file = |flag: &str| {
            let path = &argv[argv.iter().position(|a| a == flag).unwrap() + 1];
            let mode =
                |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(path.as_ref()), 0o600, "{flag}");
            assert_eq!(
                mode(std::path::Path::new(path).parent().unwrap()),
                0o700,
                "{flag}"
            );
            fs::read_to_string(path).unwrap()
        };
        let config: Value = serde_json::from_str(&file("--mcp-config")).unwrap();
        assert_eq!(
            config["mcpServers"]["local"]["env"]["API_KEY"],
            "fixture-secret-key"
        );
        assert_eq!(
            config["mcpServers"]["remote"]["headers"]["Authorization"],
            "Bearer fixture-secret-token"
        );
        assert_eq!(
            file("--system-prompt-file"),
            options.system_prompt(&authority)
        );
        // The files last as long as the run that was handed them.
        let folder = std::path::PathBuf::from(
            &argv[argv.iter().position(|a| a == "--mcp-config").unwrap() + 1],
        );
        drop(files);
        assert!(!folder.exists());
    }
}
