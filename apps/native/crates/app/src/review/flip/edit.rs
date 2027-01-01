//! The edit the watcher's video was made from, in a timeline of its own: the
//! version is read from the project's history into a kernel nobody else knows,
//! so that nothing of it can be saved, sent, undone or mistaken for the open
//! project. It is drawn as the timeline draws, under a shade, and only its
//! time is anybody's to move.
use super::{Controller, Frames, On, commands::told, film::seconds, go, is_on, play, wake};
#[cfg(target_os = "macos")]
use crate::review::pins::Pins;
use crate::{timeline_surface::{Choose, Delegate, TimelineSurface}, v4_view::Outline, versions::{State, Versions}};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, ExternalPaths, InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _, Pixels, Point, Role, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px, rgb,
};
use pm_cloud_client::wire::{Uuid, reviews::ReviewVideo};
use pm_kernel::{KernelActor, KernelConfig, KernelFailure, KernelHandle, Looks, OpenSource, Pending, state::{StateAck, StateOp, StateTransaction, UiState}};
use pm_model::Value;
use pm_panel_timeline::HostEffect;
use pm_protocol::common::PlaybackRate;
use serde_json::json;
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, rc::Rc};

/// Its one project's name in its kernel.
const OLD: &str = "seen";
/// How much of the panel's ground lies over it, for nobody to take it for
/// theirs.
const SHADE: f32 = 0.38;

/// The edit of one video, ready to be looked at.
pub(super) struct Edit {
    pub timeline: Entity<TimelineSurface>,
    video: Uuid,
    /// This Mac has the version; without it there is the video's length only.
    whole: bool,
    pub length: f64,
    kernel: KernelActor,
    /// What the watcher wrote, over it.
    #[cfg(target_os = "macos")]
    pins: Option<Entity<Pins>>,
}
impl Edit {
    pub fn is_of(&self, video: &ReviewVideo) -> bool {
        self.video == video.id
    }
    pub fn whole(&self) -> bool {
        self.whole
    }
}
/// The same before the main thread has it.
struct Read {
    kernel: KernelActor,
    sources: BTreeMap<String, PathBuf>,
    offline: BTreeSet<String>,
    whole: bool,
    length: f64,
}

/// Has the edit of `video` be there, soon if it isn't yet.
pub(super) fn ready(v: &mut Controller, video: &ReviewVideo, cx: &mut Context<Controller>) {
    let view = v.published.as_ref().map(|p| p.ui_state.timeline.clone());
    if let Some(edit) = v.flip.edit.as_ref().filter(|edit| edit.is_of(video)) {
        drop(look_like(&edit.kernel.handle(), view.as_deref()));
        return;
    }
    if v.flip.reads.as_ref() == Some(&video.id) {
        return;
    }
    let Some(frames) = Frames::of(video) else { return };
    v.flip.reads = Some(video.id.clone());
    let versions = v.versions();
    let (video, project) = (video.clone(), v.session.as_ref().map(|s| s.project.clone()));
    cx.spawn(async move |this, cx| {
        let read = cx.background_executor().spawn({
            let video = video.clone();
            async move { read(versions.as_ref(), &video, &frames, view.as_deref()) }
        });
        let read = read.await;
        let _ = this.update(cx, |v, cx| {
            let wanted = v.flip.on.as_ref().is_none_or(|on| on.video.id == video.id);
            if v.flip.reads.take_if(|reads| *reads == video.id).is_none() || !wanted || v.session.as_ref().map(|s| s.project.clone()) != project {
                return;
            }
            let Some(read) = read else { return };
            v.flip.edit = Some(put(v, video.id, read, cx));
            super::changed(v, cx);
        });
    })
    .detach();
}
fn read(versions: Option<&Versions>, video: &ReviewVideo, frames: &Frames, view: Option<&Value>) -> Option<Read> {
    let end = seconds(frames.end());
    let then = versions.zip(video.commit.as_ref()).and_then(|(versions, commit)| {
        versions.edit(&State::Version(commit.0), &video.comp).inspect_err(|why| eprintln!("[review] the edit isn't here: {why}")).ok()
    });
    let whole = then.is_some();
    let (project, media) = match then {
        Some((project, media)) => (project, Some(media)),
        None => (empty(video, end)?, None),
    };
    let kernel = KernelActor::spawn(KernelConfig::default());
    let handle = kernel.handle();
    handle.open(OLD, OpenSource::Untitled(project)).wait()?.ok()?;
    if let Some(sent) = look_like(&handle, view) {
        let _ = sent.wait();
    }
    handle.looks(OLD, Some(Looks::Around));
    let published = handle.published(OLD)?;
    let (mut sources, mut offline) = (BTreeMap::new(), BTreeSet::new());
    if let Some(media) = media {
        let readable = media.viewer_paths(pm_engine_service::MediaMode::Automatic);
        let assets = published.snapshot.root().and_then(|root| root.get("assets"));
        let assets = assets.and_then(|assets| assets.to_value().as_object().map(|all| all.keys().map(ToString::to_string).collect::<Vec<_>>()));
        offline = assets.unwrap_or_default().into_iter().filter(|id| !readable.contains_key(id)).collect();
        sources = media.originals;
    }
    let length = crate::session::composition_duration(&published).max(end);
    Some(Read { kernel, sources, offline, whole, length })
}
/// Layers or tracks, and as wide a column as in theirs; how far it is zoomed
/// in and where it stands are this one's own.
fn look_like(kernel: &KernelHandle, view: Option<&Value>) -> Option<Pending<Result<StateAck, KernelFailure>>> {
    let Some(Value::Object(view)) = view else { return None };
    let mut next = pm_model::Map::new();
    for (key, value) in view.iter() {
        if !matches!(key.as_str(), Some("nativePps" | "nativeScrollTime" | "nativeScrollY")) {
            next.insert(key.clone(), value.clone());
        }
    }
    let ui = |timeline| UiState { timeline: std::sync::Arc::new(Value::Object(timeline)), ..UiState::default() };
    let ops = vec![StateOp::UiMerge { project: OLD.into(), base: ui(Default::default()), next: ui(next) }];
    Some(kernel.state_transaction(StateTransaction { ops, ..Default::default() }))
}
/// A composition as long as the video, with nothing in it.
fn empty(video: &ReviewVideo, end: f64) -> Option<Value> {
    let film = &video.film;
    let rate = [film.frame_rate.num, film.frame_rate.den];
    let project = json!({
        "id": OLD, "name": "", "compId": video.comp, "compName": "", "w": film.width, "h": film.height,
        "fps": f64::from(rate[0]) / f64::from(rate[1]), "fpsRational": rate, "dur": end, "bg": "#000000",
        "assets": {}, "layers": [], "comps": {},
    });
    pm_model::json::parse(&project.to_string()).ok()
}
fn put(v: &mut Controller, video: Uuid, read: Read, cx: &mut Context<Controller>) -> Edit {
    let (tokens, controls) = (v.timeline_panel_tokens(), v.builtins.controls.clone());
    let delegate = Rc::new(Looking(cx.entity().downgrade()));
    let chrome = &v.builtins.timeline_chrome;
    let (footer, zoom) = (chrome.show_footer.unwrap_or(false), chrome.show_zoom_slider.unwrap_or(true));
    let kernel = read.kernel.handle();
    let timeline = cx.new(|cx| {
        let mut timeline =
            TimelineSurface::new_with_controls(kernel, OLD.into(), tokens, controls, delegate, Rc::<Outline>::default(), read.offline, cx);
        timeline.only_looked_at();
        timeline.set_footer_visibility(footer, zoom, cx);
        timeline.set_audio_sources(read.sources, cx);
        timeline
    });
    Edit {
        timeline,
        video,
        whole: read.whole,
        length: read.length,
        kernel: read.kernel,
        #[cfg(target_os = "macos")]
        pins: None,
    }
}

/// The glyph of a kind of layer, as the outline has it (`kindSymbol` in the
/// panels' components).
pub(crate) fn kind_symbol(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "text" => "textformat",
        "shape" => "square.on.circle",
        "video" => "film",
        "image" => "photo",
        "audio" => "speaker.wave.2",
        "adjustment" => "slider.horizontal.3",
        "null" => "xmark.square",
        "camera" | "camera3d" => "camera",
        "group" => "square.stack",
        "precomp" => "rectangle.stack",
        "captions" => "captions.bubble",
        "solid" => "square.fill",
        "shader" | "extension" => "wand.and.rays",
        "model3d" => "cube",
        "light3d" => "lightbulb",
        _ => return None,
    })
}

/// The timeline's panel while the watcher's video is looked at. Until its edit
/// is read, the open one stands there under the same shade.
pub(crate) fn panel(v: &mut Controller, bounds: pm_shell::layout::Rect, window: &mut Window, cx: &mut Context<Controller>) -> Option<AnyElement> {
    let tokens = v.timeline_panel_tokens();
    let body = (bounds.h - tokens.metrics.header).max(0.);
    let own = v.own_builtin_panel("timeline", bounds, window, cx);
    #[cfg(target_os = "macos")]
    let notes = v.builtins.link_notes.clone();
    let Some(edit) = &mut v.flip.edit else {
        return Some(div().relative().w_full().h(px(body)).children(own).child(shade(&tokens, cx).inset_0().occlude()).into_any_element());
    };
    let timeline = edit.timeline.clone();
    #[cfg(target_os = "macos")]
    if edit.pins.as_ref().map(|pins| pins.read(cx).notes.entity_id()) != notes.as_ref().map(Entity::entity_id) {
        edit.pins = notes.map(|notes| cx.new(|cx| Pins::new(notes, timeline.clone(), cx)));
    }
    #[cfg(target_os = "macos")]
    let pins = edit.pins.clone();
    #[cfg(not(target_os = "macos"))]
    let pins = None::<AnyElement>;
    let controls = v.builtins.controls.clone();
    let foot = timeline.update(cx, |timeline, cx| {
        timeline.set_tokens(tokens.clone(), cx);
        timeline.set_control_styles(controls, cx);
        timeline.bar_height() as f32
    });
    v.builtins.timeline_place = Some((bounds, tokens.metrics.header));
    Some(
        div()
            .relative()
            .w_full()
            .h(px(body))
            .overflow_hidden()
            .child(timeline)
            // The ruler and the bar below stay clear: they move the time and
            // the view.
            .child(shade(&tokens, cx).left_0().right_0().top(px(tokens.metrics.ruler)).bottom(px(foot)).block_mouse_except_scroll())
            .children(pins)
            .child(button(v, &tokens, window, cx))
            .into_any_element(),
    )
}
/// Plays and stops the video, where the outline has its own for the edit.
fn button(v: &Controller, tokens: &pm_design::Tokens, window: &Window, cx: &mut Context<Controller>) -> impl gpui::IntoElement {
    let m = &tokens.metrics;
    let plays = v.flip.on.as_ref().is_some_and(|on| on.plays);
    let name = if plays { "pause.fill" } else { "play.fill" };
    div()
        .id("review-play")
        .role(Role::Button)
        .aria_label(if plays { "Pause" } else { "Play" })
        .absolute()
        .left(px(m.hit / 4.))
        .top(px((m.ruler - m.hit) / 2.))
        .size(px(m.hit))
        .rounded(px(m.inner_radius))
        .flex()
        .items_center()
        .justify_center()
        .hover(|d| d.bg(rgb(tokens.colors.hover)))
        .child(pm_shell::symbol::symbol(name, m.symbol_panel, pm_shell::symbol::Weight::Regular, tokens.colors.secondary, window))
        .on_click(cx.listener(|v, _, _, cx| {
            let plays = v.flip.on.as_ref().is_some_and(|on| on.plays);
            play(v, if plays { PlaybackRate::STOPPED } else { PlaybackRate::NORMAL }, cx);
        }))
}
/// The panel's header, whose tools are the open edit's.
pub(crate) fn header(v: &Controller, header: AnyElement, tabbed: bool, cx: &mut Context<Controller>) -> AnyElement {
    let shade = shade(&v.timeline_panel_tokens(), cx).inset_0().occlude();
    div().relative().map(|d| if tabbed { d.flex().flex_none().h_full() } else { d.w_full() }).child(header).child(shade).into_any_element()
}
fn shade(tokens: &pm_design::Tokens, cx: &mut Context<Controller>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("review-shade")
        .absolute()
        .bg(gpui::Rgba { alpha: SHADE, ..rgb(tokens.colors.panel) })
        .on_mouse_down(MouseButton::Left, cx.listener(|v, _, _, cx| told(v, cx)))
        .on_mouse_down(MouseButton::Right, cx.listener(|v, _, _, cx| told(v, cx)))
        .on_drop(cx.listener(|v, _: &ExternalPaths, _, cx| told(v, cx)))
        .on_drop(cx.listener(|v, _: &crate::v4_view::PanelDrag, _, cx| told(v, cx)))
}

/// What the old timeline asks of the window: the film's time, and nothing
/// that changes anything.
struct Looking(WeakEntity<Controller>);
impl Looking {
    fn read<T>(&self, cx: &App, of: impl FnOnce(&Controller, &On) -> Option<T>) -> Option<T> {
        let v = self.0.upgrade()?;
        let v = v.read(cx);
        of(v, v.flip.on.as_ref()?)
    }
    fn tell(&self, cx: &mut App) {
        let _ = self.0.update(cx, told);
    }
}
impl Delegate for Looking {
    fn time(&self, cx: &App) -> f64 {
        self.read(cx, |v, _| Some(super::time(v))).unwrap_or(0.)
    }
    fn seek(&self, to: f64, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| {
            if let Some(frames) = v.flip.on.as_ref().and_then(|on| on.frames) {
                go(v, frames.at_seconds(to), cx);
            }
        });
    }
    fn audio_peaks(&self, cx: &App) -> Option<([f64; 2], i64, bool)> {
        self.read(cx, |v, on| {
            let levels = v.flip.screen.as_ref()?.viewer.status().levels?;
            let peak = &levels.master.peak;
            let peaks = std::array::from_fn(|i| f64::from(peak.get(i).or(peak.first()).copied().unwrap_or(0.)));
            Some((peaks, levels.media_time.get(), on.plays))
        })
    }
    fn effect(&self, effect: HostEffect, cx: &mut App) {
        match effect {
            HostEffect::Seek(to) => self.seek(to, cx),
            HostEffect::Status(_) => {}
            HostEffect::TogglePlayback => {
                let _ = self.0.update(cx, |v, cx| {
                    let plays = v.flip.on.as_ref().is_some_and(|on| on.plays);
                    play(v, if plays { PlaybackRate::STOPPED } else { PlaybackRate::NORMAL }, cx);
                });
            }
            _ => self.tell(cx),
        }
    }
    /// All it can report is that it takes no edit.
    fn report(&self, _: String, cx: &mut App) {
        self.tell(cx);
    }
    fn command(&self, name: &str, cx: &mut App) {
        if let Some(v) = self.0.upgrade() {
            v.read(cx).host.borrow().send_command(name, vec![]);
        }
    }
    fn menu(&self, _: Vec<serde_json::Value>, _: &mut Window, cx: &mut App, _: Choose) {
        self.tell(cx);
    }
    fn view_moved(&self, cx: &mut App) {
        if let Some(v) = self.0.upgrade() {
            wake(v.read(cx));
        }
    }
    fn covered(&self, at: Point<Pixels>, cx: &App) -> bool {
        self.0.upgrade().is_none_or(|v| {
            let v = v.read(cx);
            // Nothing under the shade answers to the pointer.
            let ruler = v.builtins.timeline_place.map_or(0., |(bounds, header)| bounds.y + header + v.host.borrow().tokens.metrics.ruler);
            !is_on(v) || f32::from(at.y) >= ruler || v.builtins.natives.cover().is_some_and(|cover| cover.contains(&at))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::versions::tests::{edited, opened, titles};
    use pm_cloud_client::wire::reviews::{Film, Rate};

    fn film(comp: &str, commit: Option<String>) -> ReviewVideo {
        let mut video = super::super::film::tests::video(&Film { width: 320, height: 180, frame_rate: Rate { num: 30, den: 1 }, frames: 150, audio: false }, None);
        video.comp = comp.into();
        video.commit = commit.map(|commit| serde_json::from_value(json!(commit)).unwrap());
        video
    }
    fn layers(read: &Read) -> Vec<String> {
        let published = read.kernel.handle().published(OLD).unwrap();
        let root = published.snapshot.root().unwrap();
        let comp = pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref()).unwrap();
        pm_kernel::model::layers_of(comp).map(|layer| crate::node_string(layer.get("name").unwrap()).unwrap().to_owned()).collect()
    }
    #[test]
    fn the_edit_is_the_one_then_whatever_became_of_it() {
        let dir = tempfile::tempdir().unwrap();
        // With a font and a generator that this Mac doesn't have.
        let mut then = titles("Hello");
        then["layers"][0]["d"]["font"] = "Nobody Has This".into();
        let mut gone = then["layers"][0].clone();
        (gone["id"], gone["name"], gone["type"]) = ("x".into(), "Gone".into(), "extension".into());
        gone["d"] = json!({ "extension": "someone.gone", "params": {} });
        then["layers"].as_array_mut().unwrap().push(gone);
        let (actor, versions) = opened(dir.path(), &then);
        let commit = versions.edit_head();
        // Another composition, of another size, rate and length, and no other.
        let mut now = titles("Else");
        (now["compId"], now["w"], now["h"], now["fps"], now["dur"]) = ("tall".into(), 180.into(), 320.into(), 24.into(), 1.into());
        now["comps"] = json!({});
        edited(&actor, &versions, &now);
        let before = versions.open_revision();
        let of = |comp: &str, commit| {
            let video = film(comp, commit);
            read(Some(&versions), &video, &Frames::of(&video).unwrap(), None).unwrap()
        };
        let main = of("main", Some(commit.clone()));
        assert!(main.whole);
        assert_eq!((layers(&main), main.length), (vec!["Title".to_owned(), "Gone".into()], 5.));
        let end = of("end", Some(commit));
        assert!(end.whole && layers(&end).is_empty());
        // A version, or a composition, that isn't on this Mac: its length.
        for (comp, commit) in [("main", None), ("main", Some("0123456789abcdef0123456789abcdef01234567".to_owned()))] {
            let bare = of(comp, commit);
            assert!(!bare.whole && layers(&bare).is_empty() && bare.length == 5.);
        }
        assert_eq!(versions.open_revision(), before);
        // It takes no edit, from anybody.
        let call = pm_kernel::Call::Restore {
            project: pm_model::json::parse(&titles("Written").to_string()).unwrap(),
            label: "Edit".into(),
            fonts: None,
            expected_revision: main.kernel.handle().published(OLD).unwrap().revision(),
            expected_document: main.kernel.handle().published(OLD).unwrap().snapshot.doc_id,
        };
        let request = pm_kernel::Request::new(pm_kernel::Caller::native(), call);
        assert!(main.kernel.handle().call_blocking(OLD, request).is_err());
        assert_eq!(layers(&main).len(), 2);
        actor.shutdown();
    }
}
