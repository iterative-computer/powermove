//! Native Claude Code launch contract from owner-pinned main c7f46a056.
//! The host supplies its existing isolated home, native MCP descriptor, model
//! discovery and instruction text. No Node launcher or auth migration is used.
use crate::{Access, ApprovalMode, approvals::Authority, claude, launch::RunFiles, transport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub prompt: String,
    pub image_paths: Vec<String>,
    pub model: Option<String>,
    /// Already normalized by the provider's discovered effort catalog.
    pub effort: Option<String>,
    pub session_id: Option<String>,
    pub extensions_dir: Option<String>,
    pub instructions: String,
    pub additional_instructions: Option<String>,
    pub shell_network_instructions: String,
    pub native_tools: Option<Value>,
    pub tool_names: Vec<String>,
    pub inspection_tool_names: Vec<String>,
    pub external_mcp_servers: Value,
    /// True only when the host can display and settle fallback approval cards.
    pub ask_outside_sandbox: bool,
    /// A turn the host sent on its own (a repair after failed checks).
    #[serde(default)]
    pub automated: bool,
}
/// Claude Code's own tools a Project or Full access run is given. Every tool's
/// description is sent with every request, so this is what an edit can need:
/// a shell (which also searches files), files, the web and a question to the
/// person. Powermove's delegate_task and skills stand in for Claude Code's.
const CODING_TOOLS: &str = "Bash,Read,Edit,Write,WebSearch,WebFetch,AskUserQuestion,ToolSearch";
/// Those a Project run uses without asking.
const PROJECT_TOOLS: &str = "Read,Bash,WebSearch,WebFetch,ToolSearch";
/// A Composition-only run has Powermove's tools and the search that loads them.
const EDITOR_TOOLS: &str = "ToolSearch";
const DISALLOWED: &str =
    "Bash,Monitor,PowerShell,Read,Glob,Grep,Write,Edit,NotebookEdit,WebSearch,WebFetch";
const ASKING: &str = "APPROVALS\nThe sandbox confines writes to this workspace. When a command genuinely needs to run outside it, such as installing a font or writing to the user's home folder, retry that one command with dangerouslyDisableSandbox: true and a clear description. Powermove asks the user to approve it; if they decline, do not retry it.";
const AUTO: &str = "APPROVALS\nThe sandbox confines writes to this workspace. When a command genuinely needs to run outside it, such as installing a font or writing to the user's home folder, retry that one command with dangerouslyDisableSandbox: true and a clear description. An automatic reviewer approves routine requests and may ask the user; if a request is declined, do not retry it.";
fn unwritten(error: std::io::Error) -> String {
    format!("The run's private files couldn't be written: {error}")
}
impl Options {
    /// Claude Code's arguments. Another account on this Mac can read a
    /// process's arguments, so the MCP configuration (it can hold the keys and
    /// tokens of the person's own servers) and the system prompt are written
    /// to `files` and named by path.
    pub fn argv(&self, authority: &Authority, files: &RunFiles) -> Result<Vec<String>, String> {
        if self.instructions.is_empty() {
            return Err("Claude requires run instructions".into());
        }
        let mut external = self
            .external_mcp_servers
            .as_object()
            .cloned()
            .ok_or("Invalid external MCP servers")?;
        external.remove("powermove");
        if authority.access == Access::Editor {
            external.clear();
        }
        let external_tools = external
            .keys()
            .map(|n| format!("mcp__{n}__*"))
            .collect::<Vec<_>>();
        if let Some(native) = &self.native_tools {
            let mut server = json!({"type":"stdio"});
            server.as_object_mut().unwrap().extend(
                native
                    .as_object()
                    .ok_or("Invalid native MCP descriptor")?
                    .clone(),
            );
            external.insert("powermove".into(), server);
        }
        let asking = authority.access == Access::Project && self.ask_outside_sandbox;
        let auto = authority.access == Access::Project && authority.approval == ApprovalMode::Auto;
        let write = |name, text: String| files.write(name, &text).map_err(unwritten);
        let mut args = vec![
            "--print".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--permission-prompt-tool".into(),
            "stdio".into(),
            "--include-partial-messages".into(),
            "--verbose".into(),
            "--mcp-config".into(),
            write(
                "mcp-config.json",
                json!({"mcpServers":external}).to_string(),
            )?,
        ];
        if authority.access == Access::Project {
            args.push("--strict-mcp-config".into());
        }
        for (flag, value) in [("--model", &self.model), ("--effort", &self.effort)] {
            if let Some(value) = value.as_ref().filter(|s| !s.is_empty()) {
                args.extend([flag.into(), value.clone()]);
            }
        }
        if authority.access == Access::Editor {
            args.push("--no-session-persistence".into());
        }
        if let Some(session) = self.session_id.as_ref().filter(|s| !s.is_empty()) {
            args.extend(["--resume".into(), session.clone()]);
        }
        if authority.computer_allowed() {
            args.extend([
                "--dangerously-skip-permissions".into(),
                "--tools".into(),
                CODING_TOOLS.into(),
            ]);
        } else {
            let editor = authority.access == Access::Editor;
            let mut sandbox = json!({"enabled":true,"autoAllowBashIfSandboxed":!editor,
                "allowUnsandboxedCommands":asking,"failIfUnavailable":true});
            if !editor {
                sandbox["network"] = json!({"allowedDomains":["*"],"allowLocalBinding":true});
                // macOS checks certificates in its trust service: without it
                // pip, gh and the like can't open any https address.
                sandbox["enableWeakerNetworkIsolation"] = json!(true);
            }
            let mut tools = if editor {
                EDITOR_TOOLS.to_owned()
            } else if asking {
                PROJECT_TOOLS
                    .split(',')
                    .filter(|t| *t != "Bash")
                    .collect::<Vec<_>>()
                    .join(",")
            } else {
                PROJECT_TOOLS.to_owned()
            };
            if self.native_tools.is_some() {
                tools.push(',');
                tools.push_str(
                    &if editor {
                        &self.inspection_tool_names
                    } else {
                        &self.tool_names
                    }
                    .join(","),
                );
            }
            for tool in external_tools {
                tools.push(',');
                tools.push_str(&tool);
            }
            args.extend([
                "--permission-mode".into(),
                if editor {
                    "default"
                } else if auto {
                    "auto"
                } else {
                    "acceptEdits"
                }
                .into(),
                "--settings".into(),
                json!({"sandbox":sandbox}).to_string(),
                "--tools".into(),
                if editor { EDITOR_TOOLS } else { CODING_TOOLS }.into(),
                "--allowedTools".into(),
                tools,
            ]);
            if editor {
                args.extend(["--disallowedTools".into(), DISALLOWED.into()]);
            }
        }
        if let Some(path) = self.extensions_dir.as_ref().filter(|s| !s.is_empty()) {
            args.extend(["--add-dir".into(), path.clone()]);
        }
        args.extend([
            "--system-prompt-file".into(),
            write("system-prompt.txt", self.system_prompt(authority))?,
        ]);
        Ok(args)
    }
    /// The run's system prompt: every agent's instructions, then what this
    /// run's access adds.
    pub fn system_prompt(&self, authority: &Authority) -> String {
        let mut system = self.instructions.clone();
        if authority.access == Access::Project {
            system.push_str("\n\nSHELL NETWORK\n");
            system.push_str(&self.shell_network_instructions);
            if self.ask_outside_sandbox {
                system.push_str("\n\n");
                system.push_str(if authority.approval == ApprovalMode::Auto {
                    AUTO
                } else {
                    ASKING
                });
            }
        }
        if let Some(extra) = self
            .additional_instructions
            .as_ref()
            .filter(|s| !s.is_empty())
        {
            system.push_str("\n\n");
            system.push_str(extra);
        }
        system
    }
    /// Builds the real process worker. The executable and isolated environment
    /// come from runtime discovery; startup/IO/reaping never block the caller.
    pub fn launch(
        &self,
        process: transport::ProcessSpec,
        run: String,
        authority: Authority,
    ) -> Result<transport::Handle, String> {
        self.launch_fenced(process, run, authority, None, None)
    }
    pub(crate) fn launch_fenced(
        &self,
        mut process: transport::ProcessSpec,
        run: String,
        authority: Authority,
        fallback: Option<(Self, crate::launch::SignInFence)>,
        mut warm: Option<transport::Warm>,
    ) -> Result<transport::Handle, String> {
        let files = RunFiles::new(&process.cwd).map_err(unwritten)?;
        process.args = self.argv(&authority, &files)?;
        let client = |options: &Self| {
            let client = claude::Client::new(run.clone(), authority.clone(), 0);
            if authority.access != Access::Editor {
                client
                    .with_guard_prompt(options.prompt.clone())
                    .automated(options.automated)
            } else {
                client
            }
        };
        let (before_spawn, fresh_files) = fallback
            .map(
                |(fresh, fence)| -> Result<(transport::BeforeSpawn, RunFiles), String> {
                    let fresh_files = RunFiles::new(&process.cwd).map_err(unwritten)?;
                    let args = fresh.argv(&authority, &fresh_files)?;
                    let fresh_client = client(&fresh);
                    let message = claude::user_message(&fresh.prompt, &fresh.image_paths);
                    let before_spawn: transport::BeforeSpawn =
                        Box::new(move |spec, machine, initial| {
                            if fence.changed() {
                                spec.args = args;
                                *machine = transport::Machine::Claude(fresh_client);
                                initial.outgoing = vec![message];
                            }
                        });
                    Ok((before_spawn, fresh_files))
                },
            )
            .transpose()?
            .unzip();
        let files = if let Some(warm) = &mut warm {
            warm.files = Some(files);
            None
        } else {
            Some(files)
        };
        Ok(transport::spawn_prepared(
            process,
            transport::Machine::Claude(client(self)),
            vec![claude::user_message(&self.prompt, &self.image_paths)],
            before_spawn,
            warm,
        )
        .hold((files, fresh_files)))
    }
}
