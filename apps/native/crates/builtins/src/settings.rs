//! Profile/project services used by the built-in Settings realm. Actor receipts
//! remain the only success boundary; unsupported native services refuse visibly.
use pm_environment::{here, words::HERE};
use crate::{
    data::{Backend, wire},
    models::NativeCommand,
};
use pm_agents::{Provider, account::State};
use pm_kernel::{
    Call, Request, WriteBody,
    commands::comps::{CompCommand, CompPatch, EXPORT_RATE_CHOSEN},
};
use serde_json::{Value, json};

const REDUCE_MOTION: &str = "interface.reduceMotion";
const EVEN_PANELS: &str = "interface.evenSidePanels";

/// The shipped composition size presets (v1.2.0 `RESOLUTION_PRESETS`).
/// Settings ▸ Project ▸ Export defaults: (row id, field, label, detail).
const EXPORT_ROWS: [(&str, &str, &str, &str); 8] = [
    (
        "format",
        "format",
        "Format",
        "Container and codec of the exported file.",
    ),
    (
        "resolution",
        "scale",
        "Resolution",
        "Rendered size relative to the composition.",
    ),
    (
        "export-fps",
        "fps",
        "Frame Rate",
        "Frames written per second of exported video.",
    ),
    (
        "range",
        "range",
        "Range",
        "Export the work area or the whole composition.",
    ),
    (
        "quality",
        "quality",
        "Quality",
        "Video bitrate used for video exports.",
    ),
    (
        "motion-blur",
        "mblur",
        "Motion Blur",
        "Render motion blur for moving layers.",
    ),
    (
        "audio",
        "audio",
        "Include Audio",
        "Mix composition audio into the video.",
    ),
    (
        "alpha",
        "alpha",
        "Transparent Background",
        "Keep the background see-through, with straight alpha.",
    ),
];
/// A usable work area (`[start, end]`, end after start), as main's planner asks.
pub(crate) fn work_span(work: &Value) -> Option<(f64, f64)> {
    let (a, b) = (work.get(0)?.as_f64()?, work.get(1)?.as_f64()?);
    (b > a).then_some((a, b))
}
/// v1 `EXPORT_FRAME_RATES`.
const EXPORT_FRAME_RATES: [f64; 8] = [
    24000. / 1001.,
    24.,
    25.,
    30000. / 1001.,
    30.,
    50.,
    60000. / 1001.,
    60.,
];
/// The mastering peaks an HDR project offers, in nits (Settings › Project ›
/// Color and New Project); 1000 is the default.
pub const MASTERING_PEAKS: [u16; 4] = [600, 1000, 2000, 4000];
/// The shipped composition sizes (v1.2.0 RESOLUTION_PRESETS) as (label,
/// width, height), in menu order. Every size picker offers these, then Custom.
pub const RESOLUTIONS: [(&str, u32, u32); 6] = [
    ("4K UHD · 3840×2160", 3840, 2160),
    ("HD 1080p · 1920×1080", 1920, 1080),
    ("HD 720p · 1280×720", 1280, 720),
    ("Vertical HD · 1080×1920", 1080, 1920),
    ("Portrait 4:5 · 1080×1350", 1080, 1350),
    ("Square · 1080×1080", 1080, 1080),
];

impl Backend {
    /// Live subscription rows. These replace the catalogue's disabled ones by id.
    pub(crate) fn account_rows(&mut self) -> Vec<Value> {
        let mut rows = cloud_rows(&self.native.facts["cloud"]);
        // A switch acts through its native binding lease.
        if let Some(remember) = rows.iter_mut().find(|r| r["id"] == "account.remember")
            && let Ok(fields) = self.fields(&json!(["account.remember"]))
        {
            remember["binding"] = fields["account.remember"].clone();
        }
        // Approved Computers stand before the page's last card, Delete Account.
        let (you, macs): (Vec<_>, Vec<_>) = self.workspace_rows("account").into_iter().partition(|r| r["id"] == "workspaces.you");
        // The person's name is under who they are signed in as.
        let first = usize::from(!rows.is_empty());
        rows.splice(first..first, you);
        let last = rows.iter().position(|r| r["id"] == "account.delete").unwrap_or(rows.len());
        rows.splice(last..last, macs);
        rows.extend(self.workspace_rows("workspaces"));
        rows.extend(self.providers_rows());
        // A Linux desktop without a notification service has none to offer.
        if cfg!(target_os = "macos") || NOTIFICATIONS.load(std::sync::atomic::Ordering::Acquire) == 1 {
            rows.push(notification_row());
        }
        rows.extend(agent_client_rows(&self.native.facts["agentClients"]));
        let on = self.kernel.state().settings.get("agentUserMcpServers")
            == Some(&pm_model::Value::Bool(true));
        rows.push(user_mcp_row(on, &self.native.facts["userMcp"]));
        rows
    }
    /// The app's rows about the account's workspaces, for `section`: a
    /// field or a choice acts through its native binding lease.
    fn workspace_rows(&mut self, section: &str) -> Vec<Value> {
        let rows = self.native.facts["workspaces"]["rows"].as_array().cloned().unwrap_or_default();
        let mut rows: Vec<Value> = rows.into_iter().filter(|r| r["section"] == section).collect();
        for row in &mut rows {
            if !matches!(row["control"].as_str(), Some("text" | "choice" | "switch")) {
                continue;
            }
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            if let Ok(fields) = self.fields(&json!([id])) {
                row["binding"] = fields[&id].clone();
            }
        }
        rows
    }
    /// Settings › Providers: three providers, each for its harness (the
    /// Powermove Account for Aero, OpenAI for Codex, Anthropic for Claude
    /// Code), each row the method, signed in or out with its name (keys
    /// masked), and the action.
    fn providers_rows(&self) -> Vec<Value> {
        let row = |id: &str, group: &str, label: &str| {
            json!({"id":format!("providers.{id}"),"section":"providers","group":group,"label":label,"control":"status"})
        };
        let action = |mut row: Value, action: &str, label: &str, detail: String| {
            row["control"] = json!("action");
            row["action"] = json!(action);
            row["actionLabel"] = json!(label);
            row["detail"] = json!(detail);
            row
        };
        // A runtime's first download: its bar beside Cancel, the line under
        // the title; a failed one says why beside Try Again.
        let downloading = |mut row: Value, status: &pm_agents::account::Status| {
            if let Some(download) = status.download {
                row["progress"] = download.fraction().map_or(Value::Null, |f| json!(f));
            }
            row
        };
        let failed = |status: &pm_agents::account::Status| {
            matches!(
                status.download,
                Some(pm_agents::account::Download::Failed(_))
            )
        };
        // A sign-in waiting on the browser keeps its page one click away.
        let sign_in_page = |mut row: Value, status: &pm_agents::account::Status, open: &str| {
            if status.sign_in_url.is_some() {
                row["secondaryAction"] = json!(open);
                row["secondaryActionLabel"] = json!("Open Sign-In Page");
            }
            // The page may show a code instead of coming back here.
            if status.code.is_some() {
                row["codeAction"] = json!("providers.claude.enter-code");
                row["codeActionLabel"] = json!("Enter Code…");
            }
            row
        };
        let mut rows = self.powermove_provider_rows(&row, &action);
        let accounts = self.native.agent_link.accounts();
        // Signed out, whether the person's own CLI has signed in since.
        if let Some(accounts) = &accounts {
            accounts.recheck_import(Provider::Chatgpt);
            accounts.recheck_import(Provider::Claude);
        }
        // OpenAI: Sign in with ChatGPT (Codex's sign-in) or an API key, in
        // Codex's own Keychain item.
        const OPENAI: &str = "OpenAI (Codex)";
        let openai = accounts.as_ref().map(|a| a.status(Provider::Chatgpt));
        let both = "Used by Codex.";
        match openai.as_ref().map(|s| (s.state, s)) {
            // Both ways in, as Anthropic (Claude Code) has them: Codex holds
            // one sign-in, so the other row says it would replace it.
            Some((State::Connected, status)) => {
                let with_detail = |mut r: Value| {
                    if let Some(detail) = &status.detail {
                        r["detail"] = json!(format!(
                            "{} {detail}",
                            r["detail"].as_str().unwrap_or_default()
                        ));
                    }
                    r
                };
                if status.api_key {
                    rows.push(action(
                        row("openai", OPENAI, "Sign in with ChatGPT"),
                        "providers.openai.sign-in",
                        "Sign In…",
                        format!("Signed out. Signing in replaces the API key. {both}"),
                    ));
                    let mut r = action(
                        row("openai-key", OPENAI, "API key"),
                        "providers.openai.sign-out",
                        if status.shared { "Stop Using" } else { "Remove" },
                        if status.shared {
                            format!("Added in Codex on {HERE}, and shared with it. {both}")
                        } else {
                            format!("Added. {both}")
                        },
                    );
                    // Codex never hands out the key: the sign-in it was
                    // added under stands for it (a new key moves it on).
                    r["target"] = json!(format!("api-key {}", pm_agents::codex_auth::generation()));
                    rows.push(with_detail(r));
                } else {
                    let name = [status.email.clone(), status.plan.clone()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let who = if name.is_empty() { String::new() } else { format!(" as {name}") };
                    let detail = if status.shared {
                        format!("Signed in{who}, shared with Codex on {HERE}. {both}")
                    } else {
                        format!("Signed in{who}. {both}")
                    };
                    // A shared login is let go of, never signed out: that
                    // would sign Codex out on this Mac too.
                    let mut r = action(
                        row("openai", OPENAI, "Sign in with ChatGPT"),
                        "providers.openai.sign-out",
                        if status.shared { "Stop Using" } else { "Sign Out" },
                        detail,
                    );
                    r["target"] = json!(name);
                    rows.push(with_detail(r));
                    rows.push(action(
                        row("openai-key", OPENAI, "API key"),
                        "providers.openai.key",
                        "Add Key…",
                        format!("Not added. Adding one replaces the ChatGPT sign-in. {both}"),
                    ));
                }
            }
            Some((State::Connecting, status)) => rows.push(sign_in_page(
                downloading(
                    action(
                        row("openai", OPENAI, "Sign in with ChatGPT"),
                        "providers.openai.cancel",
                        "Cancel",
                        status.detail.clone().unwrap_or_else(|| "Finish signing in in your browser.".into()),
                    ),
                    status,
                ),
                status,
                "providers.openai.open-sign-in",
            )),
            // A saved sign-in whose Codex is downloading again: its bar and
            // Cancel, the sign-in untouched.
            Some((State::Checking, status)) if status.download.is_some() => rows.push(downloading(
                action(
                    row("openai", OPENAI, "Sign in with ChatGPT"),
                    "providers.openai.cancel",
                    "Cancel",
                    status.detail.clone().unwrap_or_default(),
                ),
                status,
            )),
            Some((State::Checking, _)) => {
                let mut r = row("openai", OPENAI, "OpenAI");
                r["value"] = json!("Checking…");
                rows.push(r);
            }
            _ => {
                // A fault (a saved sign-in whose Codex couldn't come back,
                // say) is no sign-out: it says what happened beside Try Again.
                let fault = openai.as_ref().is_some_and(|s| s.state == State::Unavailable);
                let retry = fault || openai.as_ref().is_some_and(failed);
                let importable = openai.as_ref().is_some_and(|s| s.importable && !fault);
                let detail = openai.and_then(|s| s.detail);
                let detail = match (retry, detail) {
                    (true, Some(d)) => d,
                    (_, None) => format!("Signed out. {both}"),
                    (_, Some(d)) => format!("Signed out. {d}"),
                };
                // The person's own Codex is signed in: one click uses it.
                if importable {
                    rows.push(action(
                        row("openai-import", OPENAI, "Use your existing Codex login"),
                        "providers.openai.import",
                        "Use Login",
                        here!("Codex is signed in on this Mac. Powermove can share its login, so you don’t sign in again.").into(),
                    ));
                }
                rows.push(action(
                    row("openai", OPENAI, "Sign in with ChatGPT"),
                    // A fault asks Codex again (a saved sign-in's runtime
                    // comes back); a sign-in that failed starts again.
                    if fault { "providers.openai.retry" } else { "providers.openai.sign-in" },
                    if retry { "Try Again" } else { "Sign In…" },
                    detail,
                ));
                // A fault can't say whether a key is saved: only Codex can.
                if !fault {
                    rows.push(action(
                        row("openai-key", OPENAI, "API key"),
                        "providers.openai.key",
                        "Add Key…",
                        format!("Not added. {both}"),
                    ));
                }
            }
        }
        if let Some(saved) =
            compatible_connection_row(&self.native.facts["provider"], OPENAI, &row, &action)
        {
            rows.push(saved);
        }
        // Anthropic: Claude Code's own sign-in, or an API key it runs on
        // while signed out.
        const ANTHROPIC: &str = "Anthropic (Claude Code)";
        if let Some(accounts) = &accounts {
            let claude = accounts.status(Provider::Claude);
            let terms = "Used by Claude Code.";
            let who = [claude.email.clone(), claude.plan.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let r = match claude.state {
                State::Connected => {
                    // What didn't finish (Sign In Again, its models) reads
                    // after who is signed in.
                    let detail = claude.detail.as_deref().map_or_else(String::new, |d| format!(" {d}"));
                    let shared = if claude.shared { here!(", shared with Claude Code on this Mac") } else { "" };
                    // A shared login is let go of, never signed out: that
                    // would sign Claude Code out on this Mac too.
                    let mut r = action(
                        row("claude", ANTHROPIC, "Sign in with Claude"),
                        "providers.claude.sign-out",
                        if claude.shared { "Stop Using" } else { "Sign Out" },
                        format!("Signed in as {who}{shared}. {terms}{detail}"),
                    );
                    r["target"] = json!(who);
                    r
                }
                State::Connecting => sign_in_page(
                    downloading(
                        action(
                            row("claude", ANTHROPIC, "Sign in with Claude"),
                            "providers.claude.cancel",
                            "Cancel",
                            claude.detail.clone().unwrap_or_default(),
                        ),
                        &claude,
                    ),
                    &claude,
                    "providers.claude.open-sign-in",
                ),
                State::Disconnected if failed(&claude) => action(
                    row("claude", ANTHROPIC, "Sign in with Claude"),
                    "providers.claude.sign-in",
                    "Try Again",
                    claude.detail.clone().unwrap_or_default(),
                ),
                State::Disconnected => {
                    let detail = claude.detail.as_deref().map_or_else(
                        || format!("Signed out. {terms}"),
                        |d| format!("Signed out. {d}"),
                    );
                    action(
                        row("claude", ANTHROPIC, "Sign in with Claude"),
                        "providers.claude.sign-in",
                        "Sign In…",
                        detail,
                    )
                }
                State::Checking if claude.download.is_some() => downloading(
                    action(
                        row("claude", ANTHROPIC, "Sign in with Claude"),
                        "providers.claude.cancel",
                        "Cancel",
                        claude.detail.clone().unwrap_or_default(),
                    ),
                    &claude,
                ),
                State::Checking => {
                    let mut r = row("claude", ANTHROPIC, "Sign in with Claude");
                    r["value"] = json!("Checking…");
                    r["detail"] = json!(terms);
                    r
                }
                // What went wrong reads under the title (never "signed
                // out": the runtime didn't say so), and Try Again is at hand.
                State::Unavailable => action(
                    row("claude", ANTHROPIC, "Sign in with Claude"),
                    "providers.claude.retry",
                    "Try Again",
                    format!("{} {terms}", claude.detail.clone().unwrap_or_default()).trim().to_owned(),
                ),
            };
            // The person's own Claude Code is signed in: one click uses it.
            if claude.state == State::Disconnected && claude.importable {
                rows.push(action(
                    row("claude-import", ANTHROPIC, "Use your existing Claude Code login"),
                    "providers.claude.import",
                    "Use Login",
                    here!("Claude Code is signed in on this Mac. Powermove can share its login, so you don’t sign in again.").into(),
                ));
            }
            rows.push(r);
            if !cfg!(target_os = "macos") && !accounts.keeps_keys() {
                return rows;
            }
            let key = accounts.anthropic();
            let used = "Used by Claude Code while signed out of Claude.";
            rows.push(match &key.masked {
                Some(masked) => {
                    let detail = match (&key.detail, key.checking) {
                        (_, true) => format!("{masked} · checking its models. {used}"),
                        (Some(problem), _) => format!("{masked} · {problem}"),
                        _ => format!(
                            "{masked} · {} {}. {used}",
                            key.models.len(),
                            if key.models.len() == 1 { "model" } else { "models" }
                        ),
                    };
                    let mut r = action(
                        row("anthropic-key", ANTHROPIC, "API key"),
                        "providers.anthropic.remove",
                        "Remove",
                        detail,
                    );
                    r["target"] = json!(masked);
                    r
                }
                None => action(
                    row("anthropic-key", ANTHROPIC, "API key"),
                    "providers.anthropic.key",
                    "Add Key…",
                    format!("{} {used}", key.detail.as_deref().unwrap_or("Not added.")),
                ),
            });
        }
        rows
    }
    /// The Powermove Account, which Aero runs on (the same account as
    /// Settings › Account): signed in or out, and where Aero stands on it.
    fn powermove_provider_rows(
        &self,
        row: &dyn Fn(&str, &str, &str) -> Value,
        action: &dyn Fn(Value, &str, &str, String) -> Value,
    ) -> Vec<Value> {
        use pm_agents::inference::Standing;
        const GROUP: &str = "Powermove Account (Aero)";
        let cloud = &self.native.facts["cloud"];
        if !cloud.is_object() {
            return vec![];
        }
        if let Some(away) = pm_agents::inference::AWAY {
            let mut r = row("powermove", GROUP, "Powermove Account");
            r["detail"] = json!(away);
            return vec![r];
        }
        let accounts = self.native.agent_link.accounts();
        let standing = accounts.as_ref().map(|a| a.aero());
        let payer = accounts.map(|a| a.aero_payer()).unwrap_or_default();
        let aero = match &standing {
            // The open project's workspace pays, whoever's it is.
            Some(Standing::Ready { billing, .. }) => {
                let payer = payer.team.map_or_else(crate::speech::own, |team| team.name);
                format!("{payer} pays for Aero: {}.", billing.credits_left())
            }
            Some(Standing::Free(_)) => pm_agents::inference::NEEDS_PLAN.into(),
            Some(Standing::Unreachable(why)) => why.clone(),
            _ => "Aero runs on Powermove inference.".into(),
        };
        // Signed in here, but Powermove refused the session (it ended or
        // was revoked): the way back is Sign In, never only Sign Out.
        let rejected = cloud["signedIn"] == true && matches!(standing, Some(Standing::SignedOut));
        let mut r = if rejected {
            let identity = cloud["identity"].as_str().unwrap_or_default();
            let mut r = action(
                row("powermove", GROUP, "Powermove Account"),
                "account.sign-in",
                "Sign In…",
                format!("Your session as {identity} ended. Sign in again to use Aero."),
            );
            r["target"] = json!(identity);
            r
        } else if cloud["signedIn"] == true {
            let identity = cloud["identity"].as_str().unwrap_or_default();
            let mut r = action(
                row("powermove", GROUP, "Powermove Account"),
                "account.sign-out",
                "Sign Out",
                format!("Signed in as {identity}. {aero}"),
            );
            r["target"] = json!(identity);
            r
        } else {
            action(
                row("powermove", GROUP, "Powermove Account"),
                "account.sign-in",
                "Sign In…",
                "Signed out. Aero runs on Powermove inference.".into(),
            )
        };
        r["disabled"] = json!(cloud["busy"] == true);
        let mut rows = vec![r];
        // On Free: the plans are on Settings › Workspaces.
        if cloud["signedIn"] == true && matches!(standing, Some(Standing::Free(_))) {
            rows.push(action(
                row("aero-plan", GROUP, "Aerolite"),
                "settings.show-workspaces",
                "Choose a Plan…",
                "A plan is for a workspace, and everyone in it.".into(),
            ));
        }
        rows
    }
    /// Settings › General › Timeline: hover-to-scrub (View ▸ Skimming), this
    /// Mac's choice, shown with or without a project. Off by default.
    pub(crate) fn timeline_rows(&mut self) -> Vec<Value> {
        let on = self.native.facts["skimming"].as_bool().unwrap_or(false);
        let mut row = json!({"id":"timeline.skimming","section":"general","group":"Playback",
            "label":"Hover to Scrub","control":"switch","value":on,
            "detail":"Show the frame under the pointer as it moves over the timeline. The playhead stays put until you click."});
        if let Ok(fields) = self.fields(&json!(["timeline.skimming"])) {
            row["binding"] = fields["timeline.skimming"].clone();
        }
        vec![row]
    }
    /// Settings › General › Interface: this Mac's choices, shown with or
    /// without a project. Off until turned on.
    pub(crate) fn interface_rows(&mut self) -> Vec<Value> {
        let switches = [
            (EVEN_PANELS, "evenSidePanels", "Split Side Panels Evenly",
                "Panels stacked in a side column share its height equally, so you don’t scroll the column to reach them."),
            (REDUCE_MOTION, "reduceInterfaceMotion", "Reduce Interface Motion",
                "Turn off animations in Powermove’s interface. Your projects and their playback don’t change."),
        ];
        let fields = self.fields(&json!([EVEN_PANELS, REDUCE_MOTION])).ok();
        switches
            .into_iter()
            .map(|(id, fact, label, detail)| {
                let mut row = json!({"id":id,"section":"general","group":"Interface",
                    "label":label,"control":"switch","value":self.native.facts[fact] == true,
                    "detail":detail});
                if let Some(fields) = &fields {
                    row["binding"] = fields[id].clone();
                }
                row
            })
            .collect()
    }
    /// Settings › Media: proxy preferences and storage, from the host's
    /// `mediaSettings` fact (this Mac's, so shown without a project).
    pub(crate) fn media_rows(&mut self) -> Result<Vec<Value>, String> {
        let media = self.native.facts["mediaSettings"].clone();
        if media.is_null() {
            return Ok(vec![]);
        }
        let choices = media["rows"].as_array().cloned().unwrap_or_default();
        // A choice shows its control only with a lease; its change goes to
        // the panel's listener, which writes `media.*` through the host.
        let leases = self.fields(&Value::Array(
            choices.iter().map(|r| r["id"].clone()).collect(),
        ))?;
        // A row may name its own place and control (Settings › General ›
        // Playback's background rendering lives with these settings).
        let mut rows: Vec<Value> = choices
            .iter()
            .map(|r| {
                let or =
                    |key: &str, default: &str| r[key].as_str().map_or(json!(default), |v| json!(v));
                let group = match r["id"].as_str() {
                    Some("media.importToTimeline" | "media.stillDuration" | "media.frameFit") => "Import",
                    Some("media.renderLimit") => "Storage",
                    Some("media.cacheLimit") => "Powermove",
                    _ => "Proxies",
                };
                json!({"id":r["id"],"section":or("section", if r["id"] == "media.cacheLimit" { "storage" } else { "media" }),"group":or("group",group),
                    "label":r["label"],"control":or("control", if r["value"].is_boolean() { "switch" } else { "choice" }),"value":r["value"],
                    "options":r["options"],"detail":r["detail"],
                    "binding":leases[r["id"].as_str().unwrap_or_default()],"disabled":false})
            })
            .collect();
        let used = &media["used"];
        let space = if used.is_null() {
            "Calculating storage…".to_owned()
        } else {
            format!(
                "Proxies: {} · Optimized Media: {} · Renders: {}",
                used["proxies"].as_str().unwrap_or(""),
                used["optimized"].as_str().unwrap_or(""),
                used["renders"].as_str().unwrap_or("")
            )
        };
        rows.extend([
            json!({"id":"media.location","section":"media","group":"Storage","label":"Location",
                "control":"action","action":"media.location","actionLabel":"Change…",
                "detail":media["location"]}),
            json!({"id":"media.used","section":"media","group":"Storage","label":"Space Used",
                "control":"status","detail":space}),
            json!({"id":"media.clear","section":"media","group":"Storage",
                "label":"Generated Media","control":"action","action":"media.clear",
                "actionLabel":"Clear…",
                "detail":"Removes proxies, optimized media and renders the open project doesn’t use. Originals, attached proxies and this project’s media stay."}),
            json!({"id":"media.reveal","section":"media","group":"Storage",
                "label":"Storage Folder","control":"action","action":"media.reveal",
                "actionLabel":here!("Show in Finder")}),
        ]);
        rows.extend(protected_folders_row(&media["folders"]));
        Ok(rows)
    }
    /// Settings › Storage, from the host's `storageSettings` fact (this Mac's
    /// folders, so shown with or without a project).
    pub(crate) fn storage_rows(&self) -> Vec<Value> {
        self.native.facts["storageSettings"]["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }
    pub(crate) fn settings_rows(&mut self) -> Result<Vec<Value>, String> {
        let media = self.media_rows()?;
        let Some(p) = self.published() else {
            return Ok(media);
        };
        let root = p.snapshot.root().ok_or("Project closed")?;
        let comp = pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref())
            .ok_or("Composition closed")?;
        let fields = self.fields(&json!([
            "project.size",
            "project.width",
            "project.height",
            "project.name",
            "project.fps",
            "project.duration",
            "project.colorDepth",
            "project.output",
            "project.masteringPeak"
        ]))?;
        let mut rows = vec![];
        for (id, group, label, control, value, detail) in [
            (
                "project.name",
                "Project",
                "Name",
                "text",
                root.get("name")
                    .map(|n| wire(&n.to_value()))
                    .unwrap_or(json!("")),
                "Shown in the title bar and used for exported file names.",
            ),
            (
                "project.fps",
                "Composition",
                "Frame Rate",
                "number",
                comp.get("fps")
                    .map(|n| wire(&n.to_value()))
                    .unwrap_or(json!(30)),
                "Frames rendered per second of the composition — any rate from 1 to 240.",
            ),
            (
                "project.duration",
                "Composition",
                "Duration",
                "number",
                comp.get("dur")
                    .map(|n| wire(&n.to_value()))
                    .unwrap_or(json!(0.1)),
                "",
            ),
        ] {
            let mut row = json!({"id":id,"section":"project","group":group,"label":label,"control":control,"value":value,"detail":detail,"binding":fields[id],"disabled":false});
            if id == "project.fps" {
                row["min"] = json!(1);
                row["max"] = json!(240);
                row["unit"] = json!("fps");
            }
            if id == "project.duration" {
                row["min"] = json!(0.1);
                row["unit"] = json!("s");
                // As every duration field shows it: two places, none trailing.
                row["precision"] = json!(2);
            }
            rows.push(row);
        }
        // The shipped presets (v1.2.0 RESOLUTION_PRESETS), then Custom with the size.
        let size = |k: &str| {
            comp.get(k)
                .and_then(|n| n.to_value().as_f64())
                .unwrap_or(0.)
                .round()
        };
        let (w, h) = (size("w"), size("h"));
        let preset = RESOLUTIONS
            .iter()
            .find(|(_, pw, ph)| f64::from(*pw) == w && f64::from(*ph) == h)
            .map(|(_, pw, ph)| format!("{pw}x{ph}"));
        let mut options: Vec<Value> = RESOLUTIONS
            .iter()
            .map(|(label, pw, ph)| json!({"v":format!("{pw}x{ph}"),"label":label}))
            .collect();
        options.push(json!({"v":"custom","label":format!("Custom · {w}×{h}")}));
        rows.insert(
            1,
            json!({"id":"project.size","section":"project","group":"Composition",
            "label":"Size","control":"choice","value":preset.unwrap_or_else(|| "custom".into()),
            "options":options,"detail":"Pick a common size, or set your own pixel dimensions.",
            "binding":fields["project.size"],"disabled":false}),
        );
        for (at, (id, label, value)) in [
            ("project.width", "Width", w),
            ("project.height", "Height", h),
        ]
        .into_iter()
        .enumerate()
        {
            rows.insert(
                2 + at,
                json!({"id":id,"section":"project","group":"Composition",
                "label":label,"control":"number","value":value,"min":16,"max":8192,"unit":"px",
                "binding":fields[id],"disabled":false}),
            );
        }
        rows.push(json!({"id":"project.colorDepth","section":"project","group":"Composition",
            // As the renderer reads it (and Powermove 1's normalizeColorDepth):
            // 8 and 32 as written, anything else, absent included, 16.
            "label":"Color Depth","control":"choice","value":match root.get("colorDepth")
                .and_then(|n| n.to_value().as_f64()) {
                Some(d) if d == 8. || d == 32. => json!(d as u32),
                _ => json!(16),
            },
            "options":[{"v":8,"label":"8-bit"},{"v":16,"label":"16-bit"},{"v":32,"label":"32-bit float"}],
            "detail":"Precision per color channel. Applies to every composition in this project.",
            "binding":fields["project.colorDepth"],"disabled":false}));
        let color = root.get("color");
        let output = pm_kernel::model::project_output(root);
        let hdr = output.hdr();
        rows.push(json!({"id":"project.output","section":"project","group":"Color",
            "label":"Output","control":"choice","value":output.id(),
            "options":pm_protocol::color::ProjectOutput::ALL.iter()
                .map(|o| json!({"v":o.id(),"label":o.label()})).collect::<Vec<_>>(),
            "detail":"What this project delivers. HDR keeps PQ and HLG light in the project; SDR tone maps HDR footage to SDR white as it comes in.",
            "binding":fields["project.output"],"disabled":false}));
        rows.push(
            json!({"id":"project.masteringPeak","section":"project","group":"Color",
            "label":"Mastering Peak","control":"choice","value":color
                .and_then(|c| c.get("masteringPeak"))
                .map(|n| wire(&n.to_value())).unwrap_or(json!(1000)),
            "options":MASTERING_PEAKS.iter()
                .map(|p| json!({"v":p,"label":format!("{p} nits")})).collect::<Vec<_>>(),
            "detail":"The brightest light HDR delivery keeps. Brighter sources roll off to it.",
            "binding":fields["project.masteringPeak"],"disabled":!hdr}),
        );
        rows.extend(self.export_default_rows(root, comp)?);
        // Only a project an earlier version kept notes in has this row. What
        // they say stays out of the publication: the app reads it on Show.
        if pm_kernel::memory_metadata::has_notes(root) {
            rows.push(json!({"id":"project.notes","section":"project","group":"Project Notes",
                "label":"Old Notes","control":"action",
                "secondaryAction":"notes.show","secondaryActionLabel":"Show…",
                "action":"notes.delete","actionLabel":"Delete Notes…",
                "detail":"Kept in this project file by an earlier version of Powermove. Save backups and earlier undo history may still contain them after you delete them."}));
        }
        rows.extend(media);
        Ok(rows)
    }
    /// The project's export defaults (main's `readExportDefaults`).
    pub(crate) fn export_defaults(&self, root: &pm_model::Node, fps: f64) -> Value {
        // As main: the project's own, normalized (a project without any reads
        // the defaults); the last export's options never stand in.
        let stored = root
            .get("exportDefaults")
            .map(|n| wire(&n.to_value()))
            .unwrap_or(Value::Null);
        let mut defaults = pm_promedia::export_panel::normalize_defaults(&stored, fps);
        // The frame rate is the composition's unless the person chose one:
        // a stored rate nobody chose is the one the project was created at
        // (v1 never moved it with the composition's).
        if stored[EXPORT_RATE_CHOSEN].as_bool() == Some(true) {
            defaults[EXPORT_RATE_CHOSEN] = json!(true);
        } else {
            defaults["fps"] =
                pm_promedia::export_panel::normalize_defaults(&Value::Null, fps)["fps"].clone();
        }
        defaults
    }
    fn export_default_rows(
        &mut self,
        root: &pm_model::Node,
        comp: &pm_model::Node,
    ) -> Result<Vec<Value>, String> {
        let fps = comp
            .get("fps")
            .and_then(|n| n.to_value().as_f64())
            .unwrap_or(30.);
        let d = self.export_defaults(root, fps);
        use pm_promedia::export_panel::Format;
        let format = d["format"].as_str().unwrap_or("mp4");
        let exported = serde_json::from_value::<Format>(json!(format)).ok();
        // A v1 format this app can't export (rec, web) reads its size and range.
        let reads = |field: &str| {
            exported.map_or(matches!(field, "scale" | "fps" | "range"), |f| {
                f.reads(field)
            })
        };
        let ids: Vec<String> = EXPORT_ROWS
            .iter()
            .map(|(id, ..)| format!("project.{id}"))
            .collect();
        let fields = self.fields(&json!(ids))?;
        let mut rates: Vec<f64> = EXPORT_FRAME_RATES.to_vec();
        let current = d["fps"].as_f64().unwrap_or(fps);
        if !rates.iter().any(|r| (r - current).abs() < 1e-6) {
            rates.push(current);
            rates.sort_by(f64::total_cmp);
        }
        let rate_label = |r: f64| {
            let shown = (r * 1000.).round() / 1000.;
            format!("{shown} fps")
        };
        Ok(EXPORT_ROWS
            .iter()
            .map(|(id, field, label, detail)| {
                let key = format!("project.{id}");
                let (control, options) = match *field {
                    "format" => {
                        let mut options: Vec<Value> = Format::ALL
                            .iter()
                            .map(|f| json!({"v":f,"label":f.label()}))
                            .collect();
                        // A v1 format this app can't export still shows as stored.
                        if exported.is_none() {
                            let label = match format {
                                "rec" => "WebM · Realtime Capture",
                                _ => "Web Animation · Code + Assets (.zip)",
                            };
                            options.push(json!({"v":format,"label":label}));
                        }
                        ("choice", json!(options))
                    }
                    "scale" => ("choice", json!([{"v":0.5,"label":"Half"},{"v":1,"label":"Full"},{"v":2,"label":"2×"}])),
                    "fps" => ("choice", json!(rates.iter().map(|r| json!({"v":r,"label":rate_label(*r)})).collect::<Vec<_>>())),
                    "range" => ("choice", json!([{"v":"work","label":"Work Area"},{"v":"all","label":"Full Composition"}])),
                    "quality" => ("choice", json!([{"v":"draft","label":"Draft · 4 Mbps"},{"v":"high","label":"High · 16 Mbps"},{"v":"max","label":"Max · 40 Mbps"}])),
                    _ => ("switch", Value::Null),
                };
                let mut row = json!({"id":key,"section":"project","group":"Export defaults",
                    "label":label,"control":control,"value":d[*field],"detail":detail,
                    "binding":fields[&key],"disabled":!reads(field)});
                if !options.is_null() {
                    row["options"] = options;
                }
                row
            })
            .collect())
    }
    /// A row button pressed on an older publication still lands when the
    /// latest one offers that row the same action, enabled, on the same
    /// target (the account or provider the person saw): an unrelated fact (an
    /// account check finishing) must not refuse a click, and a press must
    /// never reach a different account. A destructive press from a
    /// publication no longer remembered is refused. Writes keep the strict
    /// revision check.
    fn row_still_offers(&mut self, seen: Option<u64>, action: &Value) -> Result<bool, String> {
        // A Shortcuts row acts on a command, not on what the page showed:
        // it still applies while the command is listed and changeable.
        if action["type"] == "shortcut" {
            let latest = self.settings_snapshot()?;
            return Ok(latest["shortcuts"]["rows"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["id"] == action["id"] && row["fixed"] != true)
            }));
        }
        // On or off is the person's whole choice, not an edit of what the
        // page showed: it stands while the extension is listed. (Turning one
        // off moves the page on at once, as its host unloads it; the next
        // switch was refused as stale.)
        if action["type"].as_str().is_some_and(|kind| kind.starts_with("mod.") || kind.starts_with("tweak.")) {
            return Ok(true);
        }
        if action["type"] == "extension.enabled" {
            let latest = self.settings_snapshot()?;
            return Ok(latest["extensions"]
                .as_array()
                .is_some_and(|all| all.iter().any(|e| e["id"] == action["id"])));
        }
        if action["type"] != "row" {
            return Ok(false);
        }
        // Static catalogue actions (like "Bring Sign-Ins…") aren't re-emitted
        // in `settings_snapshot()["rows"]`, so allow them even after another
        // background fact bumps `settings_sequence`.
        if action["action"] == "account.bring-sign-ins" {
            return Ok(true);
        }
        let mut latest = self.settings_snapshot()?;
        let offered = crate::models::shown_rows(&mut latest)
            .into_iter()
            .find(|row| row["id"] == action["id"])
            .is_some_and(|row| {
                ["action", "secondaryAction", "codeAction"].iter().any(|k| row[*k] == action["action"])
                    && row["disabled"] != true
                    && row["busy"] != true
            });
        let id = action["id"].as_str().unwrap_or_default();
        let target = |revision: u64| {
            self.native
                .settings_targets
                .iter()
                .find(|(r, _)| *r == revision)
                .map(|(_, rows)| rows[id].clone())
        };
        let now = target(self.native.settings_sequence);
        Ok(offered
            && match seen.and_then(target) {
                Some(then) => {
                    let offers = |row: &Value| {
                        ["action", "secondary", "code"].iter().any(|k| row[*k] == action["action"])
                    };
                    offers(&then)
                        && now.is_some_and(|now| offers(&now) && now["target"] == then["target"])
                }
                None => !destructive(action["action"].as_str().unwrap_or_default()),
            })
    }
    /// The command list is supplied separately by the host.
    pub(crate) fn shortcut_rows(&self) -> Vec<Value> {
        let page = &self.native.facts["shortcuts"];
        if page.is_null() {
            return vec![];
        }
        let action = |id: &str, label: &str, button: &str, detail: &str| {
            json!({"id":id,"section":"shortcuts","group":"Keys","label":label,"control":"action",
                "action":id,"actionLabel":button,"detail":detail})
        };
        let mut reset = action(
            "shortcuts.resetAll",
            "Your Changes",
            "Reset All",
            "Remove your custom shortcuts for all commands.",
        );
        reset["disabled"] = json!(page["changed"] != true);
        vec![
            reset,
            action(
                "shortcuts.import",
                "Import Shortcuts",
                "Import…",
                here!("Use keys saved on another Mac, or written by an extension or your agent."),
            ),
            action(
                "shortcuts.export",
                "Export Shortcuts",
                "Export…",
                "Save the keys as a file to share or keep.",
            ),
        ]
    }
    pub(crate) fn settings_action(&mut self, args: &Value) -> Result<NativeCommand, String> {
        self.sync()?;
        let action = &args["action"];
        if args["revision"].as_u64() != Some(self.native.settings_sequence)
            && !self.row_still_offers(args["revision"].as_u64(), action)?
        {
            return Err("Settings changed; retry from the latest publication".into());
        }
        match action["type"].as_str() {
            Some("row")
                if matches!(
                    action["action"].as_str(),
                    Some("shortcuts.resetAll" | "shortcuts.import" | "shortcuts.export")
                ) =>
            {
                let op = &action["action"].as_str().unwrap_or_default()["shortcuts.".len()..];
                self.native
                    .platform
                    .push(("command".into(), json!({"name": "shortcuts", "args": [{"op": op}]})));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write")
                if action["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("media.")) =>
            {
                // The host validates and keeps it; the row shows it at once.
                let id = action["id"].as_str().unwrap_or_default();
                if let Some(rows) = std::sync::Arc::make_mut(&mut self.native.facts)["mediaSettings"]["rows"].as_array_mut()
                    && let Some(row) = rows.iter_mut().find(|r| r["id"] == id)
                {
                    if !row["options"]
                        .as_array()
                        .is_some_and(|o| o.iter().any(|o| o["v"] == action["value"]))
                    {
                        return Err("Invalid setting value".into());
                    }
                    row["value"] = action["value"].clone();
                }
                self.native.platform.push((
                    "media.settings".into(),
                    json!({"write":id,"value":action["value"]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // A workspace's page and Approved Computers: the app asks, signs and
            // calls the cloud. What a row's button is for is what the page
            // showed, never what the panel says.
            Some("row")
                if action["action"]
                    .as_str()
                    .is_some_and(|a| a.starts_with("workspaces.")) =>
            {
                let id = &action["id"];
                let rows = self.native.facts["workspaces"]["rows"].as_array();
                let row = rows.and_then(|rows| rows.iter().find(|r| r["id"] == *id));
                let row = row.filter(|r| r["action"] == action["action"] || r["secondaryAction"] == action["action"]);
                let target = row.ok_or("That isn’t offered any more")?["target"].clone();
                self.native.platform.push((
                    "workspaces.settings".into(),
                    json!({"id": id, "action": action["action"], "target": target}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write")
                if action["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("workspaces.")) =>
            {
                self.native.platform.push((
                    "workspaces.settings".into(),
                    json!({"id": action["id"], "value": action["value"]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row")
                if action["action"]
                    .as_str()
                    .is_some_and(|a| a.starts_with("storage.")) =>
            {
                self.native
                    .platform
                    .push(("storage.settings".into(), json!({"action":action["action"]})));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row")
                if matches!(
                    action["action"].as_str(),
                    Some("media.location" | "media.clear" | "media.reveal" | "media.folders")
                ) =>
            {
                self.native
                    .platform
                    .push(("media.settings".into(), json!({"action":action["action"]})));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row") if matches!(action["action"].as_str(), Some("notes.show" | "notes.delete")) => {
                let p = self.published().ok_or("No open project")?;
                self.native.platform.push((
                    "project.notes".into(),
                    json!({"action":action["action"],"project":p.project,"document":p.snapshot.doc_id}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row")
                if action["action"].as_str().is_some_and(|a| simple_row_command(a).is_some()) =>
            {
                let name = simple_row_command(action["action"].as_str().unwrap_or_default())
                    .unwrap_or_default();
                self.native
                    .platform
                    .push(("command".into(), json!({ "name": name })));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row")
                if action["action"]
                    .as_str()
                    .is_some_and(|a| a.starts_with("agents.")) =>
            {
                let id = action["id"].as_str().unwrap_or_default();
                let client = id.strip_prefix("agents.").unwrap_or_default();
                let name = match action["action"].as_str() {
                    Some("agents.add") => format!("agentClientAdd.{client}"),
                    Some("agents.remove") => format!("agentClientRemove.{client}"),
                    Some("agents.copy") => "agentClientsCopy".into(),
                    _ => return Err("Unknown agent app action".into()),
                };
                if !client.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                    return Err("Unknown agent app".into());
                }
                self.native
                    .platform
                    .push(("command".into(), json!({ "name": name })));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write")
                if matches!(
                    action["id"].as_str(),
                    Some("timeline.skimming" | REDUCE_MOTION | EVEN_PANELS | "account.remember")
                ) =>
            {
                let (label, fact_key, on_cmd, off_cmd) = match action["id"].as_str().unwrap_or_default() {
                    "timeline.skimming" => ("Hover to Scrub", Some("skimming"), "skimmingOn", "skimmingOff"),
                    REDUCE_MOTION => ("Reduce Interface Motion", Some("reduceInterfaceMotion"), "reduceMotionOn", "reduceMotionOff"),
                    EVEN_PANELS => ("Split Side Panels Evenly", Some("evenSidePanels"), "evenSidePanelsOn", "evenSidePanelsOff"),
                    _ => ("Remember Installs", None, "cloudRememberOn", "cloudRememberOff"),
                };
                let on = action["value"]
                    .as_bool()
                    .ok_or_else(|| format!("{label} must be on or off"))?;
                if let Some(key) = fact_key {
                    std::sync::Arc::make_mut(&mut self.native.facts)[key] = json!(on);
                }
                let name = if on { on_cmd } else { off_cmd };
                self.native
                    .platform
                    .push(("command".into(), json!({ "name": name })));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write") if action["id"] == crate::part_organizer::SETTING => {
                let choice = action["value"].as_str()
                    .filter(|value| crate::part_organizer::valid_choice(value))
                    .ok_or("Choose a model for organizing 3D parts")?;
                Ok(NativeCommand::State(pm_kernel::state::StateTransaction {
                    expected_revision: Some(self.kernel.state().revision),
                    ops: vec![pm_kernel::state::StateOp::Setting {
                        key: crate::part_organizer::SETTING.into(),
                        value: Some(pm_model::Value::String(choice.into())),
                    }],
                }))
            }
            Some("write") if action["id"] == "speech.onImport" => {
                let store = crate::speech::store().ok_or("Transcription isn’t available here")?;
                let on = action["value"]
                    .as_bool()
                    .ok_or("Transcribe Speech on Import must be on or off")?;
                store.set_transcribe_on_import(on)?;
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write") if action["id"] == "speech.cloud" => {
                let store = crate::speech::store().ok_or("Transcription isn’t available here")?;
                let on = action["value"]
                    .as_bool()
                    .ok_or("Transcribe in the Cloud must be on or off")?;
                if on && crate::speech::cloud_key().is_none() {
                    return Err("Add your ElevenLabs API key first.".into());
                }
                store.set_cloud(on)?;
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // Cloud | Local: Powermove Cloud or this Mac's models (the person's
            // own key stays on until turned off under Advanced).
            Some("write") if action["id"] == "speech.source" => {
                use pm_transcribe::store::Source;
                let store = crate::speech::store().ok_or("Transcription isn’t available here")?;
                let source = match action["value"].as_str() {
                    Some("cloud") if store.source() == Source::Byo => Source::Byo,
                    Some("cloud") => Source::Powermove,
                    Some("local") => Source::Local,
                    _ => return Err("Choose Cloud or Local.".into()),
                };
                store.set_source(source)?;
                crate::speech::set_note(None);
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write") if action["id"] == "speech.language" => {
                let store = crate::speech::store().ok_or("Transcription isn’t available here")?;
                store.set_language(action["value"].as_str().ok_or("Choose a language.")?)?;
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write") if action["id"] == "theme.mode" => {
                let mode = action["value"]
                    .as_str()
                    .filter(|m| matches!(*m, "system" | "light" | "dark"))
                    .ok_or("Theme mode must be system, light, or dark")?;
                self.native.platform.push((
                    "command".into(),
                    json!({"name": "themeMode", "args": [mode]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("write") => {
                let value = &action["value"];
                let mut patch = CompPatch::default();
                match action["id"].as_str() {
                    Some("project.name") => {
                        patch.name = Some(value.as_str().ok_or("Project name must be text")?.into())
                    }
                    Some("project.size") => {
                        let Some((w, h)) =
                            value
                                .as_str()
                                .and_then(|v| v.split_once('x'))
                                .and_then(|(w, h)| {
                                    Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))
                                })
                        else {
                            // Custom: the Width and Height rows set it.
                            return Err("Choose a size, or set Width and Height".into());
                        };
                        patch.width = Some(number(&json!(w), 16., 8192.)?);
                        patch.height = Some(number(&json!(h), 16., 8192.)?);
                    }
                    Some("project.width") => patch.width = Some(number(value, 16., 8192.)?),
                    Some("project.height") => patch.height = Some(number(value, 16., 8192.)?),
                    Some("project.fps") => patch.fps = Some(number(value, 1., 240.)?),
                    Some("project.duration") => {
                        patch.duration = Some(number(value, 0.1, f64::MAX)?)
                    }
                    Some("project.colorDepth") => {
                        patch.color_depth = Some(
                            value
                                .as_u64()
                                .filter(|n| [8, 16, 32].contains(n))
                                .ok_or("Invalid color depth")? as u32,
                        );
                    }
                    Some("project.output") => {
                        patch.output = Some(
                            value
                                .as_str()
                                .and_then(pm_protocol::color::ProjectOutput::parse)
                                .ok_or("Output must be sdr, pq or hlg")?,
                        );
                    }
                    Some("project.masteringPeak") => {
                        patch.mastering_peak = Some(number(value, 400., 10000.)?);
                    }
                    Some(id)
                        if let Some((_, field, ..)) = EXPORT_ROWS
                            .iter()
                            .find(|(row, ..)| id.strip_prefix("project.") == Some(row)) =>
                    {
                        let p = self.published().ok_or("No open project")?;
                        let root = p.snapshot.root().ok_or("Project closed")?;
                        let fps =
                            pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref())
                                .and_then(|c| c.get("fps"))
                                .and_then(|n| n.to_value().as_f64())
                                .unwrap_or(30.);
                        let mut defaults = self.export_defaults(root, fps);
                        defaults[*field] = value.clone();
                        // Only values a row offers, or a boolean for a switch.
                        let mut checked =
                            pm_promedia::export_panel::normalize_defaults(&defaults, fps);
                        if checked[*field] != *value {
                            return Err("Invalid export setting".into());
                        }
                        // Setting the frame rate here is choosing it; another
                        // row keeps whether it was chosen.
                        if *field == "fps" || defaults[EXPORT_RATE_CHOSEN] == json!(true) {
                            checked[EXPORT_RATE_CHOSEN] = json!(true);
                        }
                        patch.export_defaults = Some(
                            pm_model::json::parse(&checked.to_string())
                                .map_err(|e| format!("{e:?}"))?,
                        );
                    }
                    _ => return Err("Settings service is unavailable for this row".into()),
                }
                let p = self.published().ok_or("No open project")?;
                Ok(NativeCommand::Kernel(
                    Request::new(
                        self.caller,
                        Call::Transact {
                            label: Some("Composition Settings".into()),
                            expected_revision: Some(p.revision()),
                            body: WriteBody::Commands(vec![
                                CompCommand::Set {
                                    patch: Box::new(patch),
                                }
                                .into(),
                            ]),
                        },
                    )
                    .with_document(p.snapshot.doc_id),
                ))
            }
            Some("extensions.retry") => Ok(NativeCommand::Value(self.settings_snapshot()?)),
            Some(kind @ ("tweak.toggle" | "tweak.rename" | "tweak.delete" | "tweak.keep")) => {
                let id = action["id"].as_str().unwrap_or_default();
                if kind != "tweak.keep"
                    && !self.native.facts["interfaceMods"]["tweaks"].as_array()
                        .is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
                {
                    return Err("Unknown interface tweak".into());
                }
                let value = match kind {
                    "tweak.rename" => json!(action["name"].as_str().ok_or("Tweak name")?),
                    "tweak.toggle" | "tweak.keep" => json!(action["enabled"].as_bool().ok_or("Switch value")?),
                    _ => Value::Null,
                };
                self.native.platform.push((
                    "command".into(),
                    json!({"name":"interfaceTweak","args":[kind, id, value]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("mod.toggle") => {
                let id = action["id"].as_str().ok_or("Interface mod id")?;
                if !self.native.facts["interfaceMods"]["mods"]
                    .as_array()
                    .is_some_and(|mods| mods.iter().any(|item| item["id"] == id))
                {
                    return Err("Unknown interface mod".into());
                }
                let enabled = action["enabled"].as_bool().ok_or("Interface mod enabled")?;
                self.native.platform.push((
                    "command".into(),
                    json!({"name": "modToggle", "args": [id, enabled]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // A card in the list of interfaces: chosen (where it is used, when
            // that is said too), renamed or deleted. The app asks for the name
            // and before it deletes.
            Some(kind @ ("mod.use" | "mod.rename" | "mod.delete")) => {
                let id = action["id"].as_str().ok_or("Interface mod id")?;
                let known = |row: &Value| row["id"] == id;
                let listed = self.native.facts["interfaceMods"]["mods"].as_array().is_some_and(|mods| {
                    mods.iter().any(|card| known(card) || card["versions"].as_array().is_some_and(|v| v.iter().any(known)))
                });
                if !listed && !(kind == "mod.use" && id == "standard") {
                    return Err("Unknown interface mod".into());
                }
                let (name, args) = match kind {
                    "mod.use" => ("modUse", json!([id, action["everywhere"]])),
                    "mod.rename" => ("modRename", json!([id])),
                    _ => ("modDelete", json!([id])),
                };
                self.native.platform.push(("command".into(), json!({"name": name, "args": args})));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("mod.everywhere") => {
                let on = action["on"].as_bool().ok_or("Use the interface in all projects, or not")?;
                self.native.platform.push((
                    "command".into(),
                    json!({"name": "modScope", "args": [on]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("speech") => {
                let store = crate::speech::store().ok_or("Transcription isn’t available here")?;
                let id = action["id"].as_str().ok_or("Speech model")?;
                match action["action"].as_str() {
                    Some("download" | "retry") => store.download(id)?,
                    Some("cancel") => store.cancel(id),
                    Some("use") => store.set_active(id)?,
                    // Deleting asks first (S092): the app's alert, then the store.
                    Some("remove") => self
                        .native
                        .platform
                        .push(("command".into(), json!({"name":"speechDelete","args":[id]}))),
                    _ => return Err("Unknown speech model action".into()),
                }
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row") if action["action"] == "notifications.open-settings" => {
                self.native.platform.push((
                    "command".into(),
                    json!({"name": "openNotificationSettings"}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // The Powermove account's sheets, Keychain and registry calls are
            // the app's.
            Some("row")
                if matches!(
                    action["action"].as_str(),
                    Some(
                        "account.sign-in"
                            | "account.sign-out"
                            | "account.picture"
                            | "account.delete"
                    )
                ) =>
            {
                let name = match action["action"].as_str() {
                    Some("account.sign-in") => "cloudSignIn".to_owned(),
                    Some("account.sign-out") => "cloudSignOut".to_owned(),
                    Some("account.picture") => "accountPicture".to_owned(),
                    _ => "cloudDeleteAccount".to_owned(),
                };
                self.native
                    .platform
                    .push(("command".into(), json!({ "name": name })));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // Settings › Shortcuts: the app owns the keymap, its key recording
            // and its file panels.
            Some("shortcut") if matches!(action["op"].as_str(), Some("record" | "reset" | "clear")) => {
                self.native.platform.push((
                    "command".into(),
                    json!({"name": "shortcuts", "args": [action]}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("row")
                if action["action"]
                    .as_str()
                    .is_some_and(|a| a.starts_with("providers.")) =>
            {
                let accounts = self
                    .native
                    .agent_link
                    .accounts()
                    .ok_or("Agent accounts are unavailable")?;
                match action["action"].as_str().unwrap_or_default() {
                    "providers.openai.sign-in" => accounts.connect(Provider::Chatgpt),
                    "providers.openai.sign-out" => accounts.disconnect(Provider::Chatgpt),
                    "providers.claude.sign-in" => accounts.connect(Provider::Claude),
                    "providers.claude.sign-out" => accounts.disconnect(Provider::Claude),
                    // Use the person's own CLI login (they chose it here).
                    "providers.openai.import" => accounts.import(Provider::Chatgpt),
                    "providers.claude.import" => accounts.import(Provider::Claude),
                    // Try Again on a fault asks the runtime again: a saved
                    // sign-in stays saved while its runtime comes back.
                    "providers.openai.retry" => accounts.refresh(Provider::Chatgpt),
                    "providers.claude.retry" => accounts.refresh(Provider::Claude),
                    // Cancel stops the sign-in or download; it signs nobody out.
                    "providers.openai.cancel" => accounts.cancel(Provider::Chatgpt),
                    "providers.claude.cancel" => accounts.cancel(Provider::Claude),
                    "providers.openai.open-sign-in" => accounts.open_sign_in(Provider::Chatgpt)?,
                    "providers.claude.open-sign-in" => accounts.open_sign_in(Provider::Claude)?,
                    // The app's native sheet takes the code.
                    "providers.claude.enter-code" => {
                        self.native.platform.push(("command".into(), json!({"name": "signInCode.claude"})));
                    }
                    "providers.anthropic.remove" => accounts.remove_anthropic_key()?,
                    // The secure field is the app's native sheet.
                    kind @ ("providers.openai.key" | "providers.anthropic.key") => {
                        let which = if kind == "providers.openai.key" { "openai" } else { "anthropic" };
                        self.native.platform.push((
                            "command".into(),
                            json!({"name": format!("providerKey.{which}")}),
                        ));
                    }
                    _ => return Err("Unknown provider action".into()),
                }
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // The window's extension host follows this state and activates or unloads.
            Some("extension.enabled") => {
                let id = action["id"].as_str().ok_or("Extension id")?;
                let enabled = action["enabled"] == true;
                pm_kernel::state::switch_extension(&self.kernel.state(), id, enabled)
                    .map(NativeCommand::State)
                    .ok_or_else(|| "Unknown extension".into())
            }
            Some("extension.reload") => {
                let id = action["id"].as_str().ok_or("Extension id")?;
                let state = self.kernel.state();
                let entry = state.extensions.get(id).ok_or("Unknown extension")?;
                if !entry.installed || !entry.enabled || entry.stopped_this_run()
                    || crate::models::extension_attention(entry.source.get("hostRecord")) != Some("error")
                {
                    return Err("This extension cannot be reloaded here.".into());
                }
                self.native.platform.push((
                    "command".into(),
                    json!({"name": format!("extensionReload.{id}")}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // History (its versions, read by the app when the page opens)
            // and Restore… (the app asks first) are the app's.
            Some("extension.history") => {
                let id = action["id"].as_str().ok_or("Extension id")?;
                if !self.kernel.state().extensions.contains_key(id) {
                    return Err("Unknown extension".into());
                }
                self.native.platform.push((
                    "command".into(),
                    json!({"name": format!("extensionHistory.{id}")}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // Allow… (it waits on the person's OK): the app asks first.
            Some("extension.allow") => {
                let id = action["id"].as_str().ok_or("Extension id")?;
                if !self.kernel.state().extensions.contains_key(id) {
                    return Err("Unknown extension".into());
                }
                self.native.platform.push((
                    "command".into(),
                    json!({"name": format!("extensionAllow.{id}")}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            Some("extension.restore") => {
                let id = action["id"].as_str().ok_or("Extension id")?;
                let version = action["version"]
                    .as_str()
                    .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("Extension version")?;
                if !self.kernel.state().extensions.contains_key(id) {
                    return Err("Unknown extension".into());
                }
                self.native.platform.push((
                    "command".into(),
                    json!({"name": format!("extensionRestore.{version}.{id}")}),
                ));
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // Mods (S105): Show in Finder and Delete… are the app's (Finder,
            // a confirmation, then the archive), for what the row allows.
            Some(kind @ ("extension.finder" | "extension.archive")) => {
                use pm_services::surface_backing::projects::{self, ModAction};
                let id = action["id"].as_str().ok_or("Extension id")?;
                let (action, command) = if kind == "extension.finder" {
                    (ModAction::Reveal, "extensionReveal")
                } else {
                    (ModAction::Archive, "extensionArchive")
                };
                let records = crate::models::mod_records(&self.kernel.state());
                let mut host = PushMod {
                    platform: &mut self.native.platform,
                    command,
                };
                projects::act_on_mod(&mut host, &records, id, action).map_err(|e| e.to_string())?;
                Ok(NativeCommand::Value(self.settings_snapshot()?))
            }
            // Speech actions require their actual services.
            _ => Err("Settings service is unavailable for this action".into()),
        }
    }
}
/// Hands an allowed Mods action to the app as `<command>.<id>`.
struct PushMod<'a> {
    platform: &'a mut Vec<(String, Value)>,
    command: &'static str,
}
impl pm_services::surface_backing::projects::ModsHost for PushMod<'_> {
    fn act(
        &mut self,
        _: u64,
        id: &str,
        _: pm_services::surface_backing::projects::ModAction,
    ) -> pm_services::Result<()> {
        self.platform.push((
            "command".into(),
            json!({"name": format!("{}.{id}", self.command)}),
        ));
        Ok(())
    }
}
/// Settings › Account › Powermove Account, from the app's `cloud` fact
/// Row actions that sign out, disconnect or delete: from an older Settings
/// publication they land only on the target that publication showed.
#[cfg(test)]
pub(crate) fn destructive_for_test(action: &str) -> bool {
    destructive(action)
}
fn destructive(action: &str) -> bool {
    matches!(
        action,
        "account.sign-out"
            | "account.delete"
            | "provider.disconnect"
            | "agents.remove"
            | "notes.delete"
            | "providers.openai.sign-out"
            | "providers.claude.sign-out"
            | "providers.anthropic.remove"
    ) || action.starts_with("storage.delete.")
        || action.starts_with("workspaces.")
}
/// (v1.2.0 SettingsScreen): Sign In… while signed out; the identity with Sign
/// Out, Remember Installs and Delete Account… while signed in.
pub(crate) fn cloud_rows(cloud: &Value) -> Vec<Value> {
    if !cloud.is_object() {
        return Vec::new();
    }
    let busy = cloud["busy"] == true;
    let row = |id: &str, label: &str, control: &str| {
        json!({"id":format!("account.{id}"),"section":"account","group":"Powermove Account",
            "label":label,"control":control,"disabled":busy})
    };
    if cloud["signedIn"] != true {
        let mut sign_in = row("sign-in", "Powermove Account", "action");
        sign_in["action"] = json!("account.sign-in");
        sign_in["actionLabel"] = json!("Sign In…");
        // Powermove refused the session this launch: one quiet notice, in
        // view under the row's title.
        if cloud["sessionEnded"] == true {
            sign_in["detail"] = json!("Your session ended. Sign in again.");
            sign_in["reading"] = json!(true);
        } else {
            sign_in["detail"] = json!("Publish and manage your extensions on the Store.");
        }
        let mut remember = row("remember", "Remember Installs on This Account", "switch");
        remember["value"] = json!(false);
        remember["disabled"] = json!(true);
        return vec![sign_in, remember];
    }
    let identity = cloud["identity"].as_str().unwrap_or_default();
    let email = cloud["email"].as_str().unwrap_or_default();
    let mut account = row("sign-in", identity, "action");
    account["target"] = json!(identity);
    account["action"] = json!("account.sign-out");
    account["actionLabel"] = json!("Sign Out");
    account["secondaryAction"] = json!("account.picture");
    account["secondaryActionLabel"] = json!("Change Picture…");
    if identity != email {
        account["detail"] = json!(email);
    }
    let mut remember = row("remember", "Remember Installs on This Account", "switch");
    remember["value"] = json!(cloud["rememberInstalls"] == true);
    remember["detail"] = json!(
        "Keep a list of the extensions you install from the Store. Turning this off deletes the list."
    );
    let mut delete = row("delete", "Delete Account", "action");
    delete["target"] = json!(identity);
    delete["action"] = json!("account.delete");
    delete["actionLabel"] = json!("Delete Account…");
    delete["detail"] = json!("Your published extensions stay on the Store under your handle.");
    // Deleting the account is the page's last card.
    delete["group"] = json!("Delete Account");
    vec![account, remember, delete]
}
/// Settings › Providers: one quiet "Remove connection" row when a migrated
/// v1 compatible connection (`agent-provider.json`) is present.
pub(crate) fn compatible_connection_row(
    provider: &Value,
    group: &str,
    row: &dyn Fn(&str, &str, &str) -> Value,
    action: &dyn Fn(Value, &str, &str, String) -> Value,
) -> Option<Value> {
    if provider["connected"] != true {
        return None;
    }
    let url = provider["url"].as_str().unwrap_or("");
    let model = provider["model"].as_str().unwrap_or("");
    let detail = match (model.is_empty(), url.is_empty()) {
        (false, false) => format!("{model} · {url}"),
        (false, true) => model.to_owned(),
        (true, false) => url.to_owned(),
        (true, true) => "Saved from an earlier version.".to_owned(),
    };
    let mut out = action(
        row("compatible", group, "Compatible connection"),
        "provider.disconnect",
        "Remove connection",
        detail,
    );
    out["target"] = json!([url, model]);
    Some(out)
}
/// Settings › Agents › Other Agent Apps (main's AgentClientsSettings): one
/// row per agent app on this Mac with Add Powermove / Remove, then Copy Setup
/// for any other app.
pub(crate) fn agent_client_rows(agents: &Value) -> Vec<Value> {
    let Some(clients) = agents["clients"].as_array() else {
        return Vec::new();
    };
    let busy = agents["busy"].as_str();
    let mut rows = Vec::new();
    for client in clients.iter().filter(|c| c["state"] != "not-installed") {
        let id = client["id"].as_str().unwrap_or_default();
        let custom = client["custom"] == true;
        let note = agents["notes"][id].as_str();
        let detail = note
            .map(str::to_owned)
            .unwrap_or_else(|| match client["state"].as_str() {
                Some("unreadable") => {
                    "Its settings can’t be edited automatically. Use Copy Setup below.".into()
                }
                _ if custom => "Powermove is set up in this app.".into(),
                _ => client["detail"].as_str().unwrap_or_default().into(),
            });
        let label = match id {
            "claude-desktop" => "Claude Desktop",
            _ => client["name"].as_str().unwrap_or_default(),
        };
        let mut row = json!({"id":format!("agents.{id}"),"section":"agents","group":"MCP Server (External Agent Apps)",
            "label":label,"detail":detail,"disabled":busy.is_some()});
        if let Some(error) = agents["errors"][id].as_str().filter(|e| !e.is_empty()) {
            row["error"] = json!(error);
        }
        let working = busy == Some(id);
        match (client["state"].as_str(), custom) {
            (Some("connected"), false) => {
                row["control"] = json!("action");
                row["action"] = json!("agents.remove");
                row["actionLabel"] = json!(if working { "Removing…" } else { "Remove" });
            }
            (Some("available"), _) => {
                row["control"] = json!("action");
                row["action"] = json!("agents.add");
                row["actionLabel"] = json!(if working {
                    "Adding…"
                } else {
                    "Add Powermove"
                });
            }
            (Some("connected"), true) => {
                row["control"] = json!("status");
                row["value"] = json!("Added");
            }
            _ => {
                row["control"] = json!("status");
                row["value"] = json!("");
            }
        }
        rows.push(row);
    }
    rows.push(json!({"id":"agents.other","section":"agents","group":"MCP Server (External Agent Apps)",
        "label":"Any Other MCP App","control":"action","action":"agents.copy",
        "actionLabel":if agents["notes"]["other"] == "Copied." { "Copied" } else { "Copy Setup" },
        "detail":"Paste into any app that supports MCP servers, such as Cline, Roo Code or Kiro. It runs on that app’s own plan."}));
    rows
}
/// Settings › Agents › Use My MCP Servers: whether Codex and Claude runs also
/// get the MCP servers set up in those apps (off by default), and how many
/// each lists.
pub(crate) fn user_mcp_row(on: bool, found: &Value) -> Value {
    let from = [("codex", "Codex"), ("claude", "Claude Code")]
        .into_iter()
        .filter_map(|(key, app)| {
            found[key]
                .as_u64()
                .filter(|n| *n > 0)
                .map(|n| format!("{n} from {app}"))
        })
        .collect::<Vec<_>>();
    let found = if !found.is_object() {
        "The MCP servers you set up in Codex and Claude Code".into()
    } else if from.is_empty() {
        "None found in Codex or Claude Code".into()
    } else {
        from.join(", ")
    };
    json!({"id":"agents.user-mcp","section":"agents","group":"Your MCP Servers",
        "label":"Use My MCP Servers","control":"switch","value":on,"profileKey":"agentUserMcpServers",
        "detail":format!("{found}. Agents start them beside Powermove’s tools. One that fails to start is left out until Powermove restarts.")})
}
fn simple_row_command(action: &str) -> Option<&'static str> {
    Some(match action {
        "provider.disconnect" => "providerDisconnect",
        "speech.buy" => "cloudSubscribeOffered",
        "speech.cloud.key" => "providerKey.elevenlabs",
        "speech.cloud.key.remove" => "speechCloudKeyRemove",
        "about.support" => "contactSupport",
        "about.check-updates" => "checkForUpdates",
        "privacy.what-we-collect" => "openTelemetryDocs",
        "workspace.import" => "bringWorkspace",
        "theme.reset" => "themeReset",
        "account.bring-sign-ins" => "bringSignIns",
        _ => return None,
    })
}

fn number(value: &Value, min: f64, max: f64) -> Result<f64, String> {
    value
        .as_f64()
        .filter(|n| n.is_finite() && *n >= min && *n <= max)
        .ok_or("Invalid setting value".into())
}

pub(crate) fn theme_tokens_schema(
    scheme: pm_design::Scheme,
    override_state: Option<&pm_design::ThemeOverride>,
) -> Result<Value, String> {
    let entries = match override_state {
        Some(over) => over
            .schema(scheme, pm_design::Accessibility::default())
            .map_err(|e| e.0)?,
        None => pm_design::Tokens::new(scheme, pm_design::Accessibility::default()).schema(),
    };
    serde_json::to_value(entries).map_err(|e| e.to_string())
}

pub(crate) fn validate_profile(key: &str, value: &Value) -> Result<(), String> {
    if key == "themeOverride" {
        if value.is_null() {
            return Ok(());
        }
        let parsed: pm_design::ThemeOverride = serde_json::from_value(value.clone())
            .map_err(|e| format!("Invalid themeOverride: {e}"))?;
        if let Some(mode) = parsed.mode.as_deref()
            && !matches!(mode, "system" | "light" | "dark")
        {
            return Err("Invalid themeOverride mode".into());
        }
        parsed
            .resolve(pm_design::Scheme::Dark, Default::default())
            .map_err(|e| e.0)?;
        parsed
            .resolve(pm_design::Scheme::Light, Default::default())
            .map_err(|e| e.0)?;
        return Ok(());
    }
    if key == "chromeOverride" {
        if value.is_null() {
            return Ok(());
        }
        let Some(obj) = value.as_object() else {
            return Err("chromeOverride must be a JSON object or null".into());
        };
        if obj
            .get("panelHeaders")
            .or_else(|| obj.get("panel_headers"))
            .and_then(Value::as_object)
            .is_some_and(|m| m.keys().any(|k| k.eq_ignore_ascii_case("settings")))
        {
            return Err("settings panel header is protected".into());
        }
        if obj
            .get("toolbar")
            .and_then(|t| t.get("hidden"))
            .and_then(Value::as_array)
            .is_some_and(|h| {
                h.iter()
                    .filter_map(Value::as_str)
                    .any(|id| id.eq_ignore_ascii_case("settings"))
            })
        {
            return Err("settings toolbar item is protected".into());
        }
        return Ok(());
    }
    let valid = match key {
        "themeMode" => matches!(value.as_str(), Some("system" | "light" | "dark")),
        "openProjectsIn" => matches!(value.as_str(), Some("tabs" | "windows")),
        "previewMemoryMiB" => value
            .as_f64()
            .is_some_and(|n| [0., 128., 256., 512., 1024., 2048.].contains(&n)),
        "autoDownloadCloudMedia"
        | "restoreWindows"
        | "shareUsageData"
        | "autoDownloadUpdates"
        | "agentUserMcpServers" => value.is_boolean(),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err("Invalid profile setting".into())
    }
}

/// Settings › Media › Original Media: guarded folders whose originals the
/// migration couldn't open, with their files; Allow Access asks macOS for the
/// ones it still can. None when every original came across.
fn protected_folders_row(folders: &Value) -> Option<Value> {
    let folders = folders.as_array().filter(|f| !f.is_empty())?;
    let named = |refused: bool| {
        let names: Vec<String> = folders
            .iter()
            .filter(|f| f["refused"].as_bool() == Some(refused))
            .map(|f| {
                let files = f["files"].as_u64().unwrap_or(0);
                let unit = if files == 1 { "file" } else { "files" };
                format!("{} ({files} {unit})", f["name"].as_str().unwrap_or(""))
            })
            .collect();
        match names.as_slice() {
            [] => None,
            [one] => Some(one.clone()),
            [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
        }
    };
    let askable = named(false);
    let refused = named(true);
    let mut detail = Vec::new();
    if let Some(names) = &askable {
        detail.push(format!(
            "Originals in {names} weren’t opened, so they’re offline. {}",
            here!("Allow Access asks macOS once for each folder, then brings them in.", "Allow Access tries each folder again, then brings them in.")
        ));
    }
    if let Some(names) = &refused {
        detail.push(here!(
            format!("macOS refused {names}: allow Powermove in System Settings › Privacy & Security › Files and Folders, then check again."),
            format!("Powermove may not open {names}: change who may, then check again.")
        ));
    }
    // macOS won't ask about a folder it refused again, but access granted in
    // System Settings since is checked again.
    let action = if askable.is_some() {
        "Allow Access…"
    } else {
        "Check Again…"
    };
    Some(
        json!({"id":"media.folders","section":"media","group":"Original Media",
        "label":"Media in Protected Folders","control":"action","action":"media.folders",
        "actionLabel":action,"disabled":false,"detail":detail.join(" ")}),
    )
}
/// The system's answer about agent notifications (S114), as the app last read it.
static NOTIFICATIONS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// The app records the notification center's answer whenever it changes.
pub fn set_notification_status(status: pm_services::surface_backing::authorization::Authorization) {
    use pm_services::surface_backing::authorization::Authorization::*;
    let code = match status {
        NotDetermined => 0,
        Authorized | Provisional => 1,
        Denied => 2,
        _ => 3,
    };
    NOTIFICATIONS.store(code, std::sync::atomic::Ordering::Release);
}
/// Settings › General › Notifications: the outcome, and the way to change it.
fn notification_row() -> Value {
    use pm_services::surface_backing::{authorization::Authorization, copy::notification_detail};
    let code = NOTIFICATIONS.load(std::sync::atomic::Ordering::Acquire);
    let status = match code {
        1 => Authorization::Authorized,
        2 => Authorization::Denied,
        _ => Authorization::NotDetermined,
    };
    let mut row = json!({"id":"notifications.agent","section":"agents","group":"Permissions",
        "label":"Agent Notifications","detail":notification_detail(status)});
    if status == Authorization::Denied {
        row["control"] = json!("action");
        row["action"] = json!("notifications.open-settings");
        row["actionLabel"] = json!(here!("Open System Settings…", "Open Notification Settings…"));
    } else {
        row["control"] = json!("status");
        row["value"] = json!(if code == 1 { "Allowed" } else { "Not Set Up" });
    }
    row
}

#[cfg(test)]
mod protected_folders_tests {
    use super::protected_folders_row;
    use serde_json::json;
    #[test]
    fn the_row_names_each_folder_with_its_files_and_what_macos_still_asks() {
        assert_eq!(protected_folders_row(&json!([])), None);
        let row = protected_folders_row(&json!([
            {"name":"Downloads","files":3,"refused":false},
            {"name":"Desktop","files":1,"refused":false},
            {"name":"Documents","files":2,"refused":true},
        ]))
        .unwrap();
        assert_eq!(row["disabled"], false);
        assert_eq!(row["actionLabel"], "Allow Access…");
        let detail = row["detail"].as_str().unwrap();
        assert!(
            detail.starts_with(
                "Originals in Downloads (3 files) and Desktop (1 file) weren’t opened"
            ),
            "{detail}"
        );
        assert!(
            detail.contains(pm_environment::here!("macOS refused Documents (2 files)", "Powermove may not open Documents (2 files)")),
            "{detail}"
        );
        // Only refused folders: Check Again, for access granted in System
        // Settings since.
        let row =
            protected_folders_row(&json!([{"name":"Desktop","files":1,"refused":true}])).unwrap();
        assert_eq!(row["disabled"], false);
        assert_eq!(row["actionLabel"], "Check Again…");
    }
}
#[cfg(test)]
mod cloud_tests {
    use super::cloud_rows;
    use serde_json::json;

    #[test]
    fn powermove_account_rows_follow_the_session() {
        assert!(cloud_rows(&serde_json::Value::Null).is_empty());
        let ended = cloud_rows(&json!({"revision":2,"signedIn":false,"sessionEnded":true}));
        assert_eq!(ended[0]["detail"], "Your session ended. Sign in again.");
        assert_eq!(ended[0]["reading"], true);
        assert_eq!(ended[0]["actionLabel"], "Sign In…");
        let out = cloud_rows(&json!({"revision":2,"signedIn":false}));
        assert_eq!(out[0]["action"], "account.sign-in");
        assert_eq!(out[0]["actionLabel"], "Sign In…");
        assert_eq!(out[1]["disabled"], true);
        let signed = json!({"revision":3,"signedIn":true,"identity":"@maker",
            "email":"person@example.com","rememberInstalls":true});
        let out = cloud_rows(&signed);
        assert_eq!(out[0]["label"], "@maker");
        assert_eq!(out[0]["detail"], "person@example.com");
        assert_eq!(out[0]["action"], "account.sign-out");
        assert_eq!(out[1]["value"], true);
        assert_eq!(out[1]["disabled"], false);
        assert_eq!(out[2]["action"], "account.delete");
        assert_eq!(out[2]["group"], "Delete Account");
    }
    /// A plan is a workspace's: Settings › Workspaces has it, and nothing of it
    /// is on the account's page.
    #[test]
    fn the_account_has_no_plan() {
        let rows = cloud_rows(&json!({"revision":3,"signedIn":true,"identity":"@maker","email":"person@example.com",
            "billing":{"state":"ready","subscribed":false,"plan":null,
                "plans":[{"id":"aerolite","name":"Aerolite","priceCents":999,"credits":1000}]}}));
        let ids: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["account.sign-in", "account.remember", "account.delete"]);
    }
}
#[cfg(test)]
mod provider_tests {
    use super::compatible_connection_row;
    use serde_json::{Value, json};
    #[test]
    fn migrated_compatible_connection_adds_one_quiet_remove_row() {
        let row = |id: &str, group: &str, label: &str| {
            json!({"id":format!("providers.{id}"),"section":"providers","group":group,"label":label,"control":"status"})
        };
        let action = |mut row: Value, action: &str, label: &str, detail: String| {
            row["control"] = json!("action");
            row["action"] = json!(action);
            row["actionLabel"] = json!(label);
            row["detail"] = json!(detail);
            row
        };
        assert!(
            compatible_connection_row(
                &json!({"revision":1,"connected":false}),
                "OpenAI (Codex)",
                &row,
                &action
            )
            .is_none()
        );
        let out = compatible_connection_row(
            &json!({"revision":2,"connected":true,"url":"http://localhost:11434/v1","model":"llama"}),
            "OpenAI (Codex)",
            &row,
            &action,
        )
        .unwrap();
        assert_eq!(out["id"], "providers.compatible");
        assert_eq!(out["section"], "providers");
        assert_eq!(out["action"], "provider.disconnect");
        assert_eq!(out["actionLabel"], "Remove connection");
        assert_eq!(out["detail"], "llama · http://localhost:11434/v1");
        assert_eq!(out["target"], json!(["http://localhost:11434/v1", "llama"]));
    }
}
#[cfg(test)]
mod agent_client_tests {
    use super::{agent_client_rows, user_mcp_row, validate_profile};
    use serde_json::json;
    #[test]
    fn agent_app_rows_offer_add_remove_and_copy_setup() {
        let rows = agent_client_rows(&json!({"revision":1,"clients":[
            {"id":"cursor","name":"Cursor","detail":"Your Cursor plan.","state":"available","custom":false},
            {"id":"codex","name":"Codex","detail":"","state":"not-installed","custom":false},
            {"id":"claude-desktop","name":"Claude","detail":"","state":"connected","custom":false},
            {"id":"vscode","name":"VS Code","detail":"","state":"connected","custom":true}],
            "notes":{"claude-desktop":"Quit and reopen Claude to use it."}}));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["group"], "MCP Server (External Agent Apps)");
        assert_eq!(rows[0]["actionLabel"], "Add Powermove");
        assert_eq!(rows[1]["label"], "Claude Desktop");
        assert_eq!(rows[1]["action"], "agents.remove");
        assert_eq!(rows[1]["detail"], "Quit and reopen Claude to use it.");
        assert_eq!(rows[2]["value"], "Added");
        assert_eq!(rows[3]["action"], "agents.copy");
    }
    #[test]
    fn your_mcp_servers_row_is_a_profile_switch_naming_what_it_found() {
        let row = user_mcp_row(false, &json!({"codex":3,"claude":1}));
        assert_eq!(row["control"], "switch");
        assert_eq!(row["value"], false);
        assert_eq!(row["profileKey"], "agentUserMcpServers");
        assert!(
            row["detail"]
                .as_str()
                .unwrap()
                .starts_with("3 from Codex, 1 from Claude Code. ")
        );
        let row = user_mcp_row(true, &json!({"codex":0,"claude":2}));
        assert_eq!(row["value"], true);
        assert!(
            row["detail"]
                .as_str()
                .unwrap()
                .starts_with("2 from Claude Code. ")
        );
        let row = user_mcp_row(false, &json!({"codex":0,"claude":0}));
        assert!(
            row["detail"]
                .as_str()
                .unwrap()
                .starts_with("None found in Codex or Claude Code. ")
        );
        assert!(validate_profile("agentUserMcpServers", &json!(true)).is_ok());
        assert!(validate_profile("agentUserMcpServers", &json!("on")).is_err());
    }
    #[test]
    fn agent_app_rows_surface_errors_visibly() {
        let rows = agent_client_rows(&json!({"revision":2,"clients":[
            {"id":"claude-code","name":"Claude Code","detail":"Your Claude plan.","state":"connected","custom":false}],
            "notes":{},
            "errors":{"claude-code":"Claude Code could not change its settings."}}));
        assert_eq!(rows[0]["id"], "agents.claude-code");
        assert_eq!(rows[0]["error"], "Claude Code could not change its settings.");
    }
}

#[cfg(test)]
mod theme_and_chrome_tests {
    use super::{theme_tokens_schema, validate_profile};
    use serde_json::json;

    #[test]
    fn theme_override_and_chrome_override_profiles_validate() {
        assert!(validate_profile("themeOverride", &json!(null)).is_ok());
        assert!(
            validate_profile(
                "themeOverride",
                &json!({
                    "mode": "dark",
                    "darkTokens": { "colors.window": "#1D1D1D", "metrics.gap": 4 }
                })
            )
            .is_ok()
        );
        assert!(
            validate_profile(
                "themeOverride",
                &json!({ "darkTokens": { "colors.unknown": "#FFFFFF" } })
            )
            .is_err()
        );
        assert!(
            validate_profile(
                "chromeOverride",
                &json!({
                    "panel_headers": { "assets": { "title": "Project" } },
                    "toolbar": { "hidden": ["export"] }
                })
            )
            .is_ok()
        );
        assert!(
            validate_profile(
                "chromeOverride",
                &json!({ "toolbar": { "hidden": ["settings"] } })
            )
            .is_err()
        );
        assert!(
            validate_profile(
                "chromeOverride",
                &json!({ "panel_headers": { "settings": { "hidden": true } } })
            )
            .is_err()
        );
    }

    #[test]
    fn theme_tokens_schema_lists_all_patchable_tokens() {
        let schema = theme_tokens_schema(pm_design::Scheme::Dark, None).unwrap();
        let arr = schema.as_array().unwrap();
        assert_eq!(arr.len(), pm_design::Tokens::PATCHABLE.len());
        assert!(arr.iter().any(|e| e["name"] == "colors.window"));
        assert!(arr.iter().any(|e| e["name"] == "colors.accent"));
    }
}
