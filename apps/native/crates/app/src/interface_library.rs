//! Settings › Mods & Extensions › Interface: every interface the person has as
//! one card with its picture. The one in use is chosen like any picker's
//! option, the states an agent left behind on the way are its earlier
//! versions, and the card's menu renames or deletes it.
use crate::{
    alert::{Alert, Button},
    dialogs::{DialogId, Field, NativePiece, Surface, WindowId},
    panel_bridge::{SHELVED, other_windows, refresh_interface_mod, toggle_interface_mod_live, use_interface},
    session::Controller,
    sheets::OpenSheet,
};
use gpui::{App, AsyncApp, Context, Entity, WeakEntity};
use pm_shell::{interface_mod::{InterfaceShelf, PREVIOUS_LOOK, own_card, place}, window_capture::Picture};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

/// Powermove's own interface, as the card that is always there names itself.
const STANDARD: &str = "standard";
const OWN: &str = "mod.studio";
/// An interface that changed is drawn by then.
pub(crate) const SETTLED: Duration = Duration::from_secs(3);
/// A picture's width: a card's at 2x, with room for a wider window.
const PICTURE_WIDTH: u32 = 640;

/// The window shows another interface than `before`, or more of the same one.
pub(crate) fn looks_changed(before: &Value, now: &Value) -> bool {
    let looks = |fact: &Value| {
        let own = own_card(&mut fact.clone()).map(|card| card.take()).unwrap_or_default();
        (fact["hasMods"].clone(), own["enabled"].clone(), own["window"].clone(), own["extensions"].clone(), own["subtitle"].clone())
    };
    looks(before) != looks(now)
}

/// `rows` (each interface, the window's own among them, latest first) as
/// cards: the ones that share a name are one card's versions, and so is one
/// nobody named beside a named one of the same project. One an extension
/// brings is a card of its own until it is used. The card is the one in use,
/// else the latest. By name, so choosing one moves none.
fn cards(rows: Vec<Value>, when: impl Fn(u64) -> String) -> Vec<Value> {
    let name = |row: &Value| row["name"].as_str().unwrap_or_default().to_lowercase();
    // "After Effects Window" is what an agent calls the panel it draws in.
    let same = |row: &Value| name(row).trim_end_matches(" window").to_owned();
    let (installed, rows): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row["installed"] == true);
    let (unnamed, named): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row["unnamed"] == true);
    let mut groups: Vec<Vec<Value>> = Vec::new();
    for row in named {
        match groups.iter_mut().find(|group| same(&group[0]) == same(&row)) {
            Some(group) => group.push(row),
            None => groups.push(vec![row]),
        }
    }
    for row in unnamed {
        let of = |group: &&mut Vec<Value>| row["project"].is_string() && group.iter().any(|other| other["project"] == row["project"]);
        match groups.iter_mut().find(of) {
            Some(group) => group.push(row),
            None => groups.push(vec![row]),
        }
    }
    let mut cards: Vec<Value> = groups.into_iter().map(|mut group| {
        let called = group.iter().filter(|row| row["unnamed"] != true).min_by_key(|row| name(row).len())
            .unwrap_or(&group[0])["name"].clone();
        // The window's own has no date: it is the latest.
        group.sort_by_key(|row| (row["enabled"] != true, std::cmp::Reverse(row["since"].as_u64().unwrap_or(u64::MAX))));
        let mut card = group.remove(0);
        card["name"] = called;
        card["versions"] = group.into_iter().map(|row| {
            let mut label = row["since"].as_u64().map(&when).unwrap_or_else(|| "Last used here".into());
            if let Some(project) = row["project"].as_str().filter(|project| card["project"] != *project) {
                label += &format!(", {project}");
            }
            json!({"id": row["id"], "name": label})
        }).collect();
        card
    }).chain(installed).collect();
    cards.sort_by_key(|card| (card["id"] == PREVIOUS_LOOK, name(card)));
    cards
}

/// A moment as the system says it ("Today at 1:44 PM").
#[cfg(target_os = "macos")]
fn when(seconds: u64) -> String {
    use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle};
    let formatter = NSDateFormatter::new();
    formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
    formatter.setTimeStyle(NSDateFormatterStyle::ShortStyle);
    formatter.setDoesRelativeDateFormatting(true);
    formatter.stringFromDate(&NSDate::dateWithTimeIntervalSince1970(seconds as f64)).to_string()
}
#[cfg(target_os = "linux")]
fn when(seconds: u64) -> String {
    use crate::platform::{Date, date};
    date(Date::RelativeTime, seconds as i64)
}

/// A window's picture at a card's size, or `None` for an empty one (the
/// display asleep, a window that never drew).
fn card_picture(full: &image::RgbaImage) -> Option<Vec<u8>> {
    let (w, h) = full.dimensions();
    let height = (u64::from(h) * u64::from(PICTURE_WIDTH) / u64::from(w.max(1))).max(1) as u32;
    let small = image::imageops::resize(full, PICTURE_WIDTH, height, image::imageops::FilterType::Triangle);
    let light = |p: &image::Rgba<u8>| p.0[..3].iter().map(|v| u32::from(*v)).sum::<u32>();
    let (low, high) = small.pixels().fold((u32::MAX, 0), |(low, high), p| (low.min(light(p)), high.max(light(p))));
    if high.saturating_sub(low) < 24 {
        return None;
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82)
        .encode_image(&image::DynamicImage::ImageRgba8(small).into_rgb8()).ok()?;
    Some(jpeg)
}

/// None means the requested interface is still warming. The standard
/// editor has a real identity too (Some(Null)).
fn same_interface(before: Option<&Value>, now: Option<&Value>) -> bool {
    before.is_some() && before == now
}

/// The shelf places a card's interfaces have, copies and all.
fn places(c: &Entity<Controller>, ids: &[String], cx: &App) -> BTreeSet<String> {
    let mut places: BTreeSet<String> = ids.iter().filter_map(|id| id.strip_prefix(SHELVED)).map(str::to_owned).collect();
    if ids.iter().any(|id| id == OWN) {
        let mut fact = c.read(cx).builtins.interface_mods.clone();
        let own = fact["mods"].as_array_mut().into_iter().flatten().find(|card| card["id"] == OWN);
        if let Some(own) = own {
            places.extend([&own["place"], &own["origin"]].into_iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    places
}

/// The window as it is on screen, and which interface that shows.
#[cfg(target_os = "macos")]
fn interface_still(this: &WeakEntity<Controller>, cx: &mut AsyncApp) -> Option<(Picture, Value)> {
    this.update(cx, |c, cx| c.interface_still(cx)).ok()?
}
/// No desktop here gives a window its picture: it is drawn once more for it,
/// outside the controller's update, which that reads.
#[cfg(not(target_os = "macos"))]
fn interface_still(this: &WeakEntity<Controller>, cx: &mut AsyncApp) -> Option<(Picture, Value)> {
    use gpui::AppContext as _;
    let c = this.upgrade()?;
    let (window, of) = this.read_with(cx, |c, cx| {
        if c.home_shown() || c.session.is_none() {
            return None;
        }
        Some((c.host.borrow().window.handle(), c.interface_shown(cx)?))
    }).ok()??;
    let image = cx.update_window(window, |root, window, cx| {
        let editor = root.downcast::<pm_shell::view::Editor>().ok()?;
        crate::panel_bridge::window_picture(&c, &editor, window, cx)
    }).ok()??;
    Some((Picture(image), of))
}

impl Controller {
    fn interface_shelf(&self) -> InterfaceShelf {
        InterfaceShelf::beside(&self.profile.join("session.json"))
    }

    /// The list as Settings draws it, from every interface's row.
    pub(crate) fn interface_cards(&self, fact: &mut Value) {
        let Some(rows) = fact["mods"].as_array_mut().map(std::mem::take) else { return };
        let shelf = self.interface_shelf();
        let picture = |name: Option<&str>| name.and_then(|name| shelf.picture(name)).filter(|path| path.exists());
        let own = rows.iter().find(|row| row["id"] == OWN).cloned().unwrap_or_default();
        let keeps: Vec<(String, String)> = rows.iter()
            .filter(|row| row["used"] == true && row["id"] != OWN && row["place"].as_str().is_some_and(|at| place::project(at).is_some()))
            .filter_map(|row| Some((row["project"].as_str()?.to_owned(), row["name"].as_str()?.to_owned())))
            .collect();
        let mut cards = cards(rows, when);
        for card in &mut cards {
            card["picture"] = json!(picture(card["picture"].as_str()));
            card["detail"] = json!(match card["project"].as_str() {
                _ if card["id"] == PREVIOUS_LOOK => "Before the last update".to_owned(),
                Some(project) => format!("Made in {project}"),
                None if card["installed"] == true => "From an extension".to_owned(),
                None if card["everywhere"] == true => "Used in all projects".to_owned(),
                None => String::new(),
            });
        }
        fact["mods"] = json!(cards);
        fact["standardPicture"] = json!(picture(shelf.standard_picture().as_deref()));
        // Where the one in use is used, and who keeps another.
        let project = self.published.is_some().then(|| self.project_name());
        if own["enabled"] == true && let Some(everywhere) = own["everywhere"].as_bool() {
            fact["used"] = json!(match keeps.as_slice() {
                _ if !everywhere => format!("Only {} uses it.", project.unwrap_or_else(|| "this project".into())),
                [] => "On in every project.".to_owned(),
                [(project, name)] => format!("{project} keeps {name}."),
                more => format!("{} projects keep their own.", more.len()),
            });
        }
    }

    /// Takes the window's picture for its interface's card, `wait` from now;
    /// asked again before then, only once. A window behind others is not
    /// drawn and still shows what it did before: its picture waits until it
    /// has been in sight for as long.
    pub(crate) fn picture_interface(&mut self, wait: Duration, cx: &mut Context<Self>) {
        self.builtins.interface_picture = Some(cx.spawn(async move |this, cx| {
            // Settings can request an immediate picture during the first
            // render. Let the window present, then recheck the same card.
            let mut wait = wait.max(Duration::from_millis(200));
            let mut retries = 3;
            let (still, of) = loop {
                let Ok(before) = this.read_with(cx, |c, cx| {
                    c.in_sight().then(|| c.interface_shown(cx))
                }) else { return };
                cx.background_executor().timer(wait).await;
                wait = SETTLED;
                let Ok(now) = this.read_with(cx, |c, cx| {
                    c.in_sight().then(|| c.interface_shown(cx))
                }) else { return };
                let (Some(before), Some(now)) = (before, now) else { continue };
                if !same_interface(before.as_ref(), now.as_ref()) {
                    if retries == 0 { return; }
                    retries -= 1;
                    continue;
                }
                let Some(frame) = interface_still(&this, cx) else { return };
                if Some(&frame.1) != now.as_ref() { return; }
                break frame;
            };
            let jpeg = cx.background_executor()
                .spawn(async move { card_picture(&pm_shell::window_capture::pixels(&still)?) }).await;
            let Some(jpeg) = jpeg else { return };
            let _ = this.update(cx, |c, cx| c.keep_interface_picture(&jpeg, of, cx));
        }));
    }
    fn in_sight(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.host.borrow().window.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible);
        #[cfg(not(target_os = "macos"))]
        true
    }
    /// The window as it is on screen, and which interface that shows.
    #[cfg(target_os = "macos")]
    fn interface_still(&self, cx: &App) -> Option<(Picture, Value)> {
        if self.home_shown() || self.session.is_none() {
            return None;
        }
        let window = self.host.borrow().window.clone();
        if !window.isVisible() || window.isMiniaturized() {
            return None;
        }
        let of = self.interface_shown(cx)?;
        let number = u32::try_from(window.windowNumber()).ok()?;
        Some((pm_shell::window_capture::picture(number, None, false)?, of))
    }
    fn interface_shown(&self, cx: &App) -> Option<Value> {
        let editor = self.shell.as_ref()?.upgrade()?;
        let editor = editor.read(cx);
        if !editor.showing_requested_interface() {
            return None;
        }
        let mut fact = editor.interface_mods_fact();
        let own = own_card(&mut fact).filter(|card| card["enabled"] == true);
        Some(own.map(|card| json!([card["place"], card["origin"], card["window"]])).unwrap_or_default())
    }
    fn keep_interface_picture(&mut self, jpeg: &[u8], of: Value, cx: &mut Context<Self>) {
        // Another one is up by now: its own picture follows.
        if self.interface_shown(cx).as_ref() != Some(&of) {
            return;
        }
        let shelf = self.interface_shelf();
        let Ok(name) = shelf.keep_picture(jpeg, of.is_null()) else { return };
        if let Some(editor) = self.shell.as_ref().and_then(WeakEntity::upgrade).filter(|_| !of.is_null()) {
            editor.update(cx, |e, _| {
                e.interface_picture = Some(name.clone());
                e.persist_interface_mod();
            });
        }
        refresh_interface_mod(self, cx);
        // It reads every window, this one too.
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            if let Some(c) = this.upgrade() {
                drop_interface_pictures(&c, name, cx);
            }
        });
    }

    /// The card `id` belongs to: its name and every interface in it.
    fn interface_card(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.builtins.interface_mods["mods"].as_array()?.iter().find_map(|card| {
            let ids: Vec<String> = std::iter::once(card).chain(card["versions"].as_array().into_iter().flatten())
                .filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
            ids.iter().any(|it| it == id).then(|| (card["name"].as_str().unwrap_or_default().to_owned(), ids))
        })
    }
    /// The Settings window, or the editor's where there is none.
    fn settings_owner(&self, cx: &mut Context<Self>) -> pm_shell::OsWindow {
        let settings = self.builtins.windows.get("settings").copied();
        settings
            .and_then(|h| h.update(cx, |_, w, _| pm_shell::os_window(w)).ok().flatten())
            .unwrap_or_else(|| self.host.borrow().window.clone())
    }

    /// `modUse`, `modRename` and `modDelete`, from a card.
    pub(crate) fn interface_command(&mut self, command: &str, args: &[Value], cx: &mut Context<Self>) {
        let Some(id) = args.first().and_then(Value::as_str).map(str::to_owned) else { return };
        match command {
            "modUse" => {
                let everywhere = args.get(1).and_then(Value::as_bool);
                self.on_interfaces("Couldn’t change the interface", cx, move |c, cx| {
                    let Some(editor) = c.read(cx).shell.as_ref().and_then(WeakEntity::upgrade) else { return Ok(()) };
                    let on = c.read(cx).builtins.interface_mods["mods"].as_array().into_iter().flatten()
                        .find(|card| card["enabled"] == true).and_then(|card| card["id"].as_str()).map(str::to_owned);
                    if id == STANDARD {
                        return on.map_or(Ok(()), |on| toggle_interface_mod_live(c, &editor, &on, false, cx));
                    }
                    use_interface(c, &editor, &id, on.as_deref() == Some(&id), everywhere, cx)
                });
            }
            "modRename" => self.rename_interface(&id, cx),
            _ => self.delete_interface(&id, cx),
        }
    }
    /// Powermove's own interface, whichever is in use now (onboarding's Undo).
    pub(crate) fn use_standard_interface(&mut self, cx: &mut Context<Self>) {
        self.interface_command("modUse", &[STANDARD.into()], cx);
    }
    /// Runs `act` outside this update; what goes wrong is the window's message.
    fn on_interfaces(
        &self, failed: &'static str, cx: &mut Context<Self>,
        act: impl FnOnce(&Entity<Controller>, &mut App) -> pm_mcp::Result<()> + 'static,
    ) {
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            let Some(c) = this.upgrade() else { return };
            if let Err(error) = act(&c, cx) {
                c.update(cx, |c, cx| {
                    c.message = format!("{failed}: {error}");
                    cx.notify();
                });
            }
        });
    }

    fn rename_interface(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((name, ids)) = self.interface_card(id) else { return };
        let surface = Surface::sheet(
            DialogId(format!("rename-interface:{id}")),
            WindowId("settings".into()),
            "Rename Interface",
            vec![Field::new("name", "Name", NativePiece::TextField, vec![name.clone()])],
            "Rename",
        );
        let owner = self.settings_owner(cx);
        let tokens = crate::settings_window::base_tokens(&self.host.borrow().tokens);
        let open = OpenSheet::present(crate::sheets::from_surface(&surface, &tokens), &owner, Some("name"));
        let actions = open.actions.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(action) = actions.recv().await {
                if action != "apply" && action != "cancel" {
                    continue;
                }
                let to: String = open.text("name").trim().chars().take(60).collect();
                open.close();
                if action == "apply" && !to.is_empty() && to != name {
                    let _ = this.update(cx, |v, cx| {
                        v.on_interfaces("Couldn’t rename the interface", cx, move |c, cx| name_interfaces(c, &ids, &to, cx));
                    });
                }
                break;
            }
        }).detach();
    }

    pub(crate) fn tweak_command(&mut self, args: &[Value], cx: &mut Context<Self>) {
        let [Value::String(op), Value::String(id), value] = args else { return };
        let (op, id, value) = (op.clone(), id.clone(), value.clone());
        let apply = move |c: &Entity<Controller>, cx: &mut App| {
            apply_tweak(c, &op, &id, &value, cx)
        };
        if args[0] != "tweak.delete" {
            self.on_interfaces("Couldn’t update the tweak", cx, apply);
            return;
        }
        let Some(name) = self.builtins.interface_mods["tweaks"].as_array().into_iter().flatten()
            .find(|row| row["id"] == args[1]).and_then(|row| row["name"].as_str()) else { return };
        let answer = Alert::new(
            format!("Delete “{name}”?"),
            "This removes the tweak from Powermove. You can’t undo this.",
            vec![Button::new("Cancel", false).default().cancel(), Button::new("Delete", true).destructive()],
        ).sheet(&self.settings_owner(cx));
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| v.on_interfaces("Couldn’t delete the tweak", cx, apply));
            }
        }).detach();
    }

    fn delete_interface(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((name, ids)) = self.interface_card(id) else { return };
        let versions = match ids.len() - 1 {
            0 => "",
            1 => " Its earlier version is deleted too.",
            _ => " Its earlier versions are deleted too.",
        };
        let drawn = self.builtins.interface_mods["mods"].as_array().into_iter().flatten()
            .find(|card| ids.iter().any(|id| card["id"] == id.as_str())).and_then(|card| card["window"].as_str());
        let extension = match drawn.is_some_and(|id| self.window_extensions().contains_key(id)) {
            true => " Its extension is turned off.",
            false => "",
        };
        let answer = Alert::new(
            format!("Delete “{name}”?"),
            format!("A project that uses it goes back to Powermove’s own interface.{versions}{extension} You can’t undo this."),
            vec![Button::new("Cancel", false).default().cancel(), Button::new("Delete", true).destructive()],
        ).sheet(&self.settings_owner(cx));
        cx.spawn(async move |this, cx| {
            if answer.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| {
                    v.on_interfaces("Couldn’t delete the interface", cx, move |c, cx| delete_interfaces(c, &ids, cx));
                });
            }
        }).detach();
    }
}

pub(crate) fn apply_tweak(
    c: &Entity<Controller>, op: &str, id: &str, value: &Value, cx: &mut App,
) -> pm_mcp::Result<()> {
    let Some(editor) = c.read(cx).shell.as_ref().and_then(WeakEntity::upgrade) else { return Ok(()) };
    let prefs = editor.read(cx).edit_tweak(op, id, value).map_err(pm_mcp::Error::invalid)?;
    restore_tweaks(c, editor, prefs, cx)
}

pub(crate) fn restore_tweaks(
    c: &Entity<Controller>, editor: Entity<pm_shell::view::Editor>,
    prefs: pm_shell::interface_tweaks::Preferences, cx: &mut App,
) -> pm_mcp::Result<()> {
    if editor.read(cx).tweak_preferences() == &prefs { return Ok(()); }
    editor.read(cx).save_tweaks(&prefs).map_err(pm_mcp::Error::invalid)?;
    let mut windows = other_windows(c, cx);
    windows.push((c.clone(), editor));
    for (ctrl, editor) in windows {
        editor.update(cx, |e, cx| e.show_tweaks(prefs.clone(), cx));
        ctrl.update(cx, |v, cx| v.sync_from_shell(&editor, cx));
    }
    Ok(())
}

/// Deletes the pictures no interface has any more, but `new`.
fn drop_interface_pictures(c: &Entity<Controller>, new: String, cx: &App) {
    let shelf = c.read(cx).interface_shelf();
    let mut used = BTreeSet::from([new.clone()]);
    used.extend(shelf.standard_picture().filter(|_| !new.starts_with("standard-")));
    used.extend(shelf.all().into_iter().filter_map(|(_, it)| it.saved["picture"].as_str().map(str::to_owned)));
    let editors = other_windows(c, cx).into_iter().map(|(_, editor)| editor)
        .chain(c.read(cx).shell.as_ref().and_then(WeakEntity::upgrade));
    for editor in editors {
        let e = editor.read(cx);
        used.extend(e.interface_picture.clone());
        used.extend(e.suspended_mods.values().filter_map(|saved| saved["picture"].as_str().map(str::to_owned)));
    }
    shelf.drop_pictures_but(&used);
}

/// This window and the others, whose interface is one of `places`.
fn windows_with(
    c: &Entity<Controller>, places: &BTreeSet<String>, cx: &App,
) -> Vec<(Entity<Controller>, Entity<pm_shell::view::Editor>)> {
    let own = c.read(cx).shell.as_ref().and_then(WeakEntity::upgrade).map(|editor| (c.clone(), editor));
    own.into_iter().chain(other_windows(c, cx))
        .filter(|(_, editor)| {
            let mut fact = editor.read(cx).interface_mods_fact();
            own_card(&mut fact).is_some_and(|card| [&card["place"], &card["origin"]].into_iter()
                .filter_map(Value::as_str).any(|at| places.contains(at)))
        })
        .collect()
}
/// What stands on the shelf at `places`, or was copied from there.
fn shelved_at(shelf: &InterfaceShelf, places: &BTreeSet<String>) -> Vec<String> {
    shelf.all().into_iter()
        .filter(|(at, it)| places.contains(at) || it.saved["origin"].as_str().is_some_and(|origin| places.contains(origin)))
        .map(|(at, _)| at).collect()
}
fn on_shelf(result: std::io::Result<()>) -> pm_mcp::Result<()> {
    result.map_err(|e| pm_mcp::Error::invalid(e.to_string()))
}

fn name_interfaces(c: &Entity<Controller>, ids: &[String], name: &str, cx: &mut App) -> pm_mcp::Result<()> {
    let (shelf, places) = (c.read(cx).interface_shelf(), places(c, ids, cx));
    for at in shelved_at(&shelf, &places) {
        on_shelf(shelf.name(&at, name))?;
    }
    for (window, editor) in windows_with(c, &places, cx) {
        editor.update(cx, |e, _| {
            match e.suspended_mods.get_mut(OWN) {
                Some(saved) if e.interface_baseline.is_none() => saved["title"] = json!(name),
                _ => e.interface_title = Some(name.to_owned()),
            }
            e.persist_interface_mod();
        });
        window.update(cx, |ctrl, cx| refresh_interface_mod(ctrl, cx));
    }
    c.update(cx, |ctrl, cx| refresh_interface_mod(ctrl, cx));
    Ok(())
}

fn delete_interfaces(c: &Entity<Controller>, ids: &[String], cx: &mut App) -> pm_mcp::Result<()> {
    let (shelf, places) = (c.read(cx).interface_shelf(), places(c, ids, cx));
    let mut drew: BTreeSet<String> = shelved_at(&shelf, &places).iter()
        .filter_map(|at| window_of(&shelf.at(at)?.saved)).collect();
    for (window, editor) in windows_with(c, &places, cx) {
        drew.extend(windows_drawn(&editor, cx));
        if editor.read(cx).interface_mods_fact()["hasMods"] == true {
            toggle_interface_mod_live(&window, &editor, OWN, false, cx)?;
        }
        editor.update(cx, |e, _| {
            e.suspended_mods.remove(OWN);
            (e.interface_project, e.interface_title, e.interface_origin, e.interface_picture) = (None, None, None, None);
            e.persist_interface_mod();
        });
        window.update(cx, |ctrl, cx| refresh_interface_mod(ctrl, cx));
    }
    for at in shelved_at(&shelf, &places) {
        on_shelf(shelf.put(&at, None))?;
    }
    if ids.iter().any(|id| id == PREVIOUS_LOOK)
        && let Some(editor) = c.read(cx).shell.as_ref().and_then(WeakEntity::upgrade)
    {
        editor.update(cx, |e, _| {
            e.suspended_mods.remove(PREVIOUS_LOOK);
            e.persist_interface_mod();
        });
    }
    drop_interface_pictures(c, String::new(), cx);
    // An extension that was the whole of it goes off with it, or it would be
    // offered again at once. Its switch, found by searching Settings, brings it back.
    let still: BTreeSet<String> = shelf.all().iter().filter_map(|(_, it)| window_of(&it.saved))
        .chain(other_windows(c, cx).into_iter().map(|(_, editor)| editor)
            .chain(c.read(cx).shell.as_ref().and_then(WeakEntity::upgrade))
            .flat_map(|editor| windows_drawn(&editor, cx)))
        .collect();
    let ctrl = c.read(cx);
    let declared = ctrl.window_extensions();
    let state = ctrl.kernel.state();
    for id in drew.difference(&still).filter(|id| declared.contains_key(*id)) {
        if let Some(off) = pm_kernel::state::switch_extension(&state, id, false) {
            let _ = ctrl.kernel.state_transaction(off);
        }
    }
    c.update(cx, |ctrl, cx| refresh_interface_mod(ctrl, cx));
    Ok(())
}
/// The extension a kept interface gives the whole window to.
fn window_of(saved: &Value) -> Option<String> {
    saved["state"]["plane"]["chrome"]["window"]["panel"].as_str().map(str::to_owned)
}
/// The same for what a window shows, and for what is switched off there.
fn windows_drawn(editor: &Entity<pm_shell::view::Editor>, cx: &App) -> Vec<String> {
    let e = editor.read(cx);
    e.chrome.window.iter().map(|window| window.panel.clone())
        .chain(e.suspended_mods.values().filter_map(window_of)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, project: Option<&str>, since: Option<u64>) -> Value {
        json!({"id": id, "name": name, "project": project, "since": since, "enabled": false,
            "unnamed": project.is_some_and(|p| name == format!("{p} interface"))})
    }

    /// The list a person saw after one afternoon with an agent: four of the
    /// five rows were states of the same interface.
    #[test]
    fn states_of_one_interface_are_one_card_and_choosing_moves_none() {
        let rows = |on: &str| {
            let mut rows = vec![
                row("mod.studio", "After Effects", None, None),
                row("mod.shelf:spare-3", "After Effects Window", Some("Untitled 13"), Some(30)),
                row("mod.shelf:spare-2", "Untitled 13 interface", Some("Untitled 13"), Some(20)),
                row("mod.shelf:project-61", "Mockup Studio", Some("Phone Ad"), Some(10)),
            ];
            rows.iter_mut().for_each(|row| row["enabled"] = json!(row["id"] == on));
            cards(rows, |at| format!("at {at}"))
        };
        let shown = |cards: &[Value]| cards.iter().map(|c| (c["id"].as_str().unwrap().to_owned(), c["name"].as_str().unwrap().to_owned())).collect::<Vec<_>>();
        let off = rows("");
        assert_eq!(shown(&off), [("mod.studio".into(), "After Effects".into()), ("mod.shelf:project-61".into(), "Mockup Studio".into())]);
        assert_eq!(off[0]["versions"], json!([
            {"id": "mod.shelf:spare-3", "name": "at 30, Untitled 13"},
            {"id": "mod.shelf:spare-2", "name": "at 20, Untitled 13"},
        ]));
        // The version in use is the card, under the card's name.
        let on = rows("mod.shelf:spare-2");
        assert_eq!(shown(&on)[0], ("mod.shelf:spare-2".into(), "After Effects".into()));
        assert_eq!(on[1]["name"], "Mockup Studio");
        // One an extension brings is no version of another by the same name.
        let mut brought = row("mod.window:ae", "After Effects", None, None);
        brought["installed"] = json!(true);
        let beside = cards(vec![row("mod.shelf:spare-3", "After Effects", Some("Untitled 13"), Some(30)), brought], |_| String::new());
        assert_eq!(beside.iter().map(|card| card["id"].clone()).collect::<Vec<_>>(), ["mod.shelf:spare-3", "mod.window:ae"]);
        assert!(beside.iter().all(|card| card["versions"].as_array().is_none_or(Vec::is_empty)));
        // Nobody named either: each project's stays its own.
        let two = cards(vec![row("a", "A interface", Some("A"), Some(1)), row("b", "B interface", Some("B"), Some(2))], |_| String::new());
        assert_eq!(two.len(), 2);
    }

    #[test]
    fn a_card_picture_waits_for_the_same_visible_interface() {
        let desk = serde_json::json!(["project", null, "desk"]);
        let standard = serde_json::Value::Null;
        assert!(!super::same_interface(None, None));
        assert!(!super::same_interface(None, Some(&desk)));
        assert!(!super::same_interface(Some(&desk), Some(&standard)));
        assert!(super::same_interface(Some(&desk), Some(&desk)));
        assert!(super::same_interface(Some(&standard), Some(&standard)));
    }

    #[test]
    fn a_blank_window_is_no_picture_and_a_drawn_one_is_a_small_jpeg() {
        let mut full = image::RgbaImage::from_pixel(1600, 1000, image::Rgba([0, 0, 0, 255]));
        assert!(card_picture(&full).is_none());
        for x in 0..800 {
            for y in 0..1000 {
                full.put_pixel(x, y, image::Rgba([240, 120, 20, 255]));
            }
        }
        let small = image::load_from_memory(&card_picture(&full).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (PICTURE_WIDTH, 400));
    }
}
