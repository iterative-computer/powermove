//! Create Project from a Powermove Storyboard (the canvas toolbar's Create
//! Project, any number of times; the board never changes). A new, empty
//! project named after the board ("ENT", then "ENT 2") is saved in the
//! library and opens as Home's New Project opens one,
//! keeping a link to the board (`pm_kernel::storyboard_link`) so agents'
//! pm.storyboard calls mean it. Once the project has settled in its window,
//! the Agent panel shows and a new thread on the board's provider, model
//! and effort starts with the board's card and the request to build the
//! edit, carrying the brief (`pm_agents::storyboard`). It runs on exactly
//! that choice or waits in the composer for the person to choose; a board
//! that chose no agent model runs the one the agent setting names.
use crate::session::Controller;
use gpui::{prelude::*, *};
use pm_builtins::storyboard_kickoff::{Kickoff, StoryboardKickoff};
use pm_kernel::session::{SessionSource, ShellCall, ShellReply};
use pm_kernel::storyboard_link::{self, StoryboardLink};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// The storyboard's AI, as its document and its model picker keep it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    /// "aero", "chatgpt" or "claude".
    pub provider: String,
    pub model: String,
    pub effort: String,
}

/// What Create Project starts from.
#[derive(Clone, Debug)]
pub struct FromStoryboard {
    /// The board's file.
    pub path: PathBuf,
    /// The board as its file holds it (the StoryboardStore's current document).
    pub board: serde_json::Value,
    /// The board's AI, which the new project's agent runs on.
    pub model: ModelChoice,
    /// The board as an agent reads it (pm-storyboard's describe); a plain
    /// outline of the JSON when none.
    pub summary: Option<String>,
    /// A PNG of the whole board (the store's view of it), for the card.
    pub picture: Option<Vec<u8>>,
}

/// The new project's id and JSON (the link written in), and its kickoff.
pub(crate) struct Planned {
    pub id: String,
    pub name: String,
    pub project: pm_model::Value,
    pub kickoff: StoryboardKickoff,
}

/// Kickoffs waiting for their project to settle, by project id.
fn waiting() -> &'static Mutex<HashMap<String, StoryboardKickoff>> {
    static WAITING: std::sync::OnceLock<Mutex<HashMap<String, StoryboardKickoff>>> =
        std::sync::OnceLock::new();
    WAITING.get_or_init(Default::default)
}

/// Whether `project` was made from a storyboard and its kickoff hasn't run.
pub(crate) fn waits(project: &str) -> bool {
    waiting().lock().is_ok_and(|w| w.contains_key(project))
}

/// The board's name for a new project, numbered past the names `taken`
/// by the library's projects ("ENT", then "ENT 2").
fn numbered(name: &str, taken: &[String]) -> String {
    let free = |candidate: &str| !taken.iter().any(|t| t.trim() == candidate);
    if free(name) {
        return name.to_owned();
    }
    (2..)
        .map(|n| format!("{name} {n}"))
        .find(|candidate| free(candidate))
        .unwrap()
}

/// Plans the project: a pure step, so it reads only its arguments.
/// `thumbnail` is the card's picture key, made from `request.picture`;
/// `taken` names the library's saved projects.
pub(crate) fn plan(
    request: &FromStoryboard,
    thumbnail: Option<&str>,
    taken: &[String],
) -> Result<Planned, String> {
    let board = &request.board;
    if board["format"] != "powermove.storyboard" {
        return Err("This file isn't a Powermove Storyboard.".into());
    }
    let board_id = board["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("This storyboard has no id. Save it again, then create the project.")?;
    let board_name = pm_agents::storyboard::name(board);
    let name = numbered(&board_name, taken);
    let id = pm_kernel::new_id("P");
    let values = crate::library_surface::form::NewProject {
        name: name.clone(),
        format: crate::project_library::default_format(),
        output: crate::library_surface::form::ProjectOutput::Sdr,
        mastering_peak: 1000,
    };
    let mut project = crate::library_surface::kernel::project_value(&id, &values)
        .map_err(|_| format!("“{name}” can't name a project."))?;
    storyboard_link::write(
        &mut project,
        &StoryboardLink {
            id: board_id.to_owned(),
            path: request.path.clone(),
            name: board_name.clone(),
        },
    );
    let summary = request
        .summary
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| pm_agents::storyboard::outline(board));
    let brief = pm_agents::storyboard::kickoff(&board_name, &request.path, &summary);
    let card = pm_agents::storyboard::card(
        &pm_kernel::new_id("storyboard"),
        board,
        &request.path,
        thumbnail,
        &brief,
    );
    Ok(Planned {
        id,
        name: name.clone(),
        project,
        kickoff: StoryboardKickoff {
            card,
            label: pm_agents::storyboard::label(&board_name),
            provider: request.model.provider.clone(),
            model: request.model.model.clone(),
            effort: request.model.effort.clone(),
        },
    })
}

/// The card's square picture from the board's PNG, in the Agent panel's
/// attachment cache.
fn thumbnail(png: &[u8]) -> Option<String> {
    let image = ::image::load_from_memory(png).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    crate::media_thumbs::capture_thumbnail(png, width, height, image.as_raw())
}

impl Controller {
    /// Create Project from a storyboard. The project opens off the main
    /// thread as Home's New Project opens one (here when this window shows
    /// none, else as its tab); the kickoff waits for it to settle
    /// (`finish_open` sends `storyboardKickoff`).
    pub(crate) fn create_project_from_storyboard(
        &mut self,
        mut request: FromStoryboard,
        cx: &mut Context<Self>,
    ) {
        // A board that chose only its images has no agent model of its own:
        // its agent is the agent setting's, as its bar names it.
        if request.model.model.is_empty() {
            let state = self.kernel.state();
            let setting = state.settings.get("agentProvider").and_then(|v| v.as_str());
            request.model.provider = setting.unwrap_or("aero").to_owned();
            request.model.effort.clear();
        }
        let kernel = self.kernel.clone();
        let opened = cx.background_executor().spawn(async move {
            let key = request.picture.as_deref().and_then(thumbnail);
            let taken: Vec<String> = match kernel.shell(ShellCall::Recent).wait() {
                Some(Ok(ShellReply::Recent(rows))) => rows
                    .iter()
                    .filter(|r| r.get("unsavedNew").and_then(|v| v.as_bool()) != Some(true))
                    .filter_map(|r| r.get("name")?.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            let planned = plan(&request, key.as_deref(), &taken)?;
            let reply = kernel
                .shell(ShellCall::Open {
                    id: planned.id.clone(),
                    source: SessionSource::New(planned.project.clone()),
                    electron_profile: None,
                })
                .wait()
                .ok_or("Powermove is closing.")?
                .map_err(|e| format!("The project couldn't be created: {e:?}"))?;
            let ShellReply::Opened {
                session,
                info,
                decision,
                recovery,
            } = reply
            else {
                return Err("The project couldn't be created.".to_owned());
            };
            // Saved in the library at once, so it stays among the person's
            // projects across quit and relaunch like any saved one.
            let session = match kernel.shell(ShellCall::Save(session)).wait() {
                Some(Ok(ShellReply::Saved { session, .. })) => session,
                Some(Err(e)) => return Err(format!("The project couldn't be saved: {e:?}")),
                _ => return Err("The project couldn't be saved.".to_owned()),
            };
            let reply = ShellReply::Opened {
                session,
                info,
                decision,
                recovery,
            };
            Ok::<_, String>((planned, reply))
        });
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let _ = this.update(cx, |v, cx| match result {
                Ok((planned, reply)) => {
                    if let Ok(mut waiting) = waiting().lock() {
                        waiting.insert(planned.id.clone(), planned.kickoff);
                    }
                    crate::telemetry::project_created();
                    // The project shows: the storyboard's page steps aside
                    // and stays in the strip.
                    v.leave_page(cx);
                    v.adopt_reply(reply, planned.name, None, false, cx);
                }
                Err(message) => {
                    v.message = message;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `storyboardKickoff`: the project this window shows was made from a
    /// storyboard and has settled. Its Agent panel shows and the kickoff
    /// starts there (sent at once when the board's provider is signed in
    /// and offers its model and effort, else waiting in the composer).
    pub(crate) fn start_storyboard_kickoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.session.as_ref().map(|s| s.project.clone()) else {
            return;
        };
        let Some(kickoff) = waiting().lock().ok().and_then(|mut w| w.remove(&project)) else {
            return;
        };
        window.activate();
        // The docked Agent comes forward where it is; only an Agent the
        // workspace doesn't hold opens its popover (a window opened and
        // closed again stalls the main thread for a few hundred ms).
        self.open_agent_from_launcher(window, cx);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        // The panel's backing opens with its window: wait for it off the
        // main thread, then start the thread there (it saves).
        let started = cx.background_executor().spawn(async move {
            let mut result = runtime.send_storyboard_kickoff(&kickoff);
            for _ in 0..50 {
                if result.is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                result = runtime.send_storyboard_kickoff(&kickoff);
            }
            result
        });
        cx.spawn(async move |this, cx| {
            let result = started.await;
            let _ = this.update(cx, |v, cx| {
                v.message = match result {
                    Ok(Kickoff::Sent) => {
                        "Your agent is building the edit from the storyboard".into()
                    }
                    Ok(Kickoff::SignIn) => {
                        "Connect your agent, then send the storyboard in the Agent panel".into()
                    }
                    Ok(Kickoff::Held(why)) => {
                        format!("The storyboard is waiting in the Agent panel. {why}")
                    }
                    Err(_) => {
                        "Could not start the agent. Send the storyboard from the Agent panel."
                            .into()
                    }
                };
                v.drain_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use serde_json::json;

    fn request(board: serde_json::Value) -> FromStoryboard {
        FromStoryboard {
            path: PathBuf::from("/Movies/Powermove/ENT.pmstoryboard"),
            board,
            model: ModelChoice {
                provider: "aero".into(),
                model: "gpt-6.3-astra".into(),
                effort: "high".into(),
            },
            summary: None,
            picture: None,
        }
    }
    fn board() -> serde_json::Value {
        json!({"format": "powermove.storyboard", "version": 1, "id": "Sb4k9QzX", "name": "ENT",
            "elements": [{"id": "a1B2c3D4", "type": "footage", "x": 0, "y": 0, "w": 480, "h": 270,
                "media": {"path": "/Footage/arrival.mov", "duration": 12.48}}],
            "comments": []})
    }

    #[test]
    fn a_project_from_a_storyboard_is_named_after_it_and_links_back() {
        let planned = plan(&request(board()), Some("agent-thumb/0123"), &[]).unwrap();
        assert_eq!(planned.name, "ENT");
        let root = pm_model::Node::from_value(planned.project.clone(), 0);
        let link = storyboard_link::read(&root).unwrap();
        assert_eq!(
            link,
            StoryboardLink {
                id: "Sb4k9QzX".into(),
                path: PathBuf::from("/Movies/Powermove/ENT.pmstoryboard"),
                name: "ENT".into(),
            }
        );
        assert_eq!(
            root.get("name").map(|n| n.to_value()),
            Some(pm_model::Value::from("ENT"))
        );
        let kickoff = planned.kickoff;
        assert_eq!(kickoff.label, "Build the edit from “ENT”.");
        assert_eq!(
            (
                kickoff.provider.as_str(),
                kickoff.model.as_str(),
                kickoff.effort.as_str()
            ),
            ("aero", "gpt-6.3-astra", "high")
        );
        assert!(pm_agents::storyboard::is_card(&kickoff.card));
        assert_eq!(kickoff.card["caption"], "1 clip");
        assert_eq!(kickoff.card["thumbnail"], "agent-thumb/0123");
        let brief = pm_agents::storyboard::brief_of(std::slice::from_ref(&kickoff.card)).unwrap();
        assert!(
            brief.contains("Footage a1B2c3D4: /Footage/arrival.mov (12.48 s)"),
            "{brief}"
        );
    }

    #[test]
    fn only_a_storyboard_with_an_id_makes_a_project() {
        let wrong = plan(
            &request(json!({"format": "something.else", "id": "x"})),
            None,
            &[],
        )
        .err();
        assert_eq!(
            wrong.as_deref(),
            Some("This file isn't a Powermove Storyboard.")
        );
        let unsaved = plan(
            &request(json!({"format": "powermove.storyboard", "name": "ENT"})),
            None,
            &[],
        )
        .err();
        assert!(unsaved.is_some_and(|e| e.starts_with("This storyboard has no id.")));
    }

    #[test]
    fn a_second_project_from_the_board_is_numbered_and_still_links_to_it() {
        let taken = ["ENT".to_owned(), "Stills".to_owned()];
        let planned = plan(&request(board()), None, &taken).unwrap();
        assert_eq!(planned.name, "ENT 2");
        let root = pm_model::Node::from_value(planned.project.clone(), 0);
        assert_eq!(
            root.get("name").map(|n| n.to_value()),
            Some(pm_model::Value::from("ENT 2"))
        );
        assert_eq!(storyboard_link::read(&root).unwrap().name, "ENT");
        assert_eq!(planned.kickoff.label, "Build the edit from “ENT”.");
        let third = ["ENT".to_owned(), "ENT 2".to_owned()];
        assert_eq!(plan(&request(board()), None, &third).unwrap().name, "ENT 3");
    }
}
