//! Create Project from a Powermove Storyboard, in the new project's Agent
//! panel: a new thread on the storyboard's provider, model and effort whose
//! first turn is the board's card and the request to build the edit, with
//! the brief the card carries (`pm_agents::storyboard`).
use crate::{Builtins, LockShared, agent_host, models};
use serde_json::Value;

/// The app command a storyboard card runs when opened: `[path]`, the
/// board's file. The app opens the board (or brings its window forward).
pub const OPEN_COMMAND: &str = "storyboard.open";

/// What Create Project hands the new project's Agent panel.
#[derive(Clone, Debug, PartialEq)]
pub struct StoryboardKickoff {
    /// The board's card (`pm_agents::storyboard::card`), carrying the brief.
    pub card: Value,
    /// The request the conversation shows with it (`pm_agents::storyboard::label`).
    pub label: String,
    /// The storyboard's AI: "aero", "chatgpt", "claude" or "compatible".
    pub provider: String,
    /// Its model (the provider's default when empty or not offered here)
    /// and effort (the model's own default when empty).
    pub model: String,
    pub effort: String,
}

impl Builtins {
    /// Starts the kickoff in this window's Agent panel: a new thread with
    /// Project access on the board's provider, model and effort, sending the
    /// card and its request at once when that provider is signed in;
    /// otherwise both wait in the composer, where the panel shows how to
    /// connect, and Send delivers them. Answers whether it was sent. Call it
    /// off the main thread (it waits up to 12 s for a window that just
    /// opened to finish reading its sign-ins).
    pub fn send_storyboard_kickoff(&self, kickoff: &StoryboardKickoff) -> Result<bool, String> {
        use pm_agents::Provider;
        let closed = || "Open the Agent panel to build the edit.".to_owned();
        let failed = |e: pm_panel_agentpanel::Error| format!("{e:?}");
        let provider = match kickoff.provider.as_str() {
            "chatgpt" => Provider::Chatgpt,
            "claude" => Provider::Claude,
            "compatible" => Provider::Compatible,
            _ => Provider::Aero,
        };
        let (agent, link) = {
            let backend = self.backend("agent").map_err(|_| closed())?;
            let backend = backend.shared();
            let agent = backend.native.agent.clone().ok_or_else(closed)?;
            (agent, backend.native.agent_link.clone())
        };
        // Only a sign-in still being read is waited for: a settled answer,
        // signed in or not, goes on at once.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        while (link.accounts().is_none()
            || matches!(link.connection(provider).0, "checking" | "waiting"))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        let run_effect = |effect: &pm_panel_agentpanel::model::Effect| {
            agent_host::run_effect(
                &agent,
                &link,
                &self.broker.kernel,
                self.broker.application,
                effect,
            )
        };
        let now = agent_host::now_ms();
        let thread = {
            let mut state = agent.shared();
            state
                .panel
                .new_thread(&pm_kernel::new_id("agent-thread"), now)
                .map_err(failed)?
        };
        if let Some(effect) = agent
            .shared()
            .panel
            .set_access(&thread, "project")
            .map_err(failed)?
        {
            run_effect(&effect)?;
        }
        let effect = {
            let mut state = agent.shared();
            let catalog = link.catalog(provider);
            if state
                .panel
                .set_provider(&thread, provider, kickoff.model.clone(), catalog.clone())
                .is_err()
            {
                let _ = state
                    .panel
                    .set_provider(&thread, provider, String::new(), catalog);
            }
            if !kickoff.effort.is_empty() {
                let model = state
                    .panel
                    .session(&thread)
                    .ok()
                    .map(|s| s.settings.model.clone());
                if let Some(model) = model {
                    let _ = state
                        .panel
                        .set_model(&thread, model, kickoff.effort.clone());
                }
            }
            let mut store =
                models::KernelStore::new(self.broker.kernel.clone(), self.broker.application);
            let effect =
                if link.available(provider) && agent_host::admit_send(&state, &thread).is_ok() {
                    Some(
                        state
                            .panel
                            .send_message(
                                &thread,
                                &kickoff.label,
                                std::slice::from_ref(&kickoff.card),
                                &pm_kernel::new_id("run"),
                                &pm_kernel::new_id("request"),
                                now,
                            )
                            .map_err(failed)?,
                    )
                } else {
                    state
                        .panel
                        .set_draft_text(&thread, &kickoff.label, now)
                        .map_err(failed)?;
                    state
                        .panel
                        .attach_records(&thread, vec![kickoff.card.clone()], &mut store, now)
                        .map_err(failed)?;
                    None
                };
            state.panel.save(&mut store, now).map_err(failed)?;
            effect
        };
        if let Some(effect) = &effect {
            run_effect(effect)?;
        }
        link.touch();
        // A kickoff left waiting changed the composer outside an action: the
        // panel shows it now, not at its next publication.
        link.publish_now();
        Ok(effect.is_some())
    }
}
