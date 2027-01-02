//! Powermove Staging's corner label, in the editor and on Home: which build
//! this is and what its update is doing. Pressing it opens a menu with the
//! rest: Check for Updates, what is new since the last build, the server's
//! build, who is signed in, and this app's own data. Compiled into staging
//! only (the `staging` feature).
use pm_environment::here;
use crate::{
    alert::{Alert, Button},
    updates,
    v4_native::{Place, menu_at, menu_item},
};
use gpui::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

/// How long an answer to Check for Updates stays in the label.
const ANSWER: Duration = Duration::from_secs(5);
/// Which build ran here last, and the one before it.
const RAN: &str = "app.build";
/// In the profile: it goes to the Trash before the next launch opens it.
const RESET: &str = "reset-requested";
/// The newest changes, written by the packager.
const CHANGES: &str = "changes.json";
const SHOWN_CHANGES: usize = 25;

/// What Sparkle does, as its delegate hears it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Update {
    #[default]
    Quiet,
    Checking,
    UpToDate,
    /// The version that comes.
    Downloading(String),
    Ready(String),
    /// Looking failed, and why.
    Failed(String),
    /// An update was found and didn't get in: which, and why. It stays said
    /// until the next look, or an old build would run on unnoticed.
    Stuck(String, String),
}
/// What `/v1/version` says is deployed.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Server {
    commit: Option<String>,
    build: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Change {
    commit: String,
    titles: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Ran {
    commit: String,
    previous: Option<String>,
}

#[derive(Default)]
struct Staging {
    profile: PathBuf,
    update: Update,
    /// The person asked: they are told that there is nothing, or why not.
    asked: bool,
    /// Counts what the label said, for taking the last answer away again.
    said: usize,
    server: Option<Server>,
    asking_server: bool,
    changes: Vec<String>,
}
impl Global for Staging {}

fn commit() -> &'static str {
    short(env!("PM_BUILD_COMMIT"))
}
fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}
fn build() -> Option<u64> {
    updates::info_string("CFBundleVersion")?.parse().ok()
}
/// "2.1.3 (1234) · a1b2c3d"
fn version() -> String {
    let build = build().map(|build| format!(" ({build})")).unwrap_or_default();
    format!("{}{build} · {}", updates::current_version(), commit())
}

/// Once, with the first editor window.
pub(crate) fn install(profile: PathBuf, cx: &mut App) {
    cx.set_global(Staging { profile: profile.clone(), ..Default::default() });
    let read = cx.background_spawn(async move {
        let kept = updates::storage(&profile).ok();
        let ran = kept.as_ref().and_then(|kept| kept.setting(RAN).ok().flatten());
        let ran = now_running(ran.and_then(|ran| serde_json::from_value(ran).ok()), env!("PM_BUILD_COMMIT"));
        if let (Some(mut kept), Ok(ran)) = (kept, serde_json::to_value(&ran)) {
            let _ = kept.set(RAN, ran);
        }
        let resources = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.parent()?.join("Resources")));
        let changes = resources.and_then(|folder| std::fs::read(folder.join(CHANGES)).ok());
        let changes: Vec<Change> = changes.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        since(&changes, ran.previous.as_deref())
    });
    cx.spawn(async move |cx| {
        let changes = read.await;
        cx.update(|cx| cx.global_mut::<Staging>().changes = changes);
    })
    .detach();
    ask_server(cx);
}
/// What to remember once build `commit` runs.
fn now_running(ran: Option<Ran>, commit: &str) -> Ran {
    match ran {
        Some(ran) if ran.commit == commit => ran,
        ran => Ran { commit: commit.to_owned(), previous: ran.map(|ran| ran.commit) },
    }
}
/// What changed after build `previous`, the newest first; all that is known
/// where that is older, and nothing on the first build here.
fn since(changes: &[Change], previous: Option<&str>) -> Vec<String> {
    let Some(previous) = previous else { return vec![] };
    let same = |change: &&Change| !(change.commit.starts_with(previous) || previous.starts_with(&change.commit));
    changes.iter().take_while(same).flat_map(|change| change.titles.clone()).collect()
}

/// Asks the server which build it is. Its answer needs no database, so an
/// app left open keeps nothing awake there.
fn ask_server(cx: &mut App) {
    let staging = cx.global_mut::<Staging>();
    if std::mem::replace(&mut staging.asking_server, true) {
        return;
    }
    let profile = staging.profile.clone();
    let answer = cx.background_spawn(async move {
        let said = crate::cloud::account_http(&profile).server_version().ok()?;
        serde_json::from_value(said).ok()
    });
    cx.spawn(async move |cx| {
        let server = answer.await;
        cx.update(|cx| {
            let staging = cx.global_mut::<Staging>();
            (staging.server, staging.asking_server) = (server, false);
        });
    })
    .detach();
}

/// What is said once `update` is heard after `was`; `None` leaves it.
fn after(was: &Update, update: Update, asked: bool) -> Option<Update> {
    Some(match (was, update) {
        (Update::Ready(ready), Update::Ready(newer)) if *ready == newer => return None,
        // One that is ready stays ready while Sparkle looks for another.
        (Update::Ready(_), update) if !matches!(update, Update::Ready(_) | Update::Downloading(_)) => return None,
        (Update::Downloading(version), Update::Failed(why)) => Update::Stuck(version.clone(), why),
        // Nobody asked: a look that found nothing says nothing.
        (_, Update::UpToDate | Update::Failed(_)) if !asked => Update::Quiet,
        (_, update) => update,
    })
}
/// Sparkle's delegate heard `update`.
pub(crate) fn heard(update: Update, cx: &mut App) {
    let Some(staging) = cx.try_global::<Staging>() else { return };
    let Some(update) = after(&staging.update, update, staging.asked) else { return };
    let answers = matches!(update, Update::UpToDate | Update::Failed(_));
    if !matches!(update, Update::Checking) {
        ask_server(cx);
    }
    let staging = cx.global_mut::<Staging>();
    staging.asked &= matches!(update, Update::Checking);
    staging.said += 1;
    staging.update = update;
    let said = staging.said;
    cx.refresh_windows();
    if answers {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ANSWER).await;
            cx.update(|cx| {
                if cx.global::<Staging>().said == said {
                    cx.global_mut::<Staging>().update = Update::Quiet;
                    cx.refresh_windows();
                }
            });
        })
        .detach();
    }
}

fn label_text(update: &Update) -> String {
    let says = match update {
        Update::Quiet => version(),
        Update::Checking => "Checking for updates…".into(),
        Update::UpToDate => "Up to date".into(),
        Update::Downloading(version) => format!("Downloading {version}…"),
        Update::Ready(version) => format!("{version} is ready"),
        Update::Failed(_) => "Couldn’t check for updates".into(),
        Update::Stuck(version, _) => format!("Couldn’t install {version}"),
    };
    format!("Staging · {says}")
}
/// The label, in the status bar's own text.
pub(crate) fn label(cx: &App) -> Option<AnyElement> {
    let update = &cx.try_global::<Staging>()?.update;
    let t = pm_shell::tokens();
    let (c, m) = (&t.colors, &t.metrics);
    let (text, color) = (label_text(update), if matches!(update, Update::Ready(_) | Update::Stuck(..)) { c.text } else { c.muted });
    let place = Rc::new(Cell::new(Bounds::default()));
    let (painted, hover) = (place.clone(), c.hover);
    Some(
        div()
            .id("staging-label")
            .accessibility_id("shell.staging")
            .role(Role::Button)
            .aria_label(text.clone())
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .h(px(m.hit))
            .px(px(m.gap))
            .rounded(px(m.control_radius))
            .text_size(px(t.typography.minimum))
            .text_color(rgb(color))
            .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
            .hover_style(move |s| s.bg(rgb(hover)))
            // The server's build is as it is now by the time the menu is open.
            .on_hover(|over, _, cx| {
                if *over {
                    ask_server(cx);
                }
            })
            .on_click(move |_, window, cx| open(place.get(), window, cx))
            .child(text)
            .child(canvas(move |bounds, _, _| painted.set(bounds), |_, _, _, _| {}).absolute().inset_0())
            .into_any_element(),
    )
}

/// The rows of the menu; `do` names what an enabled one does.
fn rows(staging: &Staging, account: Option<&str>, updates: bool) -> Vec<Value> {
    let says = |label: String| json!({"label": label, "disabled": true});
    let does = |label: &str, act: &str| json!({"label": label, "do": act});
    let gap = || json!({"separator": true});
    let mut rows = vec![match &staging.update {
        Update::Ready(version) => json!({"label": format!("Relaunch Now to Get {version}"), "do": "relaunch"}),
        Update::Downloading(version) => says(format!("Downloading {version}…")),
        Update::Checking => says("Checking for Updates…".into()),
        _ if !updates => says("This Build Doesn’t Update Itself".into()),
        _ => does("Check for Updates", "check"),
    }];
    if let Update::Failed(why) | Update::Stuck(_, why) = &staging.update {
        rows.push(says(why.clone()));
    }
    let mut new: Vec<_> = staging.changes.iter().take(SHOWN_CHANGES).map(|title| json!({"label": title})).collect();
    if let Some(more) = staging.changes.len().checked_sub(SHOWN_CHANGES).filter(|more| *more > 0) {
        new.push(says(format!("And {more} More")));
    }
    rows.push(match new.is_empty() {
        true => says("Nothing New Since the Last Build".into()),
        false => json!({"label": "New Since the Last Build", "children": new}),
    });
    rows.extend([
        gap(),
        says(format!("App {}", version())),
        says(server_line(staging.server.as_ref(), build(), commit())),
        says(account.map_or("Signed Out".into(), |who| format!("Signed In as {who}"))),
        gap(),
        does("Copy Info", "copy"),
        does("Open Log Folder", "logs"),
        gap(),
        does("Reset This App’s Data…", "reset"),
    ]);
    rows
}
/// The server's build, and what it means for this app.
fn server_line(server: Option<&Server>, build: Option<u64>, commit: &str) -> String {
    let Some((theirs, server)) = server.and_then(|server| Some((server.commit.as_deref()?, server))) else {
        return "Server Not Reached".into();
    };
    let number = server.build.map(|build| format!("({build}) · ")).unwrap_or_default();
    let against = match (server.build, build) {
        _ if short(theirs) == commit => "same as the app",
        (Some(server), Some(app)) if server > app => "newer than the app, which has an update coming",
        (Some(server), Some(app)) if server < app => "older than the app: what is new may not work yet",
        _ => "another build than the app",
    };
    format!("Server {number}{}, {against}", short(theirs))
}
/// Everything the menu says, for pasting.
fn info(staging: &Staging, account: Option<&str>) -> String {
    let mut lines = vec![
        "Powermove Staging".to_owned(),
        format!("App: {}", version()),
        server_line(staging.server.as_ref(), build(), commit()),
        format!("Update: {}", label_text(&staging.update).trim_start_matches("Staging · ")),
    ];
    if let Update::Failed(why) | Update::Stuck(_, why) = &staging.update {
        lines.push(why.clone());
    }
    lines.push(account.map_or("Signed out".into(), |who| format!("Signed in as {who}")));
    lines.push(format!("Data: {}", staging.profile.display()));
    let system = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersionString();
    lines.push(format!("macOS {system}"));
    if !staging.changes.is_empty() {
        lines.push("New since the last build:".into());
        lines.extend(staging.changes.iter().map(|title| format!("- {title}")));
    }
    lines.join("\n")
}

fn open(place: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let account = signed_in(cx);
    let rows = rows(cx.global::<Staging>(), account.as_deref(), updates::available(cx));
    let ns = pm_shell::os_window(window);
    menu_at(window, &rows.clone(), Place::Above(place), cx, move |chosen, cx| {
        let row = chosen.and_then(|chosen| menu_item(&rows, chosen));
        match row.and_then(|row| row["do"].as_str()) {
            Some("relaunch") => updates::relaunch_now(cx),
            Some("check") => {
                cx.global_mut::<Staging>().asked = true;
                heard(Update::Checking, cx);
                updates::check_quietly(cx);
            }
            Some("copy") => {
                let info = info(cx.global::<Staging>(), signed_in(cx).as_deref());
                cx.write_to_clipboard(ClipboardItem::new_string(info));
            }
            Some("logs") => {
                let logs = cx.global::<Staging>().profile.join("diagnostics");
                let _ = std::fs::create_dir_all(&logs);
                crate::platform::reveal(&logs);
            }
            Some("reset") => {
                if let Some(window) = &ns {
                    reset(window, cx);
                }
            }
            _ => {}
        }
    });
}
fn signed_in(cx: &App) -> Option<String> {
    let fact = crate::cloud::fact(cx);
    let said = |name: &str| fact[name].as_str().filter(|said| !said.is_empty()).map(str::to_owned);
    said("email").or_else(|| said("identity"))
}

fn confirm_alert() -> Alert<bool> {
    Alert::new(
        "Reset Powermove Staging?",
        here!("Its library, settings and extensions on this Mac go to the Trash, and it opens as new. Projects you saved as files, everything in the cloud and your other Powermove stay as they are."),
        vec![Button::new("Reset and Relaunch", true), Button::new("Cancel", false).cancel()],
    )
}
fn reset(window: &pm_shell::OsWindowRef, cx: &mut App) {
    let (answer, profile) = (confirm_alert().sheet(window), cx.global::<Staging>().profile.clone());
    cx.spawn(async move |cx| {
        if answer.recv().await != Ok(Some(true)) || std::fs::write(profile.join(RESET), b"").is_err() {
            return;
        }
        crate::recent_work::relaunch_after_quit(profile, |profile| {
            let _ = std::fs::remove_file(profile.join(RESET));
        });
        cx.update(crate::lifecycle::begin_quit);
    })
    .detach();
}
/// First thing at launch, before anything opens the profile: one that was
/// asked to be reset goes to the Trash.
pub(crate) fn reset_if_asked(profile: &Path) -> anyhow::Result<()> {
    if !profile.join(RESET).is_file() {
        return Ok(());
    }
    let url = objc2_foundation::NSURL::from_file_path(profile);
    let url = url.ok_or_else(|| anyhow::anyhow!("its data has no usable path"))?;
    objc2_foundation::NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| anyhow::anyhow!("Its data couldn’t go to the Trash: {}", error.localizedDescription()))
}

/// The unshared part of the temporary folder: several names in it are fixed,
/// and the other Powermove uses them too.
pub(crate) fn own_temporary_folder() {
    let own = std::env::temp_dir().join(pm_environment::BUNDLE_ID);
    if std::env::temp_dir().ends_with(pm_environment::BUNDLE_ID) || std::fs::create_dir_all(&own).is_err() {
        return;
    }
    // SAFETY: first thing in `main`, before any thread.
    unsafe { std::env::set_var("TMPDIR", own) };
}

#[cfg(test)]
mod tests {
    use super::{Change, SHOWN_CHANGES, Server, Staging, Update, after, info, label_text, now_running, reset_if_asked, rows, server_line, since};
    fn change(commit: &str, titles: &[&str]) -> Change {
        Change { commit: commit.into(), titles: titles.iter().map(|t| (*t).to_owned()).collect() }
    }
    #[test]
    fn what_is_new_is_what_came_after_the_build_before() {
        let changes = [change("ccccccc", &["Three", "Two and a half"]), change("bbbbbbb", &["Two"]), change("aaaaaaa", &["One"])];
        let first = now_running(None, "aaaaaaa111");
        assert_eq!(since(&changes, first.previous.as_deref()), Vec::<String>::new(), "nothing ran here before");
        let second = now_running(Some(first), "ccccccc222");
        assert_eq!(second.previous.as_deref(), Some("aaaaaaa111"));
        assert_eq!(since(&changes, second.previous.as_deref()), ["Three", "Two and a half", "Two"]);
        assert_eq!(now_running(Some(second.clone()), "ccccccc222"), second, "opened again");
        assert_eq!(since(&changes, Some("0000000")).len(), 4, "the build before is older than what is known");
    }
    #[test]
    fn the_servers_build_is_told_in_words() {
        let server = |commit: &str, build| Server { commit: Some(commit.into()), build: Some(build) };
        let line = |s: &Server| server_line(Some(s), Some(40), "a1b2c3d");
        assert_eq!(line(&server("a1b2c3d4e5f6", 40)), "Server (40) · a1b2c3d, same as the app");
        assert!(line(&server("ffffffffff", 41)).ends_with("newer than the app, which has an update coming"));
        assert!(line(&server("ffffffffff", 39)).contains("older than the app"));
        assert_eq!(server_line(None, Some(40), "a1b2c3d"), "Server Not Reached");
    }
    #[test]
    fn the_menu_offers_what_can_be_done_now() {
        let mut staging = Staging::default();
        let first = |s: &Staging, updates| rows(s, None, updates)[0].clone();
        assert_eq!(first(&staging, true)["do"], "check");
        assert_eq!(first(&staging, false)["disabled"], true);
        staging.update = Update::Downloading("2.1.3 (41)".into());
        assert_eq!(first(&staging, true)["label"], "Downloading 2.1.3 (41)…");
        staging.update = Update::Ready("2.1.3 (41)".into());
        assert_eq!(first(&staging, true)["do"], "relaunch");
        staging.changes = (0..30).map(|n| format!("Change {n}")).collect();
        let all = rows(&staging, Some("someone"), true);
        assert_eq!(all[1]["children"].as_array().unwrap().len(), SHOWN_CHANGES + 1);
        assert_eq!(all[1]["children"][SHOWN_CHANGES]["label"], "And 5 More");
        assert!(all.iter().any(|row| row["label"] == "Signed In as someone"));
        assert!(info(&staging, Some("someone")).contains("- Change 29"));
    }
    #[test]
    fn an_update_that_didnt_get_in_is_said_whoever_asked() {
        let (new, why) = ("2.1.3 (41)".to_owned(), "No room".to_owned());
        let stuck = after(&Update::Downloading(new.clone()), Update::Failed(why.clone()), false).unwrap();
        assert_eq!(stuck, Update::Stuck(new.clone(), why.clone()));
        assert_eq!(label_text(&stuck), "Staging · Couldn’t install 2.1.3 (41)");
        let staging = Staging { update: stuck, ..Default::default() };
        assert_eq!(rows(&staging, None, true)[0]["do"], "check", "it can be tried again");
        assert_eq!(rows(&staging, None, true)[1]["label"], "No room");
        // Only looking failed: said to someone who asked, and to nobody else.
        assert_eq!(after(&Update::Checking, Update::Failed(why.clone()), false), Some(Update::Quiet));
        assert_eq!(after(&Update::Checking, Update::Failed(why.clone()), true), Some(Update::Failed(why.clone())));
        // One that is ready stays so.
        assert_eq!(after(&Update::Ready(new.clone()), Update::Failed(why), true), None);
        assert_eq!(after(&Update::Ready(new.clone()), Update::Ready("2.1.3 (42)".into()), false), Some(Update::Ready("2.1.3 (42)".into())));
        assert_eq!(after(&Update::Ready(new.clone()), Update::Ready(new), false), None);
    }
    #[test]
    fn only_a_profile_that_asked_is_reset() {
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("library.json"), b"{}").unwrap();
        reset_if_asked(&profile).unwrap();
        assert!(profile.join("library.json").is_file());
    }
}
