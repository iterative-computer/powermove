//! Create Project from a Powermove Storyboard, in the new project's Agent
//! panel: a new thread on the storyboard's provider, model and effort whose
//! first turn is the board's card and the request to build the edit, with
//! the brief the card carries (`pm_agents::storyboard`). The choice is
//! checked against the provider's models once they are read, and it runs
//! exactly as made or not at all: one the provider doesn't offer leaves the
//! card and request waiting in the composer, which offers Choose Model….
use crate::{Builtins, LockShared, agent_host, models};
use pm_panel_agentpanel::input::Catalog;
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
    /// Its model (the provider's default when empty) and effort (the
    /// model's own default when empty).
    pub model: String,
    pub effort: String,
}

/// Where a kickoff stands once it is in the Agent panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kickoff {
    /// Sent on the board's provider, model and effort.
    Sent,
    /// Waiting in the composer for the person to connect the provider.
    SignIn,
    /// Waiting in the composer, unsent: why, a sentence for the person.
    Held(String),
}

/// Why the board's `model` and `effort` can't run on `catalog` (the
/// provider's models, read), or none when they can: the model is one the
/// provider lists or one it stands for (none chosen is its default), and
/// the effort is one that model takes (none chosen is the model's own).
pub fn unavailable(catalog: &Catalog, provider: &str, model: &str, effort: &str) -> Option<String> {
    let named = catalog.providers.iter().find(|(p, _)| p == provider).map_or(provider, |(_, label)| label.as_str());
    if !model.is_empty() && catalog.models.is_empty() {
        return Some(format!("{named} hasn’t listed its models, so the storyboard’s model couldn’t be checked. Choose a model to send it."));
    }
    if !catalog.accepts(model) {
        return Some(format!("The storyboard’s model isn’t one {named} offers now. Choose a model to send it."));
    }
    if !effort.is_empty() && !catalog.effort_choices(model).iter().any(|e| e == effort) {
        let resolved = catalog.resolve(model);
        let label = catalog.models.iter().find(|(id, _)| id == resolved).map_or(resolved, |(_, label)| label.as_str());
        return Some(format!("{label} doesn’t offer {} reasoning now. Choose a level to send it.", effort_name(effort)));
    }
    None
}

/// A provider this install doesn't offer, by name.
fn provider_name(provider: pm_agents::Provider) -> &'static str {
    use pm_agents::Provider;
    match provider {
        Provider::Aero => "Aero",
        Provider::Chatgpt => "ChatGPT",
        Provider::Claude => "Claude",
        Provider::Compatible => "The storyboard’s API or local model",
    }
}

/// A reasoning level as the composer names it.
fn effort_name(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".into(),
        other => {
            let mut chars = other.chars();
            chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
        }
    }
}

impl Builtins {
    /// Starts the kickoff in this window's Agent panel: a new thread with
    /// Project access on the board's provider, model and effort, sending the
    /// card and its request at once when that provider is signed in and
    /// offers that model and effort; otherwise both wait in the composer on
    /// that exact choice, never another: signed out, the panel shows how to
    /// connect; a model or effort it doesn't offer, the composer says so
    /// and offers Choose Model…. Send delivers them. Call it off the main
    /// thread (it waits up to 12 s for a window that just opened to finish
    /// reading its sign-ins and the provider's models).
    pub fn send_storyboard_kickoff(&self, kickoff: &StoryboardKickoff) -> Result<Kickoff, String> {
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
        // signed in or not, goes on at once. Signed in, so are the
        // provider's models, which the board's choice is checked against.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        let settling = || {
            link.accounts().is_none() || matches!(link.connection(provider).0, "checking" | "waiting")
        };
        let finding = || {
            link.available(provider)
                && link.accounts().is_some_and(|a| a.finding_models(provider))
        };
        while (settling() || finding()) && std::time::Instant::now() < deadline {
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
        let (effect, outcome) = {
            let mut state = agent.shared();
            let catalog = link.catalog(provider);
            let offered = catalog.providers.iter().any(|(p, _)| p == provider.name());
            let signed_in = offered && link.available(provider);
            let why = if !offered {
                Some(format!(
                    "{} isn’t available in this Powermove. Choose a model to send it.",
                    provider_name(provider)
                ))
            } else if signed_in {
                unavailable(&catalog, provider.name(), &kickoff.model, &kickoff.effort)
            } else {
                None
            };
            // The board's choice exactly as made: set as the person would
            // set it when it runs here, else held as it is (listed or not).
            let (model, effort) = (kickoff.model.clone(), kickoff.effort.clone());
            let exact = signed_in
                && why.is_none()
                && state
                    .panel
                    .set_provider(&thread, provider, model.clone(), catalog.clone())
                    .is_ok()
                && (effort.is_empty()
                    || state.panel.set_model(&thread, model.clone(), effort.clone()).is_ok()
                        && state
                            .panel
                            .session(&thread)
                            .is_ok_and(|s| s.settings.effort == effort));
            let why = match why {
                None if signed_in && !exact => Some(
                    "The storyboard’s model couldn’t be set here. Choose a model to send it."
                        .to_owned(),
                ),
                why => why,
            };
            if !exact {
                state
                    .panel
                    .hold_choice(&thread, provider, model, effort, catalog, why.clone())
                    .map_err(failed)?;
            }
            let admitted = agent_host::admit_send(&state, &thread);
            let mut store =
                models::KernelStore::new(self.broker.kernel.clone(), self.broker.application);
            let outcome = if !exact {
                why.map_or(Kickoff::SignIn, Kickoff::Held)
            } else if let Err(busy) = admitted {
                Kickoff::Held(busy)
            } else {
                Kickoff::Sent
            };
            let effect = if outcome == Kickoff::Sent {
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
            (effect, outcome)
        };
        if let Some(effect) = &effect {
            run_effect(effect)?;
        }
        link.touch();
        // A kickoff left waiting changed the composer outside an action: the
        // panel shows it now, not at its next publication.
        link.publish_now();
        Ok(outcome)
    }
}
