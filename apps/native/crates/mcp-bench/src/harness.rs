//! Real headless `Automation` + `McpSession` harness for `pm-mcp-bench`.
use pm_mcp::{
    Automation, McpSession,
    services::{ExportChild, VideoDelivered, VideoExportRequest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use tempfile::TempDir;

/// Fast synthetic export child so background-export capability probes test the
/// MCP/script contract without requiring a full video render subprocess.
struct SyntheticExportChild;

impl ExportChild for SyntheticExportChild {
    fn video(&self, request: &VideoExportRequest) -> pm_mcp::Result<VideoDelivered> {
        let path = request.directory.join("bench-synthetic.mp4");
        fs::create_dir_all(&request.directory)?;
        fs::write(&path, "synthetic-bench-export")?;
        Ok(path.into())
    }
}

pub struct ScriptOutcome {
    pub elapsed_ms: f64,
    pub response_bytes: usize,
    pub is_error: bool,
    pub ok: bool,
    pub body: Value,
    pub error: Option<String>,
}

pub struct TypesOutcome {
    pub elapsed_ms: f64,
    pub response_bytes: usize,
    pub text_bytes: usize,
    pub is_error: bool,
    pub declarations: String,
}

pub struct BenchSession {
    _temp: TempDir,
    pub host: Arc<Mutex<Automation>>,
    pub session: McpSession,
    pub project_id: String,
    pub start_response: Value,
    pub start_response_bytes: usize,
}

impl BenchSession {
    pub fn new(name: &str) -> Result<Self, String> {
        let temp = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
        let root = temp
            .path()
            .canonicalize()
            .map_err(|e| format!("canonicalize: {e}"))?;
        let profile = root.join("profile");
        let exports = root.join("exports");
        fs::create_dir_all(&profile).map_err(|e| format!("mkdir profile: {e}"))?;
        fs::create_dir_all(&exports).map_err(|e| format!("mkdir exports: {e}"))?;

        let mut host =
            Automation::new(profile, exports).map_err(|e| format!("Automation::new: {e}"))?;
        host.export_child = Arc::new(SyntheticExportChild);
        let created = host
            .create_project(&json!({
                "name": name,
                "width": 1920,
                "height": 1080,
                "fps": 30,
                "duration": 10
            }))
            .map_err(|e| format!("create_project: {e}"))?;
        let project_id = created["projectId"]
            .as_str()
            .ok_or_else(|| "create_project missing projectId".to_owned())?
            .to_owned();

        let host = Arc::new(Mutex::new(host));
        let mut session = McpSession::new(host.clone());
        let start_response = session.call(
            "start_session",
            json!({
                "prompt": name,
                "access": "project",
                "context": "project"
            }),
        );
        let start_response_bytes = json_bytes(&start_response);
        if start_response["isError"] == true {
            return Err(format!("start_session failed: {start_response}"));
        }

        Ok(Self {
            _temp: temp,
            host,
            session,
            project_id,
            start_response,
            start_response_bytes,
        })
    }

    pub fn call_tool(&mut self, name: &str, args: Value) -> (Value, usize, f64) {
        let t0 = Instant::now();
        let resp = self.session.call(name, args);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let bytes = json_bytes(&resp);
        (resp, bytes, elapsed_ms)
    }

    pub fn run_script(&mut self, script: &str) -> ScriptOutcome {
        let (resp, response_bytes, elapsed_ms) =
            self.call_tool("run_script", json!({ "script": script }));
        let is_error = resp["isError"] == true;
        let raw_text = resp["content"][0]["text"].as_str().unwrap_or("");
        let body: Value =
            serde_json::from_str(raw_text).unwrap_or_else(|_| json!({ "raw": raw_text }));
        let ok = !is_error && body["ok"] == true;
        let error = if ok {
            None
        } else {
            body["error"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| (!raw_text.is_empty()).then(|| raw_text.to_owned()))
                .or_else(|| Some("unknown script failure".to_owned()))
        };
        ScriptOutcome {
            elapsed_ms,
            response_bytes,
            is_error,
            ok,
            body,
            error,
        }
    }

    pub fn run_types(&mut self, topics: &[&str]) -> TypesOutcome {
        let (resp, response_bytes, elapsed_ms) =
            self.call_tool("run_script", json!({ "types": topics }));
        let is_error = resp["isError"] == true;
        let raw_text = resp["content"][0]["text"].as_str().unwrap_or("");
        let body: Value = serde_json::from_str(raw_text).unwrap_or(Value::Null);
        let declarations = body["declarations"].as_str().unwrap_or(raw_text).to_owned();
        let text_bytes = declarations.len();
        TypesOutcome {
            elapsed_ms,
            response_bytes,
            text_bytes,
            is_error,
            declarations,
        }
    }
}

pub fn json_bytes(v: &Value) -> usize {
    serde_json::to_string(v).map_or(0, |s| s.len())
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("mcp-bench lives at apps/native/crates/mcp-bench")
        .to_path_buf()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioResult {
    pub id: String,
    pub name: String,
    pub category: String,
    pub passed: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub passed: usize,
    pub total: usize,
    pub pass_rate_pct: f64,
    pub scenarios: Vec<ScenarioResult>,
}

impl ScenarioReport {
    pub fn from_scenarios(scenarios: Vec<ScenarioResult>) -> Self {
        let total = scenarios.len();
        let passed = scenarios.iter().filter(|s| s.passed).count();
        let pass_rate_pct = if total == 0 {
            0.0
        } else {
            (passed as f64 / total as f64) * 100.0
        };
        Self {
            passed,
            total,
            pass_rate_pct,
            scenarios,
        }
    }
}

pub fn scenario(id: &str, name: &str, category: &str, result: Result<(), String>) -> ScenarioResult {
    match result {
        Ok(()) => ScenarioResult {
            id: id.to_owned(),
            name: name.to_owned(),
            category: category.to_owned(),
            passed: true,
            detail: None,
        },
        Err(err) => ScenarioResult {
            id: id.to_owned(),
            name: name.to_owned(),
            category: category.to_owned(),
            passed: false,
            detail: Some(err),
        },
    }
}

pub fn check_ts(decls: &str, body: &str) -> Result<(), String> {
    let wrapped = format!("async function __main() {{\n{body}\n}}");
    let diags = pm_runtime_v8::type_check(decls, &wrapped)?;
    if !diags.is_empty() {
        let msgs: Vec<String> = diags.iter().map(|d| d.message.clone()).collect();
        return Err(format!("TS diagnostics ({}): {}", diags.len(), msgs.join("; ")));
    }
    Ok(())
}

pub fn is_pm_call_declared(dts: &str, parts: &[&str]) -> Option<bool> {
    if parts.is_empty() {
        return None;
    }
    for ns in &parts[..parts.len() - 1] {
        if !dts.contains(&format!("namespace {ns} {{")) && !dts.contains(&format!("const {ns}: {{")) {
            return None;
        }
    }
    let name = parts[parts.len() - 1];
    if dts.contains(&format!("const {name}: NotYetBuilt")) {
        return Some(false);
    }
    [
        format!("function {name}("),
        format!("function {name}<"),
        format!("    {name}("),
        format!("    {name}<"),
        format!("    readonly {name}: "),
        format!("    {name}: "),
        format!("namespace {name} {{"),
        format!("const {name}: {{"),
        format!("const {name}: "),
    ]
    .iter()
    .any(|form| dts.contains(form.as_str()))
    .then_some(true)
}

pub fn pm_call_paths(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, _) in raw.match_indices("pm.") {
        if at > 0 && raw.as_bytes()[at - 1].is_ascii_alphanumeric() {
            continue;
        }
        let path: String = raw[at + 3..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
            .collect();
        let trimmed = path.trim_end_matches('.');
        if !trimmed.is_empty() && trimmed != "*" {
            out.push(trimmed.to_owned());
        }
    }
    out
}
