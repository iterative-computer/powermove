//! What a command does while the client's video is looked at: it is about that
//! video, it is about the window and goes on as ever, or it would change the
//! edit, which nobody sees now. The last kind does nothing and says why, and
//! so does every command this doesn't know: a new one that edits is refused
//! before anybody thinks of it here. The kernel stands behind this
//! ([`pm_kernel::Looks`]) for what isn't a command.
use super::{Controller, film::seconds, go, is_on, leave, play};
use crate::{action_toast::ToastView, shuttle::Press};
use gpui::{AppContext as _, Context, Window};
use pm_engine_service::transport::ShuttleKey;
use pm_protocol::{clock::TransportCommand, common::PlaybackRate};
use pm_shell::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Plays the video, or goes somewhere in it.
    Film,
    /// The window's, the app's or the account's, or how large the picture is.
    Passes,
    /// Would change the edit, what is selected in it, or how it is seen.
    Edits,
    /// Leaves whatever somebody is in the middle of: here the open comment.
    Leaves,
}
/// Goes somewhere in the old timeline, or shows more or less of it.
const TIMELINE: [&str; 8] = [
    "timeline.zoomIn", "timeline.zoomOut", "timeline.fit", "prevVisibleEvent", "nextVisibleEvent", "prevEdge", "nextEdge", "gotoWorkIn",
];
const FILM: [&str; 16] = [
    "fitView", "play", "prevFrame", "nextFrame", "stepFrames", "gotoStart", "gotoEnd", "gotoWorkOut", "shuttleBackward", "shuttleStop",
    "shuttleForward", "shuttleRelease", "viewer.spaceUp", "transport.play", "transport.pause", "transport.seek",
];
const VIEW: [&str; 9] =
    ["fit", "fitComp", "fitComposition", "viewer.fit", "zoomIn", "zoomOut", "actualSize", "viewer.zoom", "viewer.zoom200"];
const PASSES: [&str; 78] = [
    // Windows, tabs, panels.
    "newWindow", "newTab", "nextTab", "previousTab", "mergeAllWindows", "moveTabToNewWindow", "closeTab", "closeWindow", "closeProject",
    "quit", "hide", "hideOthers", "maximizePanel", "restorePanel", "toggleSidebar", "toggleInspector", "panelLibrary", "palette",
    "persistSession", "bringWorkspace", "interface.reconcile", "look", "look.choose", "look.reset", "theme.setMode", "controls.preset",
    "modScope", "modUse", "modRename", "modDelete", "modToggle", "v4.platform", "pointerReleased", "blurField", "fieldMenu",
    // Another project, or another place in the app.
    "newProject", "open", "openRecent", "home", "projects", "leaveHome", "store", "settings", "accountSettings", "approvedMacs",
    "workspaceSettings", "transcriptionSettings", "keyboardShortcuts", "shortcuts", "shortcuts.recorded",
    // Who works on it, and what was sent.
    "sync", "share",
    // The app.
    "bringSignIns", "migrationReport", "welcomeIntro", "contactSupport", "errorLog", "openTelemetryDocs", "openNotificationSettings",
    "checkForUpdates", "whatsNew", "backgroundTasks", "accountPicture", "speechCloudKeyRemove", "reduceMotionOn", "reduceMotionOff",
    "evenSidePanelsOn", "evenSidePanelsOff", "skimmingOn", "skimmingOff", "toggleSkimming", "toggleAudioSkimming", "help", "services", "agent", "revealProject",
    "renameProject", "newExtension",
];
const PASSES_ALL: [&str; 33] = [
    "agent.", "agentPick:", "agentPickDelete:", "agentClient", "dismissAgentPicker:", "dismissFontPicker:", "dismissPartPicker:", "cloud",
    "provider", "signInCode.", "extension", "ext.menu", "sync.", "panel:", "panels:", "panel.", "layout:", "layout.", "workspace:",
    "workspace.", "dock", "shell", "showPage:", "closePage:", "openRecentProject:", "review", "changed:", "generatedPick:", "settings.",
    "home.", "store.", "updates.", "appearance",
];
pub(super) fn kind(name: &str) -> Kind {
    match name {
        // It takes back what an agent did.
        "agent.undoTurn" => Kind::Edits,
        "deselect" | "cancel" | "vector.escape" => Kind::Leaves,
        name if FILM.contains(&name) || TIMELINE.contains(&name) => Kind::Film,
        name if VIEW.contains(&name) || PASSES.contains(&name) || PASSES_ALL.iter().any(|all| name.starts_with(all)) => Kind::Passes,
        _ => Kind::Edits,
    }
}

/// Whether the command was seen to here; `None` leaves it to the window.
pub(crate) fn gate(v: &mut Controller, cmd: &Command, window: &mut Window, cx: &mut Context<Controller>) -> Option<bool> {
    if !is_on(v) || v.home_visible {
        return None;
    }
    let name = cmd.name.as_str();
    if v.flip.commanded {
        // An agent goes on in the edit, which isn't seen or heard now.
        let shows = VIEW.contains(&name) || matches!(name, "play" | "transport.play" | "shuttleBackward" | "shuttleForward");
        return shows.then_some(true);
    }
    match kind(name) {
        Kind::Passes => None,
        Kind::Leaves => {
            v.close_client_note(cx);
            Some(true)
        }
        Kind::Film => Some(film(v, cmd, window, cx)),
        // The key may do more than one thing, and another of them is for here.
        Kind::Edits if cmd.token.is_some_and(|key| v.host.borrow().offers_later(key, |name| matches!(kind(name), Kind::Film | Kind::Passes))) => {
            Some(false)
        }
        Kind::Edits => {
            // What is typed or read somewhere isn't the edit.
            let field = name.starts_with("context") && v.host.borrow().system(name);
            let copies = matches!(name, "copyLayers" | "contextCopy");
            let agent = v.builtins.views.get("agent").filter(|_| copies && !field).cloned();
            if !field && !agent.is_some_and(|view| view.update(cx, |view, cx| view.copy_selection(window, cx))) {
                told(v, cx);
            }
            Some(true)
        }
    }
}
fn film(v: &mut Controller, cmd: &Command, window: &Window, cx: &mut Context<Controller>) -> bool {
    let Some(on) = &v.flip.on else { return false };
    let Some(frames) = on.frames else { return true };
    let (at, plays) = (on.frame, on.plays);
    let step = |by: i64| u32::try_from((i64::from(at) + by).max(0)).unwrap_or(u32::MAX);
    match cmd.name.as_str() {
        // The Project panel's own Space, as ever.
        "play" if cmd.token.is_some() && v.builtins.views.get("assets").is_some_and(|view| view.read(cx).focused_takes_keys(window)) => {
            return false;
        }
        "play" => play(v, if plays { PlaybackRate::STOPPED } else { PlaybackRate::NORMAL }, cx),
        "transport.play" => play(v, PlaybackRate::NORMAL, cx),
        "transport.pause" => play(v, PlaybackRate::STOPPED, cx),
        "transport.seek" => match cmd.args.first().and_then(|at| at.as_f64()) {
            Some(to) => go(v, frames.at_seconds(to), cx),
            None => return false,
        },
        "prevFrame" => go(v, step(-1), cx),
        "nextFrame" => go(v, step(1), cx),
        "stepFrames" => go(v, step(cmd.args.first().and_then(|by| by.as_i64()).unwrap_or(1)), cx),
        "gotoStart" => go(v, 0, cx),
        "gotoEnd" => go(v, frames.count - 1, cx),
        name if name.starts_with("shuttle") => return shuttle(v, cmd, cx),
        "viewer.spaceUp" => {}
        name => {
            let name = if name == "fitView" {
                v.view.place(None, [0., 0.]);
                v.write_view(None, cx);
                "timeline.fit"
            } else {
                name
            };
            if let Some(edit) = &v.flip.edit {
                let (timeline, name) = (edit.timeline.clone(), name.to_owned());
                let time = seconds(frames.begins(at));
                // It asks this controller for the time.
                cx.defer(move |cx| timeline.update(cx, |t, cx| t.command(&name, time, None, false, cx)));
            }
        }
    }
    true
}
/// J, K and L as the edit has them: held ones too.
fn shuttle(v: &mut Controller, cmd: &Command, cx: &mut Context<Controller>) -> bool {
    let Some(key) = crate::shuttle::key(&cmd.name, &cmd.args) else { return false };
    let (Some(on), Some(screen)) = (&mut v.flip.on, &v.flip.screen) else { return true };
    let (Some(frames), viewer) = (on.frames, screen.viewer.clone()) else { return true };
    if cmd.name == "shuttleRelease" {
        if on.shuttle.release(key).is_some() {
            play(v, PlaybackRate::STOPPED, cx);
        }
        return true;
    }
    let from_pause = cmd.token.is_none() || cmd.args.first().and_then(|at| at.as_bool()) == Some(true);
    let handled = match on.shuttle.press(key) {
        Press::Speeds if key == ShuttleKey::K => {
            let played = on.plays;
            if played {
                play(v, PlaybackRate::STOPPED, cx);
            }
            played || from_pause
        }
        Press::Speeds => {
            // Forward from its last frame it begins again.
            if !on.plays && from_pause && key == ShuttleKey::L && on.frame + 1 >= frames.count {
                on.frame = 0;
                let _ = viewer.scrub(frames.begins(0));
            }
            let acted = viewer.shuttle(key, from_pause).unwrap_or(false);
            on.plays |= acted;
            super::changed(v, cx);
            acted
        }
        Press::Send(TransportCommand::Step { frames: by }) => {
            let to = i64::from(on.frame) + i64::from(by);
            go(v, u32::try_from(to.max(0)).unwrap_or(0), cx);
            true
        }
        Press::Send(TransportCommand::Play { rate }) => {
            play(v, rate, cx);
            true
        }
        Press::Send(_) | Press::Held => true,
    };
    if handled
        && let Some(token) = cmd.token
        && v.host.borrow().on_release(token, "shuttleRelease", vec![cmd.name.clone().into()])
        && let Some(on) = &mut v.flip.on
    {
        on.shuttle.hold(key);
    }
    handled
}

/// Something would have changed the edit: this is what the client saw, and
/// there is the way back. Said once for each turn.
pub(crate) fn told(v: &mut Controller, cx: &mut Context<Controller>) {
    let Some(on) = v.flip.on.as_mut().filter(|on| !on.said) else { return };
    on.said = true;
    let client = &on.review.client;
    let message = format!("This is what {} saw", if client.chars().count() > 40 { "your client" } else { client });
    say(v, message, cx);
}
/// Says it over the window's foot, with the way back.
pub(super) fn say(v: &mut Controller, message: String, cx: &mut Context<Controller>) {
    crate::v4_native::announce(&v.host.borrow().window, &message);
    let back = cx.entity().downgrade();
    v.action_toast = Some(cx.new(|cx| ToastView::with_action(message, "Go to Mine", move |cx| drop(back.update(cx, |v, cx| leave(v, cx))), cx)));
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Every command there is a key, a menu row, a palette row or an agent's
    /// name for.
    fn all() -> BTreeSet<String> {
        let mut names: BTreeSet<String> = pm_shell::keyboard::shipped().into_iter().map(|binding| binding.command).collect();
        for (_, items) in pm_shell::menu::menus() {
            names.extend(items.into_iter().filter(|item| item.role.is_none()).map(|item| item.command));
        }
        names.extend(pm_shell::menu::extras().into_iter().map(|(_, item)| item.command));
        names.extend(crate::agent_commands::AGENT.iter().map(|command| command.0.to_owned()));
        names.retain(|name| !name.is_empty());
        names
    }
    #[test]
    fn what_edits_is_refused_and_what_is_let_through_is_known() {
        let all = all();
        for name in FILM.iter().chain(&TIMELINE).chain(&VIEW) {
            assert!(!PASSES.contains(name), "{name} is two things");
        }
        for name in [
            "undo", "redo", "cut", "paste", "pasteLayers", "duplicate", "delete", "rippleDelete", "split", "nudge", "selectAll", "newText", "newSolid",
            "save", "saveAs", "import", "importMedia", "export", "agent.undoTurn", "transport.loop", "marker", "groupLayers", "precompose",
        ] {
            assert_eq!(kind(name), Kind::Edits, "{name}");
        }
        assert_eq!(kind("a command of tomorrow"), Kind::Edits);
        for name in ["play", "nextFrame", "shuttleForward", "gotoStart"] {
            assert!(all.contains(name) && kind(name) == Kind::Film, "{name}");
        }
    }
}
