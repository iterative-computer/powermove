//! Settings › Workspaces › Review Links: every link of a workspace, what can
//! be done to one, and what is said where someone goes and theirs end.
use super::{
    form::Form,
    person::At,
    settings::{For, bytes, button, confirm, doing, row, said},
};
#[cfg(target_os = "macos")]
use super::share_sheet::small;
use crate::{dialogs::sheet_layout::native::Sheet, review::links};
use gpui::{App, ClipboardItem};
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, MainThreadOnly};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSPopUpButton;
#[cfg(target_os = "macos")]
use objc2_foundation::{NSRect, NSString};
use pm_cloud_client::{
    Cloud, Error,
    wire::{
        Time, Uuid,
        reviews::{Review, ReviewChange, ReviewRow, ReviewState},
    },
};
use pm_design::Tokens;
use serde_json::{Value, json};

const GROUP: &str = "Review Links";
/// Links shown before Show More.
const LINES: usize = 12;

/// Those of a workspace that the person may know of, the last sent first. A
/// cloud that refuses to say has none.
pub(super) fn read(cloud: &Cloud, workspace: &Uuid) -> Result<Vec<ReviewRow>, Error> {
    let mut all = match cloud.workspace_reviews(workspace) {
        Err(Error::Refused(_)) => vec![],
        answer => answer?,
    };
    all.sort_by_key(|link| std::cmp::Reverse(link.sent_at.unwrap_or(link.created_at).0));
    Ok(all)
}
/// `stop`: when the links of a plan that has none any more stop.
pub(super) fn rows(all: &[ReviewRow], stop: Option<Time>, more: bool, day: &dyn Fn(Time) -> String) -> Vec<Value> {
    let shown = if more { all.len() } else { LINES.min(all.len()) };
    let mut rows: Vec<Value> = all[..shown].iter().map(|link| line(link, stop, day)).collect();
    if shown < all.len() {
        rows.push(button(row("more-links", GROUP, "Earlier Links", "action"), "more-links", "Show More", Value::Null));
    }
    rows
}
fn line(link: &ReviewRow, stop: Option<Time>, day: &dyn Fn(Time) -> String) -> Value {
    let mut parts = vec![link.title.clone()];
    parts.extend(link.project_name.clone().filter(|name| *name != link.title));
    let by = link.by.as_ref().filter(|_| !link.mine).map(|who| format!(" by {}", who.name)).unwrap_or_default();
    match link.sent_at {
        Some(at) => {
            let videos = if link.videos == 1 { "1 video".to_owned() } else { format!("{} videos", link.videos) };
            // Nothing while the first is on its way, or once they left.
            parts.push(if link.bytes == 0 { videos } else { format!("{videos}, {}", bytes(link.bytes)) });
            parts.push(format!("Sent {}{by}", day(at)));
        }
        None => parts.push(format!("Made {}{by}, nothing sent yet", day(link.created_at))),
    }
    let mut one = said(row(&format!("link.{}", link.id), GROUP, &link.client, "status"), parts.join(" · "));
    one["wraps"] = json!(true);
    let state = match (link.state, stop) {
        (ReviewState::On, _) => None,
        (ReviewState::Off, _) => Some("Off".to_owned()),
        (ReviewState::Ended, _) => Some("Ended".into()),
        (ReviewState::Suspended, _) => Some("Suspended".into()),
        (ReviewState::Lapsed, Some(at)) => Some(format!("Stops {}", day(at))),
        (ReviewState::Lapsed, None) => Some("Not in Plan".into()),
    };
    if let Some(state) = state {
        one["value"] = json!(state);
    }
    match link.state {
        // It stays whole for whoever looks into it.
        ReviewState::Suspended => one,
        _ if reads(link) => button(one, "link", "Manage…", link.id.as_str()),
        _ => button(one, "end-link", "End Link…", link.id.as_str()),
    }
}
/// Whether the person reads the link and sends to it, or only owns the
/// workspace: one of a project nobody shared is its maker's alone.
fn reads(link: &ReviewRow) -> bool {
    link.mine || link.project_name.is_some()
}

// ── One link ────────────────────────────────────────────────────────────────

/// What the sheet's controls say.
#[derive(Clone, Debug, PartialEq)]
struct Set {
    on: bool,
    download: bool,
    comments: bool,
    password: bool,
    /// The new password; empty leaves the one there is.
    typed: String,
    /// Which of [`ends`].
    ends: usize,
}
/// A choice of when the link ends, and what it changes, if anything.
type End = (String, Option<Option<Time>>);
fn ends(now: Option<Time>, today: Time, day: &dyn Fn(Time) -> String) -> Vec<End> {
    let in_days = |n: i64| Some(Some(Time(today.0 + n * 24 * 60 * 60 * 1000)));
    let there = now.map(|at| (if at.0 > today.0 { day(at) } else { format!("Ended {}", day(at)) }, None));
    let never = ("Never".to_owned(), now.map(|_| None));
    let later = [("In a Week", 7), ("In a Month", 30), ("In 3 Months", 90)];
    there.into_iter().chain([never]).chain(later.map(|(name, days)| (name.to_owned(), in_days(days)))).collect()
}
impl Set {
    fn of(link: &Review) -> Self {
        Self {
            on: link.state != ReviewState::Off,
            download: link.download,
            comments: link.comments,
            password: link.password,
            typed: String::new(),
            ends: 0,
        }
    }
    fn read(form: &Form) -> Self {
        let sheet = &form.open;
        Self {
            on: sheet.on("on"),
            download: sheet.on("download"),
            comments: sheet.on("comments"),
            password: sheet.on("protected"),
            typed: sheet.text("password"),
            ends: sheet.popup("ends").unwrap_or_default(),
        }
    }
    /// Whether the cloud takes the password.
    fn whole(&self, link: &Review) -> bool {
        let kept = link.password && self.typed.is_empty();
        !self.password || kept || (4..=200).contains(&self.typed.encode_utf16().count())
    }
    /// What is different from the link as it was.
    fn change(&self, link: &Review, ends: &[End]) -> ReviewChange {
        let was = Self::of(link);
        ReviewChange {
            on: (self.on != was.on).then_some(self.on),
            download: (self.download != was.download).then_some(self.download),
            comments: (self.comments != was.comments).then_some(self.comments),
            password: match self.password {
                true => (!self.typed.is_empty()).then(|| Some(self.typed.clone())),
                false => was.password.then_some(None),
            },
            ends_at: ends.get(self.ends).and_then(|(_, to)| *to).map(|at| at.and_then(|at| json!(at).as_str().map(str::to_owned))),
            ..ReviewChange::default()
        }
    }
}
#[cfg(target_os = "macos")]
fn sheet(link: &Review, ends: &[End], tokens: &Tokens) -> Sheet {
    let mtm = MainThreadMarker::new().expect("sheets are made on the main thread");
    let (set, muted) = (Set::of(link), tokens.colors.muted);
    let mut sheet = Sheet::new(&format!("Review Link for {}", link.client), tokens, false, mtm);
    sheet.line(&link.title, tokens.typography.body.into(), tokens.colors.secondary);
    if link.url.is_some() {
        sheet.control("copy", "Link", small("Copy", mtm).into_super());
    }
    let note = |sheet: &mut Sheet, text: &str| _ = sheet.note(text, "", muted);
    sheet.toggle("on", "Link Is On", set.on, true);
    note(&mut sheet, "While it’s off, nobody can open it. Its comments stay.");
    sheet.toggle("download", "Allow Download", set.download, true);
    sheet.toggle("comments", "Allow New Comments", set.comments, true);
    sheet.toggle("protected", "Ask for a Password", set.password, true);
    sheet.text("password", "Password", "", false, true);
    if let Some(field) = sheet.fields.get("password") {
        let says = if link.password { "Unchanged" } else { "At least 4 characters" };
        field.setPlaceholderString(Some(&NSString::from_str(says)));
    }
    sheet.show_row("password", set.password);
    let choice = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, false);
    for (name, _) in ends {
        choice.addItemWithTitle(&NSString::from_str(name));
    }
    sheet.control("ends", "Link Ends", choice.into_super().into_super());
    sheet.button("end", "End Link…", true, false, false);
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("apply", "Save", true, true, false);
    sheet.footer(&["cancel", "apply"], ["end"]);
    sheet
}
/// Manage… on a link: as it is now, whatever the page said.
pub(super) fn manage(who: For, link: ReviewRow, at: At, cx: &mut App) {
    doing(who.step(), cx, move |cloud| cloud.review(&link.id), move |link, cx| {
        cx.defer(move |cx| show(who, link, at, cx));
    });
}
#[cfg(target_os = "macos")]
fn show(who: For, link: Review, at: At, cx: &mut App) {
    let ends = ends(link.ends_at, Time(pm_kernel::locks::now_ms() as i64), &super::day);
    let parts = (sheet(&link, &ends, &at.tokens), Default::default());
    let (window, tokens) = (at.window.clone(), at.tokens.clone());
    Form::present(parts, &window, None, &tokens, cx, move |form, action, cx| match action {
        "copy" => {
            if let Some(url) = &link.url {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                form.said("Copied.");
            }
        }
        "protected" => {
            let (sheet, asked) = (&form.open.sheet, form.open.on("protected"));
            sheet.show_row("password", asked);
            if let Some(field) = sheet.fields.get("password").filter(|_| asked) {
                sheet.window.makeFirstResponder(Some(field));
            }
            form.open.enable("apply", Set::read(form).whole(&link));
        }
        "changed:password" => form.open.enable("apply", Set::read(form).whole(&link)),
        "apply" => {
            let set = Set::read(form);
            if !set.whole(&link) {
                return;
            }
            let (id, change) = (link.id.clone(), set.change(&link, &ends));
            if change == ReviewChange::default() {
                return form.close();
            }
            form.wait("apply");
            let form = form.clone();
            super::run(cx, move |cloud| cloud.change_review(&id, &change), move |answer, cx| match answer {
                Ok(link) => {
                    form.close();
                    if links::review(&link.id, cx).is_some() {
                        links::put(link, cx);
                    }
                    super::settings::refresh(cx);
                }
                Err(error) => form.failed("apply", &super::why(&error)),
            });
        }
        "end" => {
            form.close();
            end(who.clone(), link.id.clone(), &link.client, &at.window, cx);
        }
        _ => {}
    });
}
#[cfg(not(target_os = "macos"))]
fn show(_: For, _: Review, _: At, _: &mut App) {}
/// End Link…, which there is no way back from.
pub(super) fn end(who: For, link: Uuid, client: &str, window: &pm_shell::OsWindowRef, cx: &mut App) {
    confirm(
        window,
        format!("End the review link for {client}?"),
        "Its address stops working for good, and its videos and comments are deleted.",
        "End Link",
        cx,
        move |cx| {
            let ended = [link.to_string()].into();
            doing(who, cx, move |cloud| cloud.end_review(&link), move |(), cx| {
                links::heard(&ended, cx);
            })
        },
    )
}

// ── Whose links end ─────────────────────────────────────────────────────────

/// How many end when `user` isn't in the workspace any more: theirs, of
/// projects nobody shared.
pub(super) fn only_theirs(all: &[ReviewRow], user: &str) -> usize {
    let theirs = |link: &&ReviewRow| link.project_name.is_none() && link.by.as_ref().is_some_and(|by| by.id == user);
    all.iter().filter(theirs).filter(|link| link.state != ReviewState::Suspended).count()
}
/// Asks how many of `user`’s links end with their place in `workspace`, for
/// what `then` asks them or an owner.
pub(super) fn before_going(who: &For, workspace: &Uuid, user: String, cx: &mut App, then: impl FnOnce(usize, &mut App) + 'static) {
    let workspace = workspace.clone();
    let count = move |cloud: &Cloud| Ok(read(cloud, &workspace).map_or(0, |all| only_theirs(&all, &user)));
    doing(who.step(), cx, count, move |links, cx| cx.defer(move |cx| then(links, cx)));
}
/// What is said of `links` that end, to go before the rest or after it; empty
/// for none. `of`: “ of projects only you have”.
pub(super) fn that_end(links: usize, of: &str) -> String {
    match links {
        0 => String::new(),
        1 => format!("1 review link{of} ends, and its comments are deleted."),
        n => format!("{n} review links{of} end, and their comments are deleted."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::{fake::{Fake, ME, OWN, STUDIO, id}, fake_links::STORIES};
    use std::sync::Arc;

    fn all(story: &str) -> Vec<ReviewRow> {
        let fake = Fake::studio();
        fake.links(story);
        read(&Cloud::new(Arc::new(fake)), &Uuid::new(&id(STUDIO)).unwrap()).unwrap()
    }
    fn shown(story: &str, stop: Option<Time>, more: bool) -> Vec<Value> {
        rows(&all(story), stop, more, &|at| format!("day {}", at.0 / 86_400_000))
    }
    fn link(change: impl FnOnce(&mut Value)) -> Review {
        let mut one = json!({
            "id": id(1), "workspaceId": id(OWN), "documentId": "P1", "projectId": null, "comp": "main", "client": "Alder",
            "title": "In the Garden", "state": "on", "url": "https://review.example/a", "password": false, "endsAt": null,
            "download": false, "comments": true, "by": null, "createdAt": "2026-12-20T09:00:00.000Z", "may": "send",
            "videos": [], "notes": {"open": 0, "all": 0},
        });
        change(&mut one);
        serde_json::from_value(one).unwrap()
    }
    #[test]
    fn a_workspace_without_links_says_nothing_of_them() {
        assert!(shown("none", None, false).is_empty());
    }
    #[test]
    fn a_link_says_who_it_is_for_and_what_was_sent() {
        let one = &shown("one", None, false)[0];
        assert_eq!((&one["label"], &one["actionLabel"]), (&json!("Alder"), &json!("Manage…")));
        let detail = one["detail"].as_str().unwrap();
        assert!(detail.starts_with("In the Garden · Spring Campaign · 2 videos, 96 MB · Sent day "), "{detail}");
        assert!(one["value"].is_null(), "that it is on goes without saying");
    }
    #[test]
    fn every_state_is_said_and_only_what_can_be_done_is_offered() {
        let of = |stop| -> Vec<_> {
            (shown("states", stop, false).iter())
                .map(|one| (one["value"].as_str().unwrap_or("").to_owned(), one["actionLabel"].as_str().unwrap_or("").to_owned()))
                .collect()
        };
        let said = |value: &str, action: &str| (value.to_owned(), action.to_owned());
        let rest = |lapsed: &str| vec![
            said("", "Manage…"), said("Off", "Manage…"), said("Ended", "Manage…"), said("Suspended", ""),
            said(lapsed, "Manage…"), said("", "End Link…"), said("Off", "End Link…"), said("", "Manage…"),
        ];
        assert_eq!(of(None), rest("Not in Plan"));
        assert_eq!(of(Some(Time(86_400_000))), rest("Stops day 1"));
    }
    #[test]
    fn the_last_sent_come_first_and_the_rest_on_request() {
        let few = shown("forty", None, false);
        assert_eq!((few.len(), &few[LINES]["action"]), (LINES + 1, &json!("workspaces.more-links")));
        assert_eq!(shown("forty", None, true).len(), 40);
        let sent: Vec<_> = all("forty").iter().map(|link| link.sent_at.unwrap().0).collect();
        assert!(sent.is_sorted_by(|a, b| a >= b));
    }
    #[test]
    fn a_link_whose_only_video_was_cancelled_is_one_like_any_other() {
        let all = shown("states", None, false);
        let one = all.iter().find(|one| one["detail"].as_str().unwrap().contains("nothing sent yet")).unwrap();
        assert!(one["detail"].as_str().unwrap().starts_with("In the Garden · Made day "));
        assert!(one["value"].is_null() && one["error"].is_null());
        assert_eq!(one["actionLabel"], json!("Manage…"));
    }
    #[test]
    fn stories_have_no_row_twice() {
        for story in STORIES {
            let mut ids: Vec<_> = shown(story, None, true).iter().map(|one| one["id"].to_string()).collect();
            let all = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), all, "{story}");
        }
    }
    #[test]
    fn saving_sends_only_what_changed() {
        let (today, day) = (Time(1_800_000_000_000), |_: Time| "Jan 14".to_owned());
        let plain = link(|_| {});
        let ends_of = |link: &Review| ends(link.ends_at, today, &day);
        let same = Set::of(&plain);
        assert_eq!(same.change(&plain, &ends_of(&plain)), ReviewChange::default());
        let set = Set { on: false, password: true, typed: "elm tree".into(), ends: 1, ..same.clone() };
        let change = set.change(&plain, &ends_of(&plain));
        assert_eq!((change.on, change.password, change.download, change.comments), (Some(false), Some(Some("elm tree".into())), None, None));
        assert_eq!(change.ends_at, Some(Some("2027-01-22T08:00:00.000Z".into())));
        // With a password and a date there already.
        let kept = link(|one| (one["password"], one["endsAt"], one["state"]) = (json!(true), json!("2027-02-01T09:00:00.000Z"), json!("off")));
        let named: Vec<_> = ends_of(&kept).into_iter().map(|(name, _)| name).collect();
        assert_eq!(named, ["Jan 14", "Never", "In a Week", "In a Month", "In 3 Months"]);
        let same = Set::of(&kept);
        assert_eq!(same.change(&kept, &ends_of(&kept)), ReviewChange::default());
        let off = Set { on: true, password: false, ends: 1, ..same }.change(&kept, &ends_of(&kept));
        assert_eq!((off.on, off.password, off.ends_at), (Some(true), Some(None), Some(None)));
    }
    #[test]
    fn a_password_is_kept_or_long_enough() {
        let whole = |had: bool, on: bool, typed: &str| {
            let link = link(|one| one["password"] = json!(had));
            Set { password: on, typed: typed.into(), ..Set::of(&link) }.whole(&link)
        };
        assert!(whole(false, false, "") && whole(false, true, "abcd") && whole(true, true, ""));
        assert!(!whole(false, true, "") && !whole(false, true, "abc") && !whole(true, true, "abc"));
    }
    #[test]
    fn those_only_one_person_has_end_with_their_place() {
        let states = all("states");
        assert_eq!((only_theirs(&states, ME), only_theirs(&states, "ana"), only_theirs(&states, "kit")), (1, 2, 0));
        assert_eq!(that_end(0, ""), "");
        assert_eq!(that_end(1, " of projects only you have"), "1 review link of projects only you have ends, and its comments are deleted.");
        assert_eq!(that_end(3, ""), "3 review links end, and their comments are deleted.");
    }
}
