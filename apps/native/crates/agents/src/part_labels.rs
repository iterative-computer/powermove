//! Single text-only requests for the model inspector. No editor bridge, project
//! workspace, conversation history, media reader, or API-key fallback.
use crate::{
    Access, ApprovalMode, Event, Provider, RunResult,
    approvals::Authority,
    claude, codex,
    edge::{NetRequest, fetch},
    inference,
    launch::Environment,
    runtime::Runtime,
    transport::{self, Action, Machine, ProcessSpec},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

pub fn complete(
    env: &Environment,
    provider: Provider,
    model: &str,
    prompt: String,
    cwd: &Path,
    project: Option<&str>,
) -> Option<String> {
    if !crate::launch::is_valid_model_id(model) {
        return None;
    }
    let id = format!(
        "parts-{}",
        cwd.file_name()?.to_str()?.trim_start_matches('.')
    );
    if !crate::valid_id(&id, 200) {
        return None;
    }
    let stats_id = id.clone();
    let handle = match provider {
        Provider::Aero => return aero(env, model, &prompt, project),
        Provider::Compatible => return None,
        Provider::Chatgpt => {
            let spec = ProcessSpec {
                executable: env.binary(Runtime::Codex)?,
                cwd: cwd.into(),
                env: env.codex_vars().ok()?,
                args: vec!["app-server".into()],
            };
            let run = codex::Run {
                id,
                cwd: cwd.to_str()?.into(),
                prompt,
                model: Some(model.into()),
                reasoning_effort: Some("low".into()),
                schema: None,
                image_paths: vec![],
                resume_thread: None,
                fresh_prompt: None,
                automated: true,
                project: None,
                config: json!({"features":{"shell_tool":false,"view_image":false,"multi_agent":false},
                    "web_search":"disabled","mcp_servers":{},"project_doc_max_bytes":0}),
            };
            let handle = transport::spawn(spec, Machine::Codex(codex::Client::default()), vec![]);
            handle.send(Action::Run(Box::new(run))).ok()?;
            handle
        }
        Provider::Claude => {
            let mut vars = env.claude_vars().ok()?;
            vars.remove("ANTHROPIC_API_KEY");
            vars.remove("ANTHROPIC_AUTH_TOKEN");
            let spec = ProcessSpec {
                executable: env.binary(Runtime::Claude)?,
                cwd: cwd.into(),
                env: vars,
                args: [
                    "--print",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--mcp-config",
                    r#"{"mcpServers":{}}"#,
                    "--tools",
                    "",
                    "--max-turns",
                    "1",
                    "--model",
                    model,
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            };
            let auth = Authority::new(Access::Editor, ApprovalMode::Supervised, false).ok()?;
            transport::spawn(
                spec,
                Machine::Claude(claude::Client::new(id, auth, 0)),
                vec![claude::user_message(&prompt, &[])],
            )
        }
    };
    let result = wait_for_reply(handle);
    crate::stats::take(&stats_id);
    result
}

fn wait_for_reply(handle: transport::Handle) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        match handle.try_event() {
            Ok(Event::Completed {
                result: RunResult::Success { text, .. },
                ..
            }) => return Some(text),
            Ok(Event::Completed { .. } | Event::Stopped(_)) | Err(TryRecvError::Disconnected) => {
                return None;
            }
            Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            _ => {}
        }
    }
    None
}

fn aero(env: &Environment, model: &str, prompt: &str, project: Option<&str>) -> Option<String> {
    let live = inference::live(env, model, "low", project).ok()?;
    let (origin, mut headers) = (live.credentials)(None).ok()?;
    headers.push(("content-type".into(), "application/json".into()));
    let body = json!({"model":live.model,"stream":true,"stream_options":{"include_usage":true},
        "reasoning_effort":"low","max_completion_tokens":8192,
        "messages":[{"role":"user","content":prompt}]})
    .to_string();
    let url = format!("{origin}{}/chat/completions", inference::PATH);
    let (status, bytes) = fetch(
        live.net.as_ref(),
        &NetRequest {
            method: "POST",
            url: &url,
            headers: &headers,
            body: body.as_bytes(),
        },
    )
    .ok()?;
    if status == 401
        && let Some(token) = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .and_then(|(_, v)| v.strip_prefix("Bearer "))
    {
        let _ = (live.credentials)(Some(token));
    }
    if status != 200 || !(live.current)() {
        return None;
    }
    response(std::str::from_utf8(&bytes).ok()?)
}

fn response(stream: &str) -> Option<String> {
    let mut answer = String::new();
    let mut finished = false;
    for data in stream
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(str::trim)
    {
        if data == "[DONE]" {
            return finished.then_some(answer);
        }
        let frame: Value = serde_json::from_str(data).ok()?;
        if frame.get("error").is_some() {
            return None;
        }
        let choice = &frame["choices"][0];
        if let Some(text) = choice["delta"]["content"].as_str() {
            answer.push_str(text)
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            finished = reason == "stop"
        }
    }
    None
}
#[test]
fn only_complete_aero_replies_are_used() {
    let stream = "data: {\"choices\":[{\"delta\":{\"content\":\"[]\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n";
    assert_eq!(response(stream).as_deref(), Some("[]"));
    assert_eq!(response(&stream.replace("stop", "length")), None);
    assert_eq!(response(&stream.replace("[DONE]", "")), None);
}
