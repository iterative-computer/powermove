//! What the completion gates hold interface work to.
//!
//! Interface (UI) work is done when the real window shows every requested
//! surface — not when the model has listed how it still differs. Two checks
//! enforce that for every provider:
//!
//! - **Unverified**: the run changed the interface after its last
//!   whole-window capture ([`UNVERIFIED`]).
//! - **Shortfall**: the run's own final reply says the window still differs
//!   from the request, or that something "can't" be done, while it changed
//!   the interface ([`shortfall`]). Each listed gap is a task: the model is
//!   sent back with the escape hatches ([`SHORTFALL`]) instead of being
//!   allowed to stop at a list of differences.
//!
//! Aero runs these in its stop hook; Claude Code and Codex get them through
//! host final verification (one review pass per new interface revision,
//! bounded by the host's repair limit).

/// Sent back when the run changed the interface but never captured the
/// whole window afterwards.
pub const UNVERIFIED: &str = "You changed the interface but have not captured the whole window since your last interface change. Capture it now (Aero: look {op:\"window\"}; MCP: capture_panel({panelId:\"window\"})), compare every requested surface, control, label and position against the request, fix what differs, and capture again. A toolbar-only or single-panel capture does not count.";

/// Sent back when the run's reply lists unmet parts of the requested UI.
pub const SHORTFALL: &str = "Your reply lists parts of the requested interface that still differ or that you said can't be done. Do not stop at a list of differences: each one is a task. For every item:\n1. If a native item can't be arranged or hidden the way the request needs, replace the whole surface: hide it (pm.chrome.toolbar.set({visible:false}), pm.chrome.statusBar.set({visible:false}), pm.controls.set(target,{hidden:true})) and mount your own with pm.controls.mount at chrome.topBar, chrome.bottomBar, chrome.leftRail, chrome.rightRail, statusBar.leading/trailing, panelHeader.<id>, panel.<id>, or toolbar.<item> with mode append | prepend | replace (e.g. pm.controls.mount(\"toolbar.tools\", spec, \"append\") puts controls after the tool group).\n2. Wire every control to real behaviour: any command id from pm.ui.read(\"commands\") (tool and timeline commands, \"timeline.toggleSnapping\", \"home\", …); workspace tabs use command \"workspace.activate\" with the option id set to a workspace id or name (create them first with pm.workspace.create); also \"workspace.applyPreset\", \"controls.preset\", \"theme.setMode\".\n3. Timeline: pm.chrome.timeline.set accepts columns (visibility, audio, solo, lock, shy, motionBlur, threeD, parent, blendMode, inOut, duration, label — an unknown name returns an error listing them), showColumnHeaders, clipColors {kind:\"#rrggbb\"} for clip bar fills, timecodeSize for the current-time readout, rowHeight/gutterWidth/clipRadius; pm.timelineUi.set sets zoom (pps) and scroll — fit the comp when the request implies it.\n4. Every built-in panel is source you can change: fork_builtin_extension with id timeline, inspector, viewer, assets, color, easing, export, fxbrowser, layer-effects or agent, edit the fork's files, then publish_extensions — the fork replaces the built-in. Use this for anything a setting doesn't cover (extra columns, readouts, panel behaviour).\n5. If no panel fits, build a new extension panel or slot contribution (pm.extensions.staging → write → pm.extensions.publish).\nThen capture the whole window again and compare. Report an item as impossible only after the replacement path itself failed, quoting the exact error it returned.";

/// Phrases with which a final reply admits the interface is not done.
const ADMISSIONS: &[&str] = &[
    "still differs",
    "still differ ",
    "still different",
    "differs from",
    "differ from the",
    "doesn't match",
    "does not match",
    "don't match",
    "not yet match",
    "didn't take effect",
    "did not take effect",
    "had no effect",
    "has no effect",
    "can't be placed",
    "cannot be placed",
    "can't be hidden",
    "cannot be hidden",
    "can't be moved",
    "cannot be moved",
    "couldn't hide",
    "could not hide",
    "couldn't place",
    "could not place",
    "couldn't get",
    "could not get",
    "wasn't able to",
    "was not able to",
    "unable to",
    "no command can",
    "no command to",
    "no api",
    "no way to",
    "isn't possible",
    "is not possible",
    "not currently possible",
    "not supported",
    "isn't supported",
    "isn't exposed",
    "is not exposed",
    "would do nothing",
    "still shows",
    "still missing",
    "remaining differences",
    "known gaps",
    "limitations:",
    "ask and i'll",
    "ask and i will",
    "alone because",
    "i tried and reverted",
    "tried and reverted",
];

/// The admission in `text`, if the reply says the requested interface is
/// not done. Case-insensitive; typographic apostrophes are normalised.
pub fn shortfall(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
    ADMISSIONS.iter().copied().find(|phrase| lower.contains(phrase))
}

#[cfg(test)]
mod tests {
    use super::shortfall;
    #[test]
    fn a_list_of_differences_is_a_shortfall() {
        let reply = "It still differs from After Effects in three ways:\n• Snapping: it sits before the tools, not after them. Custom buttons can\u{2019}t be placed after the tool group.\n• Project name: it still shows next to Home, so my attempt to hide it didn\u{2019}t take effect.\n• Workspace tabs: No command can switch workspaces, so those tabs would do nothing when clicked.";
        assert_eq!(shortfall(reply), Some("still differs"));
        assert!(shortfall("Custom buttons can't be placed after the tool group.").is_some());
        assert!(shortfall("My attempt to hide it didn\u{2019}t take effect.").is_some());
        assert!(shortfall("No command can switch workspaces.").is_some());
        let ae = "Still different from After Effects:\n\u{2022} Clip bar colours: they follow the layer type, and no theme setting changes them. I tried and reverted.\n\u{2022} Timeline zoom: I left the zoom alone because it\u{2019}s your view; ask and I\u{2019}ll fit it to the comp.";
        assert_eq!(shortfall(ae), Some("still different"));
        assert!(shortfall("I left the zoom alone because it's your view; ask and I'll fit it.").is_some());
    }
    #[test]
    fn a_finished_report_is_not() {
        for reply in [
            "Done. The toolbar now matches After Effects: tools, then snapping, then the workspace tabs. Verified in a full-window capture.",
            "Applied the DaVinci Resolve layout with the page bar at the bottom.",
        ] {
            assert_eq!(shortfall(reply), None, "{reply}");
        }
    }
}
