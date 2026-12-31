//! Home (v1.2.0's Projects screen, `legacy/ui/projects.ts`) over
//! `LibraryController`, drawn inside the editor window in place of its docks.
//! The worker owns all kernel and file work; this view renders its
//! presentation and turns host effects into sheets and alerts on the editor
//! window. Sidebar: search, Recents and Trash with counts, Store, the account
//! at the foot. Main: the section with its count, grid/list, sort, Open File… and
//! New Project; cards and rows read name, Active/Open tag and v1's facts line.
use crate::{
    library_surface::{
        appkit::new_project_sheet,
        controller::{Content, HostEffect, LibraryController},
        form::Format,
        kernel::KernelLibraryPort,
        model::*,
        places::{Place, absent},
    },
    sheets::OpenSheet,
};
use gpui::{prelude::*, *};
use pm_design::{Elevation, Text, Tokens, motion::Preset};
use pm_kernel::{KernelHandle, session::ShellReply};
use pm_shell::{
    kit::{self, Button, Kit, Recipes, ink},
    native_control::{ControlSpec, Kind, NativeControl},
    symbol::Weight,
};
use serde_json::{Value, json};

/// Home's own thumbnails: a cache under the profile, and the renderer of the
/// project this window has open. The kernel's library carries a thumbnail
/// only for projects v1 saved; everything else gets its poster frame here.
pub struct ThumbnailSource {
    /// `<profile>/caches/thumbnails`: `<project>.png` and its `.stamp`.
    pub dir: PathBuf,
    /// One frame of the open project as PNG, through the engine's frame path.
    pub renderer: Option<pm_compat_runner::FrameRenderer>,
    /// The profile whose library holds the projects (posters drawn at idle
    /// read their stored version from it, `idle_poster`).
    pub profile: PathBuf,
    /// A frame renderer for any project, given a publication of it.
    pub factory: Option<Rc<dyn Fn(&str) -> Option<pm_compat_runner::FrameRenderer>>>,
    /// The open project as it stood when Home showed: its poster says
    /// whether it has a layer that can show.
    pub published: Option<Arc<pm_kernel::Published>>,
}
use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::Arc};

/// Profile setting key: once the Home sidebar Aerolite offer is dismissed,
/// never show it again across sessions.
const HOME_AEROLITE_OFFER_DISMISSED: &str = "homeAeroliteOfferDismissed";

/// Profile setting key: the workspace Home lists.
const HOME_PLACE: &str = "projectsWorkspace";
/// Where Home was left.
pub(crate) fn place(kernel: &KernelHandle) -> Place {
    let state = kernel.state();
    let key = state.settings.get(HOME_PLACE).and_then(pm_model::Value::as_str);
    Place::from_key(key.unwrap_or_default())
}
const WITH_ME: &str = "Shared with You";
/// The first workspace, before its name was ever read.
const UNREAD: &str = "My Workspace";
/// What a card's menu does with its project.
#[derive(Clone, Debug, PartialEq)]
enum RowChoice {
    Do(MenuAction),
    /// To the workspace of this id.
    Move(String),
    /// For the first time.
    Share,
}
enum PlaceChoice {
    Go(Place),
    New,
    Settings,
}
/// The account row's menu: label and command (None, a separator). A
/// command with a menu-bar key shows it (Account Settings…, ⌘,).
const ACCOUNT_MENU: [Option<(&str, &str)>; 4] = [
    Some(("Your Library", "store")),
    Some(("Account Settings…", "settings")),
    None,
    Some(("Sign Out", "cloudSignOut")),
];
/// A menu opened from one of Home's buttons: always the system's (NSMenu),
/// hanging from its button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Menu {
    Sort,
    /// The workspaces, at the top of the sidebar.
    Places,
    Account,
    /// A card's "more" button: the actions of `menu_row`, as its
    /// right-click menu lists them.
    Row,
}

/// What Home needs from the editor window it is drawn in.
#[derive(Debug)]
pub enum Outbound {
    Opened {
        reply: Box<ShellReply>,
        name: String,
        file: Option<std::path::PathBuf>,
        new_window: bool,
        created: bool,
    },
    /// The project is open: show it (this window) or bring its window forward.
    FocusProject(String),
    /// A project only the cloud has: bring it to this Mac and open it.
    OpenShared(String),
    /// Who has access to a shared project, by its id in the cloud.
    Share(String),
    /// Escape, or the project this window shows was opened again.
    HideHome,
    /// A menu command this window runs (Open…, New Project, Store, sign-in).
    Command(&'static str),
    /// The library began opening a project (ghost loading starts now): its
    /// name, and its id and composition's aspect when the index knows them.
    Opening {
        name: String,
        project: Option<String>,
        aspect: Option<f32>,
    },
    /// The library's open ended without a project (failed or declined).
    OpenEnded,
}
pub type Sink = Rc<dyn Fn(Outbound, &mut App)>;
#[derive(Clone)]
struct IdlePosterJob {
    id: String,
    size: (u32, u32),
    duration: Option<f64>,
    stamp: i64,
    file: Option<PathBuf>,
}

pub struct ProjectLibrary {
    native_content: std::rc::Rc<std::cell::Cell<bool>>,
    pub(crate) slot_owner: Option<WeakEntity<crate::session::Controller>>,
    pub controller: LibraryController<KernelLibraryPort>,
    delete_toast: Option<Entity<crate::action_toast::ToastView>>,
    sink: Sink,
    tokens: Tokens,
    focus: FocusHandle,
    sheet: Rc<RefCell<Option<OpenSheet>>>,
    /// Hover washes, the gliding layout toggle, cards sliding to new places.
    motion: pm_shell::motion::Motion<u64>,
    /// Decoded thumbnails by project id, with the length of the source they
    /// were read from (a new save replaces it).
    thumbs: HashMap<String, (usize, Option<Arc<Image>>)>,
    /// The shape of the pictures of projects that aren't here.
    sent_sizes: HashMap<String, (u32, u32)>,
    /// Home's thumbnail cache and renderer (set by the window that shows it).
    pub thumbnails: Option<ThumbnailSource>,
    /// Projects whose cached poster has been read, and renders started
    /// (project, the modification it was started for).
    posters_read: std::collections::HashSet<String>,
    posters_started: std::collections::HashSet<(String, i64)>,
    /// Projects with no poster, waiting for one drawn at idle, and those
    /// already tried this session (a project that cannot be drawn is not
    /// tried again and again).
    idle_posters: std::collections::VecDeque<IdlePosterJob>,
    idle_tried: std::collections::HashSet<String>,
    /// Projects whose poster could not be drawn: their card says so.
    idle_failed: std::collections::HashSet<String>,
    /// Projects whose poster left offline media out: their card says so.
    missing_media: std::collections::HashSet<String>,
    /// Projects whose poster is one flat colour (blank wherever it was
    /// looked at, or all its media missing): the card says which on it,
    /// never a bare grey page.
    flat: std::collections::HashSet<String>,
    /// Projects with no layer that can show, as their poster's stamp says:
    /// the only cards that may say Blank (PM-285).
    blank: std::collections::HashSet<String>,
    /// Projects whose name another shares: their number among them ("Run6
    /// (2)"), as the project strip names alike tabs, so every card tells
    /// itself apart by its name. The first (by id, which never changes) has
    /// none.
    numbers: std::collections::HashMap<String, usize>,
    idle_running: bool,
    /// Development builds: the gallery's real controls.
    #[cfg(debug_assertions)]
    gallery_native: Vec<Entity<NativeControl>>,
    /// The open button menu, and where its button was last painted.
    menu: Option<Menu>,
    /// The sidebar's Aerolite offer was permanently dismissed.
    offer_closed: bool,
    anchors: Rc<RefCell<HashMap<Menu, Bounds<Pixels>>>>,
    row_anchors: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// The project whose "more" menu is open.
    menu_row: Option<String>,
    /// Columns and card width at the last layout: when they change (a resize)
    /// cards are placed at once; otherwise (a sort, a search) they slide.
    grid: (usize, u32),
    /// The editor window Home is drawn in: its sheets and alerts attach here.
    editor: Option<pm_shell::OsWindow>,
    /// v1's `projectsView`.
    pub layout: Layout,
    /// The grid/list switch: the system's segmented control.
    view_switch: Option<Entity<NativeControl>>,
    /// The order the cards had when an open began: while it runs (a v1
    /// project is migrated, and so edited, as it opens) nothing moves under
    /// the pointer, so a double-click lands on the card it was aimed at.
    held_order: Option<Vec<String>>,
    /// Titles more than one shown card has: those cards also say how long
    /// they run, so they tell apart.
    repeated: std::collections::HashSet<String>,
    /// Every shown card's title (`fit_title` tells apart those a cut makes alike).
    titles: Vec<String>,
    search: Option<Entity<NativeControl>>,
    /// Open File and New Project, the system's plain push buttons (no
    /// glass). The rest of the header is drawn.
    open_file: Option<Entity<NativeControl>>,
    new_project: Option<Entity<NativeControl>>,
    /// The project this window shows (its card reads Active).
    pub active: Option<String>,
    /// The open last announced to the window (`Outbound::Opening`).
    announced_open: Option<String>,
    /// Cards per grid row at the last layout, for arrow keys.
    columns: usize,
    /// A failure Home reports in its header (the editor's status line is
    /// hidden under Home), until the next action.
    notice: Option<String>,
    /// The files the project being created is made from.
    from_media: Option<crate::new_from_media::Media>,
    /// The workspace whose projects are listed, while signed in.
    place: Place,
    /// Notices are shown in place of the projects.
    notices: bool,
    /// v1's Home settings (`projectsSection`, `projectsSort`, `projectsView`)
    /// are written through the kernel, the only writer.
    kernel: KernelHandle,
}
impl ProjectLibrary {
    /// The window's tokens now (Settings › Appearance switched while Home
    /// was made): Home's grid, cards and sidebar rows follow, as every panel
    /// does (`SurfaceView::retheme`).
    pub(crate) fn set_tokens(&mut self, tokens: Tokens, cx: &mut Context<Self>) {
        if self.tokens != tokens {
            self.tokens = tokens;
            cx.notify();
        }
    }
    /// The worker and its wake channel, started before the view exists.
    pub fn port(
        kernel: KernelHandle,
        profile: PathBuf,
    ) -> std::io::Result<(KernelLibraryPort, async_channel::Receiver<()>)> {
        let (tx, rx) = async_channel::bounded(1);
        let port = KernelLibraryPort::start(
            kernel,
            profile,
            Arc::new(move || {
                let _ = tx.try_send(());
            }),
        )?;
        Ok((port, rx))
    }
    pub fn new(
        port: KernelLibraryPort,
        rx: async_channel::Receiver<()>,
        tokens: Tokens,
        sink: Sink,
        editor: Option<pm_shell::OsWindow>,
        kernel: KernelHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this.update(cx, |v, cx| v.pump(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let setting = |key: &str| {
            kernel
                .state()
                .settings
                .get(key)
                .and_then(pm_model::Value::as_str)
                .map(str::to_owned)
                .unwrap_or_default()
        };
        let mut controller = LibraryController::new(port);
        controller.query.section = Section::from_key(&setting("projectsSection"));
        controller.query.sort = Sort::from_key(&setting("projectsSort"));
        let layout = Layout::from_key(&setting("projectsView"));
        let offer_closed = kernel
            .state()
            .settings
            .get(HOME_AEROLITE_OFFER_DISMISSED)
            == Some(&pm_model::Value::Bool(true));
        let place = place(&kernel);
        controller.query.scope = crate::collab::scope(&place, cx);
        Self {
            native_content: std::rc::Rc::new(std::cell::Cell::new(true)),
            slot_owner: None,
            place,
            notices: false,
            controller,
            delete_toast: None,
            sink,
            tokens,
            focus: cx.focus_handle(),
            sheet: Rc::default(),
            motion: Default::default(),
            thumbs: HashMap::new(),
            sent_sizes: HashMap::new(),
            thumbnails: None,
            posters_read: Default::default(),
            posters_started: Default::default(),
            idle_posters: Default::default(),
            idle_tried: Default::default(),
            idle_failed: Default::default(),
            missing_media: Default::default(),
            numbers: Default::default(),
            flat: Default::default(),
            blank: Default::default(),
            idle_running: false,
            #[cfg(debug_assertions)]
            gallery_native: Vec::new(),
            menu: None,
            offer_closed,
            anchors: Rc::default(),
            row_anchors: Rc::default(),
            menu_row: None,
            grid: (0, 0),
            editor,
            layout,
            view_switch: None,
            held_order: None,
            repeated: Default::default(),
            titles: Vec::new(),
            search: None,
            open_file: None,
            new_project: None,
            active: None,
            announced_open: None,
            columns: 1,
            notice: None,
            from_media: None,
            kernel,
        }
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    /// Home's status line.
    pub(crate) fn say(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.notice = notice;
        cx.notify();
    }
    /// Creates `project` for `media`, which its window imports once it shows.
    pub(crate) fn create_from(
        &mut self,
        project: crate::library_surface::form::NewProject,
        media: crate::new_from_media::Media,
        cx: &mut Context<Self>,
    ) {
        match self.controller.create_named(project) {
            Ok(()) => self.from_media = Some(media),
            Err(Failure::Busy) => {
                self.notice = Some("Finish what’s under way here, then drop the files again.".into())
            }
            Err(_) => self.notice = Some("The project couldn’t be created.".into()),
        }
        // The window asking is mid-update, and a pump may call back into it.
        let this = cx.entity();
        cx.defer(move |cx| this.update(cx, |v, cx| v.pump(cx)));
    }
    /// Takes finished work and turns the controller's effects into platform calls.
    pub fn pump(&mut self, cx: &mut Context<Self>) {
        let busy = self.controller.busy();
        self.controller.poll();
        // A change made here shows in every other window's Home too, as
        // v1's `projects:open` repainted them.
        if busy && !self.controller.busy() {
            let me = cx.entity_id();
            cx.defer(move |cx| {
                for editor in crate::entry::editors(cx) {
                    let library = editor.read(cx).library.clone();
                    if let Some(library) = library.filter(|l| l.entity_id() != me) {
                        library.update(cx, |v, cx| {
                            let _ = v.controller.refresh();
                            v.pump(cx);
                        });
                    }
                }
            });
        }
        if self.controller.opening().is_some() {
            self.notice = None;
        }
        // Ghost loading: the window shows the editor the moment an open
        // begins, not when the project has been read.
        let opening = self.controller.opening().map(str::to_owned);
        if crate::ghost::announce(&self.announced_open, &opening) {
            let event = match &opening {
                Some(name) => {
                    let row = self.controller.rows.iter().find(|r| &r.name == name);
                    Outbound::Opening {
                        name: name.clone(),
                        project: row.map(|r| r.id.clone()),
                        aspect: row
                            .and_then(|r| r.dimensions())
                            .map(|(w, h)| w as f32 / h as f32),
                    }
                }
                None => Outbound::OpenEnded,
            };
            self.announced_open = opening;
            (self.sink)(event, cx);
        }
        for effect in self.controller.take_effects() {
            self.effect(effect, cx);
        }
        // Their project was made, or wasn't.
        if !self.controller.busy() && self.from_media.take().is_some() {
            self.notice = None;
        }
        if self.controller.opening().is_none()
            && !self.idle_running
            && !self.idle_posters.is_empty()
        {
            self.next_idle_poster(cx);
        }
        cx.notify();
    }
    /// Sheets and alerts attach to the editor window Home is drawn in,
    /// whether or not the app is active.
    fn parent(&self) -> Option<pm_shell::OsWindow> {
        if let Some(window) = self.editor.clone() {
            return Some(window);
        }
        #[cfg(target_os = "macos")]
        {
            let mtm = objc2::MainThreadMarker::new()?;
            let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
            // Pressed through accessibility while another app is in front.
            app.keyWindow().or_else(|| app.orderedWindows().iter().find(|w| w.canBecomeMainWindow() && w.isVisible()))
        }
        #[cfg(not(target_os = "macos"))]
        None
    }
    fn effect(&mut self, effect: HostEffect, cx: &mut Context<Self>) {
        match effect {
            HostEffect::ShowNewProject => self.show_new_project(cx),
            HostEffect::CloseNewProject => {
                if let Some(sheet) = self.sheet.borrow_mut().take() {
                    sheet.close();
                }
            }
            HostEffect::Rename { id } => self.show_rename(id, cx),
            HostEffect::Alert { serial, alert, .. } => {
                let Some(window) = self.parent() else {
                    return;
                };
                let rx = alert.sheet(&window);
                cx.spawn(async move |this, cx| {
                    let answer = rx.recv().await.ok().flatten();
                    let _ = this.update(cx, |v, cx| {
                        let _ = v.controller.answer(serial, answer);
                        v.pump(cx);
                    });
                })
                .detach();
            }
            HostEffect::Reveal(path) => crate::platform::reveal(&path),
            HostEffect::OpenShared(id) => self.open_shared(id, cx),
            HostEffect::RestoreShared(id) => self.restore_shared(id, cx),
            HostEffect::Share(id) => (self.sink)(Outbound::Share(id), cx),
            HostEffect::OpenEditor {
                reply,
                name,
                file,
                new_window,
                created,
            } => {
                if let Some(sheet) = self.sheet.borrow_mut().take() {
                    sheet.close();
                }
                if created
                    && let ShellReply::Opened { session, .. } = &reply
                    && let Some(media) = self.from_media.take()
                {
                    self.notice = None;
                    crate::new_from_media::wait_for(&session.project, media);
                }
                (self.sink)(
                    Outbound::Opened {
                        reply: Box::new(reply),
                        name,
                        file,
                        new_window,
                        created,
                    },
                    cx,
                );
            }
            HostEffect::FocusProject(id) => (self.sink)(Outbound::FocusProject(id), cx),
            HostEffect::Deleted { id, message } => {
                if let Some(window) = self.parent() { crate::v4_native::announce(&window, &message); }
                let weak = cx.entity().downgrade();
                self.delete_toast = Some(cx.new(|cx| crate::action_toast::ToastView::new(message, move |cx| {
                    let _ = weak.update(cx, |v, cx| { let _ = v.controller.restore_deleted(id.clone()); cx.notify(); });
                }, cx)));
            }
            HostEffect::Moved(text) => {
                self.say(Some(text), cx);
                cx.defer(crate::collab::moved);
            }
            HostEffect::Announce(text) => {
                if let Some(window) = self.parent() {
                    crate::v4_native::announce(&window, &text);
                }
            }
            HostEffect::IntegrationGap(gap) => eprintln!("Project Library: {gap}"),
            HostEffect::Diagnostic(detail) => {
                crate::error_log::shared(cx).borrow_mut().push("Open", &detail);
            }
        }
    }
    fn show_new_project(&mut self, cx: &mut Context<Self>) {
        let (Some(form), Some(window)) = (self.controller.form.clone(), self.parent()) else {
            return;
        };
        let sheet = new_project_sheet(&form, &self.tokens);
        let open = OpenSheet::present((sheet, Default::default()), &window, Some("name"));
        let actions = open.actions.clone();
        *self.sheet.borrow_mut() = Some(open);
        cx.spawn(async move |this, cx| {
            while let Ok(action) = actions.recv().await {
                let done = this.update(cx, |v, cx| v.new_project_action(&action, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }
    /// Reads the sheet back into the form. Returns true once the sheet has ended.
    fn new_project_action(&mut self, action: &str, cx: &mut Context<Self>) -> bool {
        let sheet = self.sheet.clone();
        let sheet = sheet.borrow();
        let Some(open) = sheet.as_ref() else {
            return true;
        };
        if let Some(form) = self.controller.form.as_mut() {
            form.name = open.text("name");
            form.fps = open.text("fps");
            form.duration = open.text("duration");
            if let Some(colour) = open.changed_colour("background") {
                form.background = colour;
            }
            let (width, height) = (open.text("width"), open.text("height"));
            match action {
                // The end of a size edit: a locked aspect moves the other side.
                "width" | "height" => {
                    let is_width = action == "width";
                    let draft = if is_width { width } else { height };
                    let current = if is_width { &form.width } else { &form.height };
                    if draft != *current {
                        let _ = form.edit_dimension(is_width, draft);
                    }
                    open.set_text("width", &form.width);
                    open.set_text("height", &form.height);
                }
                "link" => {
                    form.linked = form.linked.map(|linked| !linked);
                    if let Some(link) = open.sheet.buttons.get("link") {
                        crate::library_surface::appkit::show_link(link, form);
                    }
                }
                "output" | "masteringPeak" => {
                    let picked = open.popup("output").zip(open.popup("masteringPeak"));
                    if let Some((output, peak)) = picked {
                        let _ = form.choose_output(output, peak);
                    }
                    open.sheet.show_row("masteringPeak", form.output.hdr());
                }
                "resolution" => {
                    let _ =
                        form.choose_preset(open.popup("resolution").filter(|i| *i < PRESET_COUNT));
                    open.set_text("width", &form.width);
                    open.set_text("height", &form.height);
                }
                // Mid-edit, a locked size waits for the edit to end; an unlocked
                // one is taken as typed so Create tracks it. Create takes what
                // the fields show, even if Return beat the end of an edit.
                _ if (form.linked != Some(true) || action == "create")
                    && (width != form.width || height != form.height) =>
                {
                    let _ = form.edit_size(width, height);
                }
                _ => {}
            }
            open.enable("create", form.can_create());
        }
        match action {
            "cancel" => {
                drop(sheet);
                self.controller.escape();
                if let Some(open) = self.sheet.borrow_mut().take() {
                    open.close();
                }
                self.pump(cx);
                true
            }
            "create" => {
                drop(sheet);
                if self.controller.create().is_err() {
                    self.notice = Some("The project couldn’t be created.".into());
                }
                self.pump(cx);
                false
            }
            _ => false,
        }
    }
    fn show_rename(&mut self, id: String, cx: &mut Context<Self>) {
        use crate::dialogs::{DialogId, Field, NativePiece, Surface, WindowId};
        let (Some(draft), Some(window)) = (self.controller.rename.clone(), self.parent()) else {
            return;
        };
        let surface = Surface::sheet(
            DialogId(format!("rename:{id}")),
            WindowId("library".into()),
            "Rename Project",
            vec![Field::new(
                "name",
                "Name",
                NativePiece::TextField,
                vec![draft.text],
            )],
            "Rename",
        );
        let open = OpenSheet::present(
            crate::sheets::from_surface(&surface, &self.tokens),
            &window,
            Some("name"),
        );
        let actions = open.actions.clone();
        let sheet = Rc::new(open);
        cx.spawn(async move |this, cx| {
            while let Ok(action) = actions.recv().await {
                if action == "apply" || action == "cancel" {
                    let text = sheet.text("name");
                    sheet.close();
                    let _ = this.update(cx, |v, cx| {
                        if action == "apply" {
                            if let Some(rename) = v.controller.rename.as_mut() {
                                rename.text = text;
                            }
                            let _ = v.controller.commit_rename();
                        } else {
                            v.controller.escape();
                        }
                        v.pump(cx);
                    });
                    break;
                }
            }
        })
        .detach();
    }
    pub(crate) fn set_section(&mut self, section: Section, cx: &mut Context<Self>) {
        // Drop off-screen pending idle renders so the newly visible section's
        // cards render first; switching back re-queues any still missing.
        for job in self.idle_posters.drain(..) {
            self.idle_tried.remove(&job.id);
        }
        let mut query = self.controller.query.clone();
        query.section = section;
        self.notices = false;
        self.persist("projectsSection", section.key());
        let _ = self.controller.set_query(query);
        self.pump(cx);
    }
    pub(crate) fn place(&self) -> &Place {
        &self.place
    }
    /// Lists `place`'s projects. Nothing else in the app follows it.
    pub(crate) fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        self.persist(HOME_PLACE, place.key());
        self.place = place.clone();
        // An open Settings goes along.
        cx.defer(move |cx| {
            if crate::settings_window::is_open(cx) {
                crate::collab::settings::opened(place, false, cx);
            }
        });
        self.notices = false;
        self.follow_place(cx);
        cx.notify();
    }
    /// What the cloud says of the workspaces, or who is signed in, changed.
    /// `shown`: Home is what its window shows.
    pub(crate) fn workspaces_changed(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.follow_place(cx);
        self.notices &= self.controller.query.scope.is_some();
        if self.notices && shown && cx.active_window().is_some() {
            crate::collab::read_notices(cx);
        }
        cx.notify();
    }
    fn follow_place(&mut self, cx: &mut Context<Self>) {
        let scope = crate::collab::scope(&self.place, cx);
        if scope == self.controller.query.scope {
            return;
        }
        if let Some(Place::In(id)) = scope.as_ref().map(|scope| &scope.place)
            && let Some(workspace) = pm_cloud_client::wire::Uuid::new(id.as_str())
        {
            crate::library_sync::select(&workspace, cx);
        }
        let mut query = self.controller.query.clone();
        query.scope = scope;
        let _ = self.controller.set_query(query);
        self.pump(cx);
    }
    /// The workspace menu's rows and what each does (None, a separator).
    fn places(&self, cx: &App) -> Vec<Option<(String, PlaceChoice)>> {
        let Some(scope) = self.controller.query.scope.as_ref() else {
            return vec![];
        };
        let go = |label: String, place: Place| Some((label, PlaceChoice::Go(place)));
        let mut rows: Vec<_> = (scope.workspaces.iter())
            .map(|(id, name)| go(name.clone(), Place::In(id.clone())))
            .collect();
        if rows.is_empty() {
            rows.push(go(UNREAD.into(), Place::default()));
        }
        rows.extend([None, go(WITH_ME.into(), Place::WithMe), None]);
        if crate::collab::can_make_another(cx) {
            rows.push(Some(("New Workspace…".into(), PlaceChoice::New)));
        }
        rows.push(Some(("Workspace Settings…".into(), PlaceChoice::Settings)));
        rows
    }
    fn place_name(&self) -> Option<String> {
        let scope = self.controller.query.scope.as_ref()?;
        Some(match &scope.place {
            Place::In(id) => scope.name(id).unwrap_or(UNREAD).to_owned(),
            Place::WithMe => WITH_ME.into(),
        })
    }
    fn restore_shared(&mut self, id: String, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        // The answer may come at once, inside this view's update.
        cx.defer(move |cx| {
            let restore = move |cloud: &pm_cloud_client::Cloud| {
                cloud.restore_project(&crate::collab::id(&id)?)
            };
            crate::collab::run(cx, restore, move |answer, cx| {
                let _ = this.update(cx, |v, cx| match answer {
                    Ok(_) => v.say(None, cx),
                    Err(error) => v.say(Some(crate::collab::why(&error)), cx),
                });
                crate::collab::refresh(cx);
            });
        });
    }
    fn open_shared(&mut self, id: String, cx: &mut Context<Self>) {
        (self.sink)(Outbound::OpenShared(id), cx);
    }
    fn new_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.parent() else {
            return;
        };
        let (tokens, this) = (self.tokens.clone(), cx.entity().downgrade());
        // The sheet's answers arrive outside this view's update.
        cx.defer(move |cx| {
            crate::collab::team_sheet::open("", Default::default(), &window, &tokens, cx, move |place, cx| {
                let _ = this.update(cx, |v, cx| v.set_place(place, cx));
            });
        });
    }
    pub(crate) fn show_notices(&mut self, cx: &mut Context<Self>) {
        self.notices = true;
        crate::collab::read_notices(cx);
        // There may be some since the last read.
        crate::collab::refresh(cx);
        cx.notify();
    }
    fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        let mut query = self.controller.query.clone();
        query.sort = sort;
        self.persist("projectsSort", sort.key());
        let _ = self.controller.set_query(query);
        self.pump(cx);
    }
    fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.layout = layout;
        self.persist("projectsView", layout.key());
        if let Some(switch) = &self.view_switch {
            let index = json!(usize::from(layout == Layout::List));
            switch.update(cx, |s, cx| s.update(&index, &view_options(), false, cx));
        }
        cx.notify();
    }
    fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.controller.query.text {
            return;
        }
        let mut query = self.controller.query.clone();
        query.text = text;
        let _ = self.controller.set_query(query);
        self.pump(cx);
    }
    /// Permanently dismisses the Home sidebar's Aerolite offer card across
    /// windows and future launches.
    fn dismiss_aero_offer(&mut self, cx: &mut Context<Self>) {
        self.offer_closed = true;
        drop(
            self.kernel
                .state_transaction(pm_kernel::state::StateTransaction {
                    expected_revision: None,
                    ops: vec![pm_kernel::state::StateOp::Setting {
                        key: HOME_AEROLITE_OFFER_DISMISSED.into(),
                        value: Some(pm_model::Value::Bool(true)),
                    }],
                }),
        );
        let me = cx.entity_id();
        cx.defer(move |cx| {
            for editor in crate::entry::editors(cx) {
                let library = editor.read(cx).library.clone();
                if let Some(library) = library.filter(|l| l.entity_id() != me) {
                    library.update(cx, |v, cx| {
                        v.offer_closed = true;
                        cx.notify();
                    });
                }
            }
        });
        cx.notify();
    }
    /// One of v1's Home settings, through the kernel (off the main thread).
    fn persist(&self, key: &str, value: &str) {
        drop(
            self.kernel
                .state_transaction(pm_kernel::state::StateTransaction {
                    expected_revision: None,
                    ops: vec![pm_kernel::state::StateOp::Setting {
                        key: key.into(),
                        value: Some(pm_model::Value::String(value.into())),
                    }],
                }),
        );
    }
    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.native_content.get() && event.keystroke.key != "escape" {
            return;
        }
        let columns = match self.layout {
            Layout::Grid => self.columns.max(1) as isize,
            Layout::List => 1,
        };
        match event.keystroke.key.as_str() {
            "f" if event.keystroke.modifiers.secondary() => {
                if let Some(field) = &self.search {
                    field.read(cx).focus();
                }
            }
            "up" => self.controller.move_selection(-columns),
            "down" => self.controller.move_selection(columns),
            "left" if columns > 1 => self.controller.move_selection(-1),
            "right" if columns > 1 => self.controller.move_selection(1),
            "enter" => {
                if let Some(id) = self.controller.selected.clone() {
                    let _ = self
                        .controller
                        .double_click(&id, event.keystroke.modifiers.alt);
                }
            }
            "escape" if !self.controller.query.text.is_empty() => {
                self.clear_search(cx);
            }
            // v1: Escape leaves Home for the project behind it.
            "escape" => (self.sink)(Outbound::HideHome, cx),
            _ => return,
        }
        cx.stop_propagation();
        self.pump(cx);
    }
    pub(crate) fn clear_search(&mut self, cx: &mut Context<Self>) {
        if let Some(field) = &self.search {
            field.read(cx).clear_search();
        }
        self.set_text(String::new(), cx);
    }
    /// What can be done with `row`, as a menu's rows and, as they are numbered,
    /// what each does. `brief`: the card's "more" menu, which has no
    /// separators and no Open for the project this window already shows.
    fn row_options(&self, row: &Row, brief: bool) -> (Vec<Value>, Vec<Option<RowChoice>>) {
        let here = self.active.as_deref() == Some(row.id.as_str());
        let (mut options, mut chosen) = (vec![], vec![]);
        let scope = self.controller.query.scope.as_ref();
        let moves = scope.map(|scope| scope.moves(row)).unwrap_or_default();
        let shares = scope.is_some_and(|scope| scope.shares(row));
        let move_to = |options: &mut Vec<Value>, chosen: &mut Vec<Option<RowChoice>>| {
            if !moves.is_empty() {
                let to: Vec<_> = moves.iter().map(|(_, name)| json!({"label": name})).collect();
                options.push(json!({"label": "Move to Workspace", "children": to}));
                chosen.push(None);
                chosen.extend(moves.iter().map(|(id, _)| Some(RowChoice::Move(id.clone()))));
            }
        };
        for action in context_menu(row) {
            if action == Some(MenuAction::Trash) && shares {
                options.push(json!({"label": MenuAction::Share.label()}));
                chosen.push(Some(RowChoice::Share));
                move_to(&mut options, &mut chosen);
                if !brief {
                    options.push(json!({"separator": true}));
                    chosen.push(None);
                }
            }
            let Some(action) = action else {
                if !brief {
                    options.push(json!({"separator": true}));
                    chosen.push(None);
                }
                continue;
            };
            // v1: the project this window shows is already open here.
            let open = here && action == MenuAction::Open;
            if open && brief {
                continue;
            }
            options.push(match open {
                true => json!({"label": action.label(), "disabled": true}),
                false => json!({"label": action.label()}),
            });
            chosen.push(Some(RowChoice::Do(action)));
            if action == MenuAction::Share {
                move_to(&mut options, &mut chosen);
            }
        }
        (options, chosen)
    }
    fn do_with(&mut self, id: &str, choice: RowChoice, cx: &mut Context<Self>) {
        let _ = match choice {
            RowChoice::Do(action) => self.controller.menu(id, action),
            RowChoice::Move(to) if self.asks_to_move(id, &to, cx) => return,
            RowChoice::Move(to) => self.controller.move_to(id, &to),
            // Its window asks, as File ▸ Share… does there.
            RowChoice::Share => {
                crate::sharing::share_once_open(id, None, cx);
                self.controller.menu(id, MenuAction::Open)
            }
        };
        self.pump(cx);
    }
    /// A project moved to a workspace is there for everyone in it, once the
    /// person says so: one that is shared goes there as it is, another opens
    /// and is shared there. False where nothing can be shared, and it is only
    /// listed there.
    fn asks_to_move(&mut self, id: &str, to: &str, cx: &mut Context<Self>) -> bool {
        let (Some(window), Some(row)) = (self.parent(), self.controller.rows.iter().find(|r| r.id == id)) else {
            return false;
        };
        let at = crate::collab::person::At { window, tokens: self.tokens.clone() };
        let (weak, id) = (cx.entity().downgrade(), id.to_owned());
        let (title, shared) = (row.title(), row.kept.cloud.clone());
        crate::collab::sync::ask_to_move(&title, to, shared.is_some(), at, cx, move |workspace, cx| {
            if let Some(shared) = shared {
                let go = move |cloud: &pm_cloud_client::Cloud| {
                    cloud.move_project(&crate::collab::id(&shared)?, &workspace)
                };
                return crate::collab::run(cx, go, move |answer, cx| {
                    let _ = weak.update(cx, |v, cx| v.say(answer.err().map(|error| crate::collab::why(&error)), cx));
                    crate::collab::refresh(cx);
                });
            }
            crate::sharing::share_once_open(&id, Some(workspace), cx);
            let _ = weak.update(cx, |v, cx| v.do_with(&id, RowChoice::Do(MenuAction::Open), cx));
        })
    }
    fn row_menu(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.controller.rows.iter().find(|r| r.id == id) else {
            return;
        };
        let (options, chosen) = self.row_options(row, false);
        let this = cx.entity().downgrade();
        let choose = move |index: Option<usize>, cx: &mut App| {
            if let Some(choice) = index.and_then(|i| chosen.get(i).cloned().flatten()) {
                let _ = this.update(cx, |v, cx| v.do_with(&id, choice, cx));
            }
        };
        let project_id = row.id.clone();
        if let Some(owner) = self.slot_owner.as_ref().and_then(WeakEntity::upgrade)
            && owner.read(cx).extensions_listen()
        {
            let at = window.mouse_position();
            owner.update(cx, |v, cx| {
                v.extension_rows_menu(
                    vec![("home:context", json!({"projectId": project_id}))],
                    &options,
                    (at.x.into(), at.y.into()),
                    Box::new(choose),
                    cx,
                );
            });
        } else {
            crate::v4_native::menu(window, &options, cx, choose);
        }
    }
}
/// Development builds: an on-screen review runs a row's context-menu choice
/// (the NSMenu callback's body) without pressing a menu item.
#[cfg(debug_assertions)]
impl ProjectLibrary {
    /// The account menu's item `label`, as its NSMenu callback runs it.
    pub fn review_account_menu(&mut self, label: &str, cx: &mut Context<Self>) {
        let index = ACCOUNT_MENU
            .iter()
            .position(|item| item.is_some_and(|(l, _)| l == label));
        if let Some(index) = index {
            self.choose(Menu::Account, index, cx);
        }
    }
    pub fn review_row_menu(&mut self, name: &str, label: &str, cx: &mut Context<Self>) {
        let Some(row) = self.controller.rows.iter().find(|r| r.name == name) else {
            return;
        };
        let id = row.id.clone();
        let (options, chosen) = self.row_options(row, false);
        let labelled = |i: &usize| crate::v4_native::menu_item(&options, *i).is_some_and(|o| o["label"] == label);
        let choice = (0..chosen.len()).find(labelled).and_then(|i| chosen[i].clone());
        if let Some(choice) = choice {
            let _ = self.controller.select(&id);
            self.do_with(&id, choice, cx);
        }
    }
}
const PRESET_COUNT: usize = pm_builtins::RESOLUTIONS.len();
/// Space either side of Home's sheet content: the title, the controls and
/// the cards share this one inset.
pub(crate) const INSET: f32 = 24.;
/// The header row, and the height of what stands in it: the search pill and
/// the icon actions, with their glyph.
pub(crate) const HEADER: f32 = 48.;
/// The search pill is at most this wide, and leaves this much of the sheet
/// to the title and the actions.
pub(crate) const SEARCH_MAX: f32 = 360.;
pub(crate) const SEARCH_ROOM: f32 = 320.;
/// A cell of the grid/list switch.
const VIEW_CELL: (f32, f32) = (30., 24.);
/// Cards are this wide when four or more fit, and never narrower than the
/// least otherwise.
const CARD: f32 = 240.;
/// A card's round "more" button.
const MORE: f32 = 24.;
pub(crate) const CARD_LEAST: f32 = 160.;
/// Each project whose name another shares, numbered among them from 2 in the
/// order of their ids (which never change, so an edit renumbers nothing);
/// the first keeps its name as it is.
fn numbers(rows: &[Row]) -> std::collections::HashMap<String, usize> {
    let mut alike: std::collections::HashMap<String, Vec<&str>> = Default::default();
    for row in rows {
        alike.entry(row.title()).or_default().push(&row.id);
    }
    let mut numbers = std::collections::HashMap::new();
    for mut ids in alike.into_values().filter(|ids| ids.len() > 1) {
        ids.sort_unstable();
        for (n, id) in ids.into_iter().enumerate().skip(1) {
            numbers.insert(id.to_owned(), n + 1);
        }
    }
    numbers
}
/// A card's title, `fits` characters at most. Cut at its end it would read
/// like another title cut there ("Accept — Recovered — …" six times), so it
/// keeps its start and its end and drops the middle, which the others share.
fn fit_title(title: &str, titles: &[String], fits: usize) -> String {
    let chars: Vec<char> = title.chars().collect();
    if chars.len() <= fits {
        return title.to_owned();
    }
    let head: String = chars[..fits - 1].iter().collect();
    let alike = titles
        .iter()
        .any(|other| other != title && other.starts_with(&head));
    if !alike {
        return title.to_owned();
    }
    let keep = fits - 1;
    // The end tells them apart: most of the room goes to it.
    let start = keep / 4;
    let end = keep - start;
    format!(
        "{}…{}",
        chars[..start].iter().collect::<String>(),
        chars[chars.len() - end..].iter().collect::<String>()
    )
}
mod notices;

#[cfg(test)]
mod number_tests {
    use super::{Row, numbers};
    fn row(id: &str, name: &str) -> Row {
        Row {
            id: id.into(),
            name: name.into(),
            modified_ms: None,
            deleted_ms: None,
            trashed: false,
            summary: None,
            file: None,
            edited: false,
            open: false,
            kept: Default::default(),
            whereabouts: Default::default(),
        }
    }
    /// Acceptance run 20: four cards read "Run6 — Native". Each alike name
    /// after the first is numbered, by id, so an edit renumbers nothing.
    #[test]
    fn alike_names_are_numbered_and_others_are_not() {
        let rows = [
            row("Pd", "Run6 — Native"),
            row("Pb", "Run6 — Native — Native"),
            row("Pa", "Paper"),
            row("Pc", "Run6 — Native"),
            row("Pe", "Run6 — Native"),
        ];
        let n = numbers(&rows);
        // "— Native — Native" reads as "Run6 — Native" too (original_name).
        assert_eq!(n.get("Pb"), None, "the first by id keeps its name");
        assert_eq!(
            (n.get("Pc"), n.get("Pd"), n.get("Pe")),
            (Some(&2), Some(&3), Some(&4))
        );
        assert_eq!(n.get("Pa"), None);
        let mut edited = rows.clone();
        edited.reverse();
        assert_eq!(numbers(&edited), n, "the order cards stand in changes nothing");
    }
}
#[cfg(test)]
mod fit_title_tests {
    #[test]
    fn titles_a_cut_makes_alike_keep_their_ends() {
        let titles: Vec<String> = [
            "Accept — Recovered — Native",
            "Accept — Recovered — Native — Native 3",
            "Accept — Recovered — Native 2",
            "Paper",
        ]
        .map(String::from)
        .to_vec();
        let a = super::fit_title(&titles[1], &titles, 20);
        let b = super::fit_title(&titles[2], &titles, 20);
        assert_ne!(a, b);
        assert!(a.ends_with("Native 3") && a.contains('…'), "{a}");
        assert!(b.ends_with("Native 2"), "{b}");
        // Short or alone: as it is (the card cuts its end if it must).
        assert_eq!(super::fit_title("Paper", &titles, 20), "Paper");
        let alone = ["A long title nobody else shares at all".to_owned()];
        assert_eq!(super::fit_title(&alone[0], &alone, 20), alone[0]);
    }
}
/// A moment as the system writes a short day and time ("Nov 14, 11:12 PM").
#[cfg(target_os = "macos")]
fn exact_time(at_ms: i64) -> String {
    use objc2_foundation::{NSDate, NSDateFormatter, NSString};
    let formatter = NSDateFormatter::new();
    formatter.setLocalizedDateFormatFromTemplate(&NSString::from_str("MMMdjmm"));
    formatter
        .stringFromDate(&NSDate::dateWithTimeIntervalSince1970(at_ms as f64 / 1000.))
        .to_string()
}
#[cfg(target_os = "linux")]
fn exact_time(at_ms: i64) -> String {
    use crate::platform::{Date, date};
    date(Date::ShortTime, at_ms.div_euclid(1000))
}
/// The grid/list switch's segments: a symbol each, the name as its tip.
fn view_options() -> Vec<Value> {
    vec![
        json!({"label": "Grid", "symbol": "square.grid.2x2"}),
        json!({"label": "List", "symbol": "list.bullet"}),
    ]
}
impl ProjectLibrary {
    fn motion(&mut self) -> &mut pm_shell::motion::Motion<u64> {
        &mut self.motion
    }
    /// A sidebar row: symbol, label, trailing count.
    fn nav_row<'a>(
        &self,
        kit: &Kit,
        id: &'static str,
        (mark, label): (impl Into<pm_shell::kit::RowMark<'a>>, String),
        count: Option<usize>,
        selected: bool,
    ) -> Stateful<Div> {
        kit.nav_row(id, mark, label, count, selected)
            .debug_selector(|| id.into())
    }
    /// The sidebar's first row while signed in: whose projects are listed,
    /// and the menu that changes it.
    fn place_row(&self, kit: &Kit, name: String) -> Stateful<Div> {
        let t = &kit.t;
        let open = self.menu == Some(Menu::Places);
        kit.wash(
            div()
                .id("home-workspace")
                .debug_selector(|| "home-workspace".into())
                .flex()
                .flex_none()
                .items_center()
                .h(px(t.metrics.nav_row - t.metrics.list_gap))
                .mb(px(t.space.md))
                .px(px(t.space.md))
                .gap(px(t.space.sm))
                .rounded(px(t.space.md))
                .role(Role::Button)
                .tab_index(0)
                .aria_label(format!("Workspace: {name}"))
                .when(open, |d| d.bg(ink(t.colors.text, t.translucency.selected)))
                .text_size(px(t.text_size.base))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(16.))
                .text_color(rgb(t.colors.text))
                .child(div().min_w_0().truncate().child(name))
                .child(kit.symbol("composer.chevron", 12., Weight::Regular, t.colors.muted)),
            kit::key("home-workspace"),
            t.space.md,
        )
    }
    /// The sidebar's foot on Free, above the account: Aerolite and the plan the
    /// backend offers, its button straight to Checkout; once dismissed, never
    /// shown again. Nothing when signed out (the Sign In row), on a plan, or
    /// before the plans are read; nor in another workspace than the one the
    /// button buys for.
    fn aero_offer(
        &self,
        kit: &Kit,
        account: &Value,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let billing = &account["billing"];
        let plan = billing["plans"][0]["name"].as_str()?;
        let dismissed = self.offer_closed
            || self
                .kernel
                .state()
                .settings
                .get(HOME_AEROLITE_OFFER_DISMISSED)
                == Some(&pm_model::Value::Bool(true));
        if dismissed
            || account["signedIn"] != true
            || billing["state"] != "ready"
            || billing["subscribed"] != false
            || !self.controller.query.scope.as_ref().is_none_or(|scope| scope.in_first())
        {
            return None;
        }
        let t = &kit.t;
        let pad = t.space.md;
        // Concentric with its button: the card's corner is the button's
        // plus the padding between them.
        let corner = t.metrics.control_radius + pad;
        let scale = window.scale_factor();
        let card_bg = linear_gradient(
            180.,
            linear_color_stop(rgb(pm_shell::brand::AEROLITE_DEEP), 0.),
            linear_color_stop(rgb(pm_shell::brand::AEROLITE_NIGHT), 0.58),
        )
        .color_space(ColorSpace::Oklab);
        Some(
            div()
                .id("home-aero-offer")
                .debug_selector(|| "home-aero-offer".into())
                .role(Role::Group)
                .aria_label(format!("Aero, your editing agent. Get {plan}."))
                .relative()
                .mx(px(t.space.xs))
                .mb(px(t.space.sm))
                .p(px(pad))
                .flex()
                .flex_col()
                .gap(px(t.space.xs))
                // Paper Powermove Aerolite Night Zenith + Sky-Blue surface.
                .rounded(px(corner))
                .bg(card_bg)
                .border_1()
                .border_color(ink(pm_shell::brand::AEROLITE_SKY, 0.28))
                .child(
                    div()
                        .pr(px(t.metrics.hit))
                        .child(pm_shell::brand::aerolite_wordmark(22., scale)),
                )
                .child(
                    div()
                        .pr(px(t.metrics.hit))
                        .text_role(t, Text::Caption)
                        .text_color(ink(pm_shell::brand::AEROLITE_TINT, 0.78))
                        .child("Your editing agent, with inference included."),
                )
                .child(
                    div()
                        .id("home-aero-offer-get")
                        .debug_selector(|| "home-aero-offer-get".into())
                        .role(Role::Button)
                        .aria_label(format!("Get {plan}"))
                        .tab_index(0)
                        .mt(px(t.space.xs))
                        .w_full()
                        .h(px(t.metrics.row))
                        .rounded(px(t.metrics.control_radius))
                        .bg(rgb(pm_shell::brand::AEROLITE_SKY))
                        .hover_style(|s| s.bg(rgb(pm_shell::brand::AEROLITE_LIGHT)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_role(t, Text::Label)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(pm_shell::brand::AEROLITE_NIGHT))
                        .child(format!("Get {plan}"))
                        .on_click(cx.listener(|_, _, _, cx| crate::cloud::subscribe_offered(cx))),
                )
                .child(
                    // Dismiss permanently, in the corner.
                    div()
                        .absolute()
                        .top(px(t.space.xs))
                        .right(px(t.space.xs))
                        .child(
                            kit.icon_button("home-aero-offer-close", "xmark", "Dismiss", false)
                                .on_click(cx.listener(|v, _, _, cx| v.dismiss_aero_offer(cx))),
                        ),
                )
                .into_any_element(),
        )
    }
    /// Opens a button's menu: the system's, hanging from the button (the
    /// account row's above it, at the sidebar's foot).
    fn open_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        let control = match menu {
            Menu::Row => self
                .menu_row
                .as_ref()
                .and_then(|id| self.row_anchors.borrow().get(id).copied()),
            _ => self.anchors.borrow().get(&menu).copied(),
        };
        let Some(control) = control else {
            return;
        };
        let place = match menu {
            Menu::Account => crate::v4_native::Place::Above(control),
            Menu::Sort | Menu::Places | Menu::Row => crate::v4_native::Place::Below(control),
        };
        let options: Vec<Value> = match menu {
            Menu::Sort => [Sort::Recent, Sort::Name]
                .into_iter()
                .map(|sort| json!({"label": sort.label(), "checked": sort == self.controller.query.sort}))
                .collect(),
            Menu::Places => self
                .places(cx)
                .into_iter()
                .map(|row| match row {
                    Some((label, PlaceChoice::Go(place))) => {
                        json!({"label": label, "checked": self.stands_in(&place)})
                    }
                    Some((label, _)) => json!({"label": label}),
                    None => json!({"separator": true}),
                })
                .collect(),
            Menu::Account => ACCOUNT_MENU
                .iter()
                .map(|item| match item {
                    Some((label, command)) => json!({"label": label, "id": command}),
                    None => json!({"separator": true}),
                })
                .collect(),
            Menu::Row => self.more().0,
        };
        self.menu = Some(menu);
        cx.notify();
        let this = cx.entity();
        crate::v4_native::menu_at(window, &options, place, cx, move |index, cx| {
            this.update(cx, |v, cx| {
                if let Some(index) = index {
                    v.choose(menu, index, cx);
                }
                v.menu = None;
                v.menu_row = None;
                cx.notify();
            });
        });
    }
    /// A header action: an icon alone, no fill at rest, a wash under the
    /// pointer, a deeper one while pressed; its name and shortcut in the tip.
    fn header_action(
        kit: &Kit,
        id: &'static str,
        symbol: &str,
        label: &'static str,
        tip: &'static str,
    ) -> Stateful<Div> {
        kit.icon_button(id, symbol, tip, false)
            .aria_label(label)
            .debug_selector(move || id.into())
    }
    /// What the open "more" menu offers.
    fn more(&self) -> (Vec<Value>, Vec<Option<RowChoice>>) {
        let row = self.menu_row.as_ref().and_then(|id| self.controller.rows.iter().find(|r| &r.id == id));
        row.map(|row| self.row_options(row, true)).unwrap_or_default()
    }
    fn stands_in(&self, place: &Place) -> bool {
        self.controller.query.scope.as_ref().is_some_and(|s| s.place == *place)
    }
    /// Runs the item at `index` of `menu`.
    fn choose(&mut self, menu: Menu, index: usize, cx: &mut Context<Self>) {
        match menu {
            Menu::Places => match self.places(cx).into_iter().nth(index).flatten() {
                Some((_, PlaceChoice::Go(place))) => self.set_place(place, cx),
                Some((_, PlaceChoice::New)) => self.new_workspace(cx),
                Some((_, PlaceChoice::Settings)) => {
                    // The page stands where Home does.
                    let place = self.controller.query.scope.as_ref().map(|s| s.place.clone());
                    cx.defer(move |cx| {
                        crate::collab::settings::stand_on(&place.unwrap_or_default(), cx)
                    });
                    (self.sink)(Outbound::Command("workspaceSettings"), cx)
                }
                None => {}
            },
            Menu::Sort => {
                if let Some(sort) = [Sort::Recent, Sort::Name].get(index) {
                    self.set_sort(*sort, cx);
                }
            }
            Menu::Account => {
                if let Some(Some((_, command))) = ACCOUNT_MENU.get(index) {
                    (self.sink)(Outbound::Command(command), cx);
                }
            }
            Menu::Row => {
                let choice = self.more().1.into_iter().nth(index).flatten();
                if let (Some(id), Some(choice)) = (self.menu_row.clone(), choice) {
                    let _ = self.controller.select(&id);
                    self.do_with(&id, choice, cx);
                }
            }
        }
    }
    /// A poster was written for `id`: its card reads it from the cache again.
    pub fn poster_written(&mut self, id: &str, cx: &mut Context<Self>) {
        self.posters_read.remove(id);
        self.posters_started
            .retain(|(started, stamp)| started != id || *stamp != i64::MIN);
        cx.notify();
    }
    /// A project's poster and last-frame were cleared (e.g. after Don't Save):
    /// drop any cached thumbnail so Home re-renders from the saved project.
    pub fn poster_forgotten(&mut self, id: &str, cx: &mut Context<Self>) {
        self.thumbs.remove(id);
        self.posters_read.remove(id);
        self.posters_started.retain(|(project, _)| project != id);
        self.idle_tried.remove(id);
        self.idle_failed.remove(id);
        self.missing_media.remove(id);
        self.flat.remove(id);
        self.blank.remove(id);
        cx.notify();
    }
    /// Home shows again: posters written since (a project saved or closed in
    /// any window) are read from the cache once more, and any missing or
    /// previously failed posters are retried.
    pub fn show_posters(&mut self, source: ThumbnailSource) {
        self.thumbnails = Some(source);
        self.posters_read.clear();
        self.posters_started.retain(|(id, stamp)| *stamp != i64::MIN && absent(id).is_none());
        self.idle_posters.clear();
        self.idle_tried.clear();
        self.idle_failed.clear();
    }
    /// A project's thumbnail: the one v1 stored with it (a data URL, decoded
    /// once per source), else Home's own poster frame (`crate::poster`). A
    /// poster is read from the cache off the main thread on first sight, and
    /// rendered (also off the main thread) when the cache has none or an older
    /// one. Until it arrives the card shows its placeholder, then the image
    /// fades in.
    fn thumbnail(&mut self, row: &Row, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        // Only the cloud has it: the picture that was sent with it.
        if absent(&row.id).is_some() {
            return self.sent_picture(row, cx);
        }
        if let Some(source) = row.summary.as_ref().and_then(|s| s.thumbnail.as_deref()) {
            if let Some((length, Some(image))) = self.thumbs.get(&row.id)
                && *length == source.len()
            {
                return Some(image.clone());
            }
            let image = source
                .strip_prefix("data:image/")
                .and_then(|rest| rest.split_once(";base64,"))
                .and_then(|(kind, data)| {
                    let format = match kind {
                        "jpeg" | "jpg" => ImageFormat::Jpeg,
                        "png" => ImageFormat::Png,
                        "webp" => ImageFormat::Webp,
                        _ => return None,
                    };
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .ok()?;
                    Some(Arc::new(Image::from_bytes(format, bytes)))
                });
            if let Some(image) = image {
                self.thumbs
                    .insert(row.id.clone(), (source.len(), Some(image.clone())));
                return Some(image);
            }
        }
        let cached = self.thumbs.get(&row.id).cloned();
        let image = cached.as_ref().and_then(|(_, image)| image.clone());
        let Some(source) = &self.thumbnails else {
            return image;
        };
        let (id, stamp) = (row.id.clone(), row.modified_ms.unwrap_or(0));
        let (file, stamp_file) = crate::poster::files(&source.dir, &id);
        // What a poster render needs, so drawing one at idle can borrow the view.
        let (renderer, dir) = (source.renderer.clone(), source.dir.clone());
        let published = source.published.clone();
        if !self.posters_read.contains(&id) {
            if self.posters_started.insert((id.clone(), i64::MIN)) {
                cx.spawn(async move |this, cx| {
                    let read = cx
                        .background_executor()
                        .spawn(async move {
                            // An older format may hold the Media Offline card
                            // or a discarded unsaved frame: none is shown, and
                            // one is drawn again from the saved project.
                            let current = crate::poster::stamp(&stamp_file)
                                .filter(|_| crate::poster::current_format(&stamp_file));
                            let (stamp, _) = current?;
                            let missing = file.with_extension("missing").exists();
                            let blank = crate::poster::blank(&stamp_file);
                            Some((stamp, std::fs::read(file).ok()?, missing, blank))
                        })
                        .await;
                    let _ = this.update(cx, |v, cx| {
                        v.posters_read.insert(id.clone());
                        if let Some((stamp, png, missing, blank)) = read {
                            v.mark_missing(&id, missing);
                            // The one already shown stays as it is.
                            let shown = v.thumbs.get(&id).map(|(at, _)| *at as i64);
                            if shown != Some(stamp) {
                                v.take_poster(id, stamp, png, blank);
                            }
                        } else {
                            // No current poster on disk: drop any stale in-memory
                            // entry so a fresh poster is rendered.
                            v.thumbs.remove(&id);
                            v.missing_media.remove(&id);
                            v.flat.remove(&id);
                            v.blank.remove(&id);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            return image;
        }
        // Taken by this build at or after the project last changed on disk.
        let fresh = cached.as_ref().is_some_and(|(at, image)| {
            image.is_some() && *at as i64 != crate::poster::STALE && *at as i64 >= stamp
        });
        let is_active = self.active.as_deref() == Some(id.as_str()) && renderer.is_some();
        // Missing, stale (from another build), or older than the project's last
        // edit: drawn at idle from its stored version, including trashed
        // projects and projects open in another window (PM-285).
        if !fresh && !is_active && self.idle_tried.insert(id.clone()) {
            let size = row.dimensions().unwrap_or((1920, 1080));
            let duration = row.summary.as_ref().and_then(|s| s.duration_seconds);
            self.idle_posters.push_back(IdlePosterJob {
                id: id.clone(),
                size,
                duration,
                stamp,
                file: row.file.clone(),
            });
            self.next_idle_poster(cx);
        } else if !self.idle_running && !self.idle_posters.is_empty() {
            self.next_idle_poster(cx);
        }
        if !fresh
            && is_active
            && let Some(renderer) = renderer
            && self.posters_started.insert((id.clone(), stamp))
        {
            let size = row.dimensions().unwrap_or((1920, 1080));
            let duration = row.summary.as_ref().and_then(|s| s.duration_seconds);
            let taken = crate::poster::now_ms().max(stamp);
            cx.spawn(async move |this, cx| {
                let poster = id.clone();
                let png = cx
                    .background_executor()
                    .spawn(async move {
                        let png = crate::poster::write(&renderer, published, &dir, &poster, taken, size, duration)?;
                        Some((png, crate::poster::blank(&crate::poster::files(&dir, &poster).1)))
                    })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if let Some((png, blank)) = png {
                        v.idle_failed.remove(&id);
                        v.mark_missing(&id, crate::mcp_services::poster_missed_media(&id));
                        v.take_poster(id, taken, png, blank);
                    } else {
                        v.idle_failed.insert(id);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        image
    }
    fn shape_of(&self, row: &Row) -> Option<(u32, u32)> {
        row.dimensions().or_else(|| self.sent_sizes.get(&row.id).copied())
    }
    /// The picture the cloud has of a project that isn't here; the one before,
    /// while a newer one comes.
    fn sent_picture(&mut self, row: &Row, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let shown = self.thumbs.get(&row.id).cloned();
        let image = shown.as_ref().and_then(|(_, image)| image.clone());
        let scope = self.controller.query.scope.as_ref();
        let of = scope.and_then(|scope| scope.shared.iter().find(|one| Some(one.id.as_str()) == absent(&row.id)));
        let sent = of.and_then(|one| Some((one.picture.clone()?, pm_cloud_client::wire::Uuid::new(&*one.id)?)));
        let (Some((picture, project)), Some(source)) = (sent, &self.thumbnails) else {
            return image;
        };
        let stamp = kit::key(&picture) as usize;
        if shown.is_none_or(|(at, _)| at != stamp) && self.posters_started.insert((row.id.clone(), stamp as i64)) {
            let (this, id, dir) = (cx.entity().downgrade(), row.id.clone(), source.dir.clone());
            cx.defer(move |cx| {
                crate::collab::picture::read(dir, project, picture, cx, move |jpeg, cx| {
                    let _ = this.update(cx, |v, cx| {
                        if let Some(jpeg) = jpeg {
                            v.take_poster(id, stamp as i64, jpeg, None);
                            cx.notify();
                        }
                    });
                });
            });
        }
        image
    }
    /// Shows `png` as `id`'s card picture (stamped `stamp`), fading in, with
    /// what it is: a flat one says why on it only when the project has no
    /// layer that can show (`blank`) or its media is missing.
    fn take_poster(&mut self, id: String, stamp: i64, png: Vec<u8>, blank: Option<bool>) {
        if crate::poster::has_content(&png) {
            self.flat.remove(&id);
        } else {
            self.flat.insert(id.clone());
        }
        if blank == Some(true) {
            self.blank.insert(id.clone());
        } else {
            self.blank.remove(&id);
        }
        let fade = kit::key(&format!("poster-{id}"));
        let format = match png.starts_with(&[0xff, 0xd8]) {
            true => ImageFormat::Jpeg,
            false => ImageFormat::Png,
        };
        // Nothing else here says what shape one the cloud alone has is.
        if absent(&id).is_some() && let Some(size) = crate::poster::size_of(&png) {
            self.sent_sizes.insert(id.clone(), size);
        }
        self.thumbs.insert(id, (stamp as usize, Some(Arc::new(Image::from_bytes(format, png)))));
        self.motion
            .values
            .borrow_mut()
            .insert(fade, pm_design::motion::Animated::unit(0.));
    }
    /// Draws the next waiting poster (one at a time, a short moment after the
    /// last, while Home shows and nothing is opening): the project's stored
    /// version is read from the library and drawn from a publication registered
    /// nowhere, so the project is not opened, edited or redated.
    fn next_idle_poster(&mut self, cx: &mut Context<Self>) {
        if self.idle_running || self.controller.opening().is_some() {
            return;
        }
        let Some(source) = &self.thumbnails else {
            return;
        };
        let Some(factory) = source.factory.clone() else {
            return;
        };
        let Some(job) = self.idle_posters.pop_front() else {
            return;
        };
        let (dir, profile) = (source.dir.clone(), source.profile.clone());
        let kernel = self.kernel.clone();
        self.idle_running = true;
        cx.spawn(async move |this, cx| {
            // Brief breath so Home's layout and transitions stay responsive.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let opening = this
                .update(cx, |v, _| {
                    if v.controller.opening().is_some() {
                        v.idle_posters.push_front(job.clone());
                        v.idle_running = false;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(true);
            if opening {
                return;
            }
            let Some(renderer) = this.update(cx, |_, _| factory(&job.id)).ok().flatten() else {
                crate::diag::line(serde_json::json!({"poster": job.id, "renderer": "none"}));
                let _ = this.update(cx, |v, cx| {
                    v.idle_running = false;
                    v.idle_failed.insert(job.id.clone());
                    cx.notify();
                    v.next_idle_poster(cx);
                });
                return;
            };
            let poster = job.id.clone();
            let size = job.size;
            let duration = job.duration;
            let file = job.file.clone();
            let taken = crate::poster::now_ms().max(job.stamp);
            let png = cx
                .background_executor()
                .spawn(async move {
                    let published = match pm_kernel::LibraryStore::open(&profile).load(&poster) {
                        Ok(Some(stored)) => {
                            Arc::new(pm_kernel::detached_publication(&poster, stored.project))
                        }
                        other => {
                            let from_file = file.as_deref().and_then(|path| {
                                let opened = pm_kernel::project_io::open_project_deferred(
                                    path,
                                    pm_kernel::project_io::OpenOptions { verify_media: false },
                                )
                                .ok()?;
                                let root = opened.document.root()?.to_value();
                                Some(Arc::new(pm_kernel::detached_publication(&poster, root)))
                            });
                            match from_file.or_else(|| kernel.published(&poster)) {
                                Some(published) => published,
                                None => {
                                    crate::diag::line(serde_json::json!({"poster": poster, "load": format!("{other:?}").chars().take(300).collect::<String>()}));
                                    return None;
                                }
                            }
                        }
                    };
                    let png = crate::poster::write(
                        &renderer,
                        Some(published),
                        &dir,
                        &poster,
                        taken,
                        size,
                        duration,
                    )?;
                    Some((png, crate::poster::blank(&crate::poster::files(&dir, &poster).1)))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.idle_running = false;
                if png.is_none() {
                    v.idle_failed.insert(job.id.clone());
                    cx.notify();
                }
                if let Some((png, blank)) = png {
                    v.idle_failed.remove(&job.id);
                    v.mark_missing(&job.id, crate::mcp_services::poster_missed_media(&job.id));
                    v.take_poster(job.id.clone(), taken, png, blank);
                    cx.notify();
                }
                v.next_idle_poster(cx);
            });
        })
        .detach();
    }
    /// Click selects; double-click (or Return) opens, ⌥ in a new window;
    /// right-click selects and shows the row's menu.
    fn interactive(&self, d: Stateful<Div>, id: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        d.on_click({
            let id = id.to_owned();
            cx.listener(move |v, event: &ClickEvent, window, cx| {
                window.focus(&v.focus, cx);
                let _ = v.controller.select(&id);
                if event.click_count() >= 2 {
                    let _ = v.controller.double_click(&id, event.modifiers().alt);
                }
                v.pump(cx);
            })
        })
        .on_mouse_down(MouseButton::Right, {
            let id = id.to_owned();
            cx.listener(move |v, _, window, cx| {
                let _ = v.controller.select(&id);
                v.row_menu(id.clone(), window, cx);
            })
        })
    }
    /// A card's line of facts. Cards whose titles repeat tell apart: the
    /// edit (or, in the Trash, the deletion) is the exact day and time
    /// ("Edited Nov 14, 11:12 PM") instead of "15 h ago", and the length
    /// follows when it is known.
    fn mark_missing(&mut self, id: &str, missing: bool) {
        if missing {
            self.missing_media.insert(id.to_owned());
        } else {
            self.missing_media.remove(id);
        }
    }
    /// The card's second line: when and what, that media is missing (quietly,
    /// as the Project grid says it), and which copy it is when its name and
    /// the rest would read the same as another card's.
    fn facts(&self, row: &Row, now: i64) -> String {
        let mut facts = self.told_apart(row, now);
        if self.missing_media.contains(&row.id) {
            facts.push_str(" · Media missing");
        }
        facts
    }
    /// The project's name as its card shows it: numbered among projects of
    /// the same name.
    fn shown_title(&self, row: &Row) -> String {
        match self.numbers.get(&row.id) {
            Some(n) => format!("{} ({n})", row.title()),
            None => row.title(),
        }
    }
    fn told_apart(&self, row: &Row, now: i64) -> String {
        let facts = row.facts(now);
        if !self.repeated.contains(&row.title()) {
            return facts;
        }
        let (verb, at) = if row.trashed {
            ("Deleted", row.deleted_ms.or(row.modified_ms))
        } else {
            ("Edited", row.modified_ms)
        };
        let facts = match at {
            Some(at) => facts.replacen(
                &format!("{verb} {}", ago(Some(at), now)),
                &format!("{verb} {}", exact_time(at)),
                1,
            ),
            None => facts,
        };
        match row.length() {
            Some(length) => format!("{facts} · {length}"),
            None => facts,
        }
    }
    /// v1's tag beside the name: Active (this window) or Open (elsewhere).
    fn tag(&self, row: &Row) -> Option<&'static str> {
        if row.trashed {
            None
        } else if self.active.as_deref() == Some(row.id.as_str()) {
            Some("Active")
        } else if row.open {
            Some("Open")
        } else {
            None
        }
    }
    /// The frame a project shows in: its thumbnail, or, when the library has
    /// none, an empty canvas in the composition's own shape (wide, square or
    /// tall reads at a glance). A hairline of pure ink keeps a bright or dark
    /// frame apart from the sheet.
    fn frame(
        &self,
        kit: &Kit,
        thumbnail: Option<Arc<Image>>,
        dimensions: Option<(u32, u32)>,
        radius: f32,
        fade: f32,
        (width, height): (f32, f32),
    ) -> Div {
        let t = &kit.t;
        let dark = t.scheme == pm_design::Scheme::Dark;
        let outline = |radius: f32| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .shadow(vec![BoxShadow {
                    color: ink(if dark { 0xffffff } else { 0x000000 }, 0.1).into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(0.5),
                    inset: true,
                }])
        };
        let frame = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .overflow_hidden()
            .w(px(width))
            .h(px(height));
        match thumbnail {
            // The whole picture in the composition's own shape, on the
            // viewer's ground where its shape leaves room.
            Some(image) => frame
                .bg(rgb(t.colors.viewer))
                .child({
                    // A clip is a rectangle, so a picture that reaches the
                    // frame's corners carries the frame's radius itself; one
                    // that stands clear of them keeps its square corners.
                    let (w, h) = dimensions.unwrap_or((16, 9));
                    let aspect = w.max(1) as f32 / h.max(1) as f32;
                    let clear_x = (width - height * aspect).max(0.) / 2.;
                    let clear_y = (height - width / aspect).max(0.) / 2.;
                    let picture = img(ImageSource::Image(image))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .opacity(fade.clamp(0., 1.));
                    if clear_x < radius && clear_y < radius {
                        picture.rounded(px(radius))
                    } else {
                        picture
                    }
                })
                .child(outline(radius)),
            None => {
                let (w, h) = dimensions.unwrap_or((16, 9));
                let aspect = (w.max(1) as f32 / h.max(1) as f32).clamp(0.25, 4.);
                // The canvas takes 56 % of the frame's height, or of its
                // width when it is wider than the frame itself.
                let canvas = div()
                    .relative()
                    .rounded(px(t.radius.xs))
                    .bg(rgb(t.colors.viewer))
                    .child(outline(t.radius.xs));
                frame
                    .bg(ink(t.colors.text, t.translucency.hover))
                    .child(if aspect > 16. / 9. {
                        canvas.w(relative(0.56)).map(|mut d| {
                            d.style().aspect_ratio = Some(aspect);
                            d
                        })
                    } else {
                        canvas.h(relative(0.56)).map(|mut d| {
                            d.style().aspect_ratio = Some(aspect);
                            d
                        })
                    })
            }
        }
    }
    /// Under the poster: the name, with a small mark when the project is
    /// open (the accent when it is this window's), over one line of facts.
    fn caption(&self, kit: &Kit, row: &Row, facts: &str, width: f32) -> Div {
        let t = &kit.t;
        let c = &t.colors;
        // About how many characters of a title fit the card.
        let fits = (width / (t.typography.title * 0.55)).floor().max(8.) as usize;
        let title = fit_title(&self.shown_title(row), &self.titles, fits);
        let active = self.active.as_deref() == Some(row.id.as_str());
        div()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.sm))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_role(t, Text::Title)
                            .text_color(rgb(c.text))
                            .child(title),
                    )
                    .children(self.tag(row).map(|_| {
                        div()
                            .flex_none()
                            .size(px(t.space.sm))
                            .rounded_full()
                            .bg(if active {
                                rgb(c.accent)
                            } else {
                                ink(c.text, t.translucency.faint)
                            })
                    })),
            )
            .child(
                div()
                    .truncate()
                    .text_role(t, Text::Caption)
                    .font_features(kit::tabular())
                    .text_color(rgb(c.muted))
                    .child(facts.to_string()),
            )
    }
    /// A project is a framed page with its poster on it, and the name and
    /// facts under it. Every card has one shape; a project with no poster
    /// yet is an empty page that says its size.
    fn card(
        &mut self,
        kit: &Kit,
        row: &Row,
        (width, height): (f32, f32),
        now: i64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = &kit.t;
        let c = &t.colors;
        let selected = self.controller.selected.as_ref() == Some(&row.id);
        let facts = self.facts(row, now);
        let thumbnail = self.thumbnail(row, cx);
        let fade = kit.animate(
            kit::key(&format!("poster-{}", row.id)),
            1.,
            Some(Preset::Show),
        );
        let hover = kit::key(&format!("card-{}", row.id));
        let over = kit.hovered(hover);
        // v1's card: the picture fills a rounded frame with a hairline inside
        // its edge. Under the pointer the edge firms up and the frame lifts
        // off the sheet; selected, the edge is a ring of ink.
        let inner = t.radius.lg;
        let place = (width, (width * 9. / 16.).round());
        let (w, h) = self.shape_of(row).unwrap_or((16, 9));
        let aspect = w.max(1) as f32 / h.max(1) as f32;
        // A picture in the frame's own shape fills it; any other stands
        // whole on the viewer's ground.
        let fills = (aspect / (place.0 / place.1) - 1.).abs() < 0.03;
        let tr = t.translucency;
        let page = div()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .rounded(px(inner))
            .map(|page| match thumbnail {
                // A flat picture: its colour, and on it what it is, when
                // that is known: no layer that can show, or media missing.
                // A project with a layer that shows never says Blank.
                Some(image)
                    if self.flat.contains(&row.id)
                        && (self.missing_media.contains(&row.id) || self.blank.contains(&row.id)) =>
                {
                    let (symbol, says) = if self.missing_media.contains(&row.id) {
                        ("photo.badge.exclamationmark", "Media missing")
                    } else {
                        ("rectangle.dashed", "Blank")
                    };
                    page.relative().bg(rgb(c.viewer)).child(
                        img(ImageSource::Image(image))
                            .absolute()
                            .size_full()
                            .object_fit(if fills {
                                ObjectFit::Cover
                            } else {
                                ObjectFit::Contain
                            })
                            .when(fills, |picture| picture.rounded(px(inner))),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(t.space.xs))
                            .text_role(t, Text::Caption)
                            .text_color(ink(c.text, tr.faint))
                            .child(kit.symbol(
                                symbol,
                                t.metrics.symbol_toolbar,
                                Weight::Regular,
                                c.secondary,
                            ))
                            .child(says),
                    )
                }
                Some(image) => page.bg(rgb(c.viewer)).child(
                    img(ImageSource::Image(image))
                        .size_full()
                        .object_fit(if fills {
                            ObjectFit::Cover
                        } else {
                            ObjectFit::Contain
                        })
                        .when(fills, |picture| picture.rounded(px(inner)))
                        .opacity(fade.clamp(0., 1.)),
                ),
                // No picture: while its poster is on its way, a faint
                // picture glyph (never a bare grey page); once none could
                // be drawn, say so.
                None => page.bg(rgb(c.fill)).child(
                    div()
                        .text_role(t, Text::Caption)
                        .text_color(ink(c.text, tr.faint))
                        .map(|d| {
                            if self.idle_failed.contains(&row.id) {
                                d.child("No Preview")
                            } else {
                                d.opacity(0.5).child(kit.symbol(
                                    if absent(&row.id).is_some() {
                                        "icloud.and.arrow.down"
                                    } else {
                                        "photo"
                                    },
                                    t.metrics.symbol_toolbar,
                                    Weight::Regular,
                                    c.secondary,
                                ))
                            }
                        }),
                ),
            });
        // Under the pointer: a round "more" button at the page's top
        // trailing corner, on a scrim so it reads over any poster. It opens
        // our menu with the row's actions; a right-click keeps the system's.
        let open = self.menu == Some(Menu::Row) && self.menu_row.as_ref() == Some(&row.id);
        let reveal = if open { 1. } else { over.clamp(0., 1.) };
        let more = (reveal > 0.01).then(|| {
            let id = row.id.clone();
            let anchor_id = id.clone();
            let anchors = self.row_anchors.clone();
            div()
                .id(SharedString::from(format!("project-more-{}", row.id)))
                .absolute()
                .top(px(t.space.md))
                .right(px(t.space.md))
                .flex()
                .items_center()
                .justify_center()
                .size(px(MORE))
                .rounded_full()
                .bg(rgba(if open { 0x000000a6 } else { 0x00000073 }))
                .opacity(reveal)
                .role(Role::Button)
                .tab_index(0)
                .aria_label(format!("More actions for {}", self.shown_title(row)))
                .tooltip(kit::tooltip(t, "More"))
                .child(kit.symbol(
                    "ellipsis",
                    t.metrics.symbol_toolbar,
                    Weight::Semibold,
                    0xffffff,
                ))
                .child(
                    canvas(
                        move |bounds, _, _| {
                            anchors.borrow_mut().insert(anchor_id.clone(), bounds);
                        },
                        |_, _, _, _| (),
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |v, _, window, cx| {
                    cx.stop_propagation();
                    v.menu_row = Some(id.clone());
                    v.open_menu(Menu::Row, window, cx);
                }))
        });
        let dark = t.scheme == pm_design::Scheme::Dark;
        let (edge, edge_ink) = if selected {
            (1.5, 0.72)
        } else {
            (0.5 + 0.5 * over, 0.1 + 0.22 * over)
        };
        let poster = div()
            .relative()
            .flex()
            .flex_none()
            .w(px(place.0))
            .h(px(place.1))
            .corner(t, inner)
            .bg(rgb(c.viewer))
            .when(over > 0.01, |poster| {
                poster.shadow(vec![BoxShadow {
                    color: ink(0x000000, if dark { 0.34 } else { 0.14 } * over).into(),
                    offset: point(px(0.), px(6. * over)),
                    blur_radius: px(18.),
                    spread_radius: px(0.),
                    inset: false,
                }])
            })
            .child(page)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(inner))
                    .shadow(vec![BoxShadow {
                        color: ink(if selected || !dark { c.text } else { 0xffffff }, edge_ink).into(),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(edge),
                        inset: true,
                    }]),
            )
            .children(more);
        let card = div()
            .id(SharedString::from(format!("project-{}", row.id)))
            .debug_selector(|| format!("project-{}", row.id))
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height))
            .gap(px(t.space.md))
            .role(Role::ListItem)
            .aria_selected(selected)
            .aria_label(match self.tag(row) {
                Some(tag) => format!("{}, {tag}, {facts}", self.shown_title(row)),
                None => format!("{}, {facts}", self.shown_title(row)),
            })
            .child(poster)
            .child(self.caption(kit, row, &facts, width).px(px(t.space.hair)));
        let card = kit.track_hover(card, hover);
        self.interactive(card, &row.id, cx)
    }
    fn list_row(
        &mut self,
        kit: &Kit,
        row: &Row,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = &kit.t;
        let selected = self.controller.selected.as_ref() == Some(&row.id);
        let facts = self.facts(row, now);
        let thumbnail = self.thumbnail(row, cx);
        let height = t.metrics.row + t.space.lg;
        let d = kit
            .row(format!("project-{}", row.id), selected)
            .debug_selector(|| format!("project-{}", row.id))
            .h(px(height))
            .gap(px(t.space.lg))
            .role(Role::ListItem)
            .aria_label(match self.tag(row) {
                Some(tag) => format!("{}, {tag}, {facts}", self.shown_title(row)),
                None => format!("{}, {facts}", self.shown_title(row)),
            })
            .child(self.frame(
                kit,
                thumbnail,
                self.shape_of(row),
                t.radius.xs,
                1.,
                (
                    ((height - t.space.md) * 16. / 9.).round(),
                    height - t.space.md,
                ),
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_baseline()
                    .gap(px(t.space.sm))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_role(t, Text::Title)
                            .text_color(rgb(t.colors.text))
                            .child(self.shown_title(row)),
                    )
                    .children(self.tag(row).map(|tag| {
                        div()
                            .flex_none()
                            .text_role(t, Text::Caption)
                            .text_color(rgb(t.colors.muted))
                            .child(tag)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .text_role(t, Text::Caption)
                    .font_features(kit::tabular())
                    .text_color(rgb(t.colors.muted))
                    .child(facts),
            );
        self.interactive(d, &row.id, cx)
    }
}
impl ProjectLibrary {
    fn screen_state(&self) -> Value {
        let c = &self.controller;
        let items: Vec<_> = c
            .rows
            .iter()
            .take(200)
            .map(|row| {
                json!({
                    "id":row.id, "name":row.title(), "detail":row.length().unwrap_or_default(),
                    "modified":row.modified_ms, "deleted":row.deleted_ms, "open":row.open
                })
            })
            .collect();
        let error = match c.content() {
            Content::Unavailable { message, .. } => Some(message),
            _ => None,
        };
        json!({"error":error, "page":c.query.section.key(), "query":c.query.text, "sort":c.query.sort.key(),
            "layout":self.layout.key(), "items":items, "total":c.rows.len(),
            "busy":c.busy() || matches!(c.content(), Content::Loading), "selection":c.selected})
    }

    pub(crate) fn screen_action(
        &mut self,
        kind: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match kind {
            "recents" | "trash" => self.set_section(Section::from_key(kind), cx),
            "sort" if matches!(value, "recent" | "name") => {
                self.set_sort(Sort::from_key(value), cx)
            }
            "layout" if matches!(value, "list" | "grid") => {
                self.set_layout(Layout::from_key(value), cx)
            }
            "search" => self.set_text(value.into(), cx),
            "retry" => {
                self.controller.refresh().map_err(|_| "Could not refresh projects".to_owned())?;
                self.pump(cx);
            }
            "select" | "open" | "rename" | "duplicate" | "moveToTrash" | "restore" => {
                if !self.controller.rows.iter().any(|row| row.id == value) {
                    return Ok(());
                }
                match kind {
                    "select" => self.controller.select(value),
                    "open" => self.controller.double_click(value, false),
                    "rename" => self.controller.menu(value, MenuAction::Rename),
                    "duplicate" => self.controller.menu(value, MenuAction::Duplicate),
                    "moveToTrash" => self.controller.menu(value, MenuAction::Trash),
                    "restore" => self.controller.menu(value, MenuAction::PutBack),
                    _ => unreachable!(),
                }
                .map_err(|_| "Project action unavailable".to_string())?;
                self.pump(cx);
            }
            _ => return Err("Unknown project action".into()),
        }
        Ok(())
    }
}

impl Render for ProjectLibrary {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let t = self.tokens.clone();
        let (c, m) = (&t.colors, &t.metrics);
        let kit = Kit::new(&t, &self.motion, Self::motion, window, cx);
        if self.search.is_none() && pm_shell::text::available(window) {
            let search = cx.new(|cx| {
                NativeControl::header_search(
                    "Search projects",
                    "home-search",
                    &self.controller.query.text,
                    &t,
                    window,
                    cx,
                )
            });
            cx.subscribe(&search, |v: &mut Self, _, event: &Value, cx| {
                if let Some(text) = event.as_str() {
                    v.set_text(text.to_owned(), cx);
                } else if event["key"] == "Escape" {
                    v.clear_search(cx);
                }
            })
            .detach();
            self.search = Some(search);
        }
        let section = self.controller.query.section;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        // Sidebar (v1): Recents and Trash, Store, then the account at the
        // foot; quiet rows with no counts. Navigation only, on the window's own material.
        let account = crate::cloud::fact(cx);
        let identity = account
            .get("identity")
            .and_then(serde_json::Value::as_str)
            .filter(|_| account.get("signedIn") == Some(&serde_json::Value::Bool(true)))
            .map(str::to_owned);
        let anchor = |menu: Menu| {
            let anchors = self.anchors.clone();
            canvas(
                move |bounds, _, _| {
                    anchors.borrow_mut().insert(menu, bounds);
                },
                |_, _, _, _| (),
            )
            .absolute()
            .inset_0()
            .size_full()
        };
        let sidebar = div()
            .id("home-sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(m.sidebar))
            .h_full()
            .px(px(Kit::SIDEBAR_INSET))
            .pt(px(t.space.sm))
            .pb(px(m.dock_gap))
            .role(Role::Group)
            .aria_label("Home")
            .children(self.place_name().map(|name| {
                self.place_row(&kit, name)
                    .child(anchor(Menu::Places))
                    .on_click(cx.listener(|v, _, window, cx| v.open_menu(Menu::Places, window, cx)))
            }))
            .child(
                self.nav_row(
                    &kit,
                    "home-recents",
                    ("clock.fill", "Recents".into()),
                    None,
                    section != Section::Deleted && !self.notices,
                )
                .on_click(cx.listener(|v, _, _, cx| v.set_section(Section::Recents, cx))),
            )
            .child(
                self.nav_row(
                    &kit,
                    "home-trash",
                    ("trash", "Trash".into()),
                    None,
                    section == Section::Deleted && !self.notices,
                )
                .on_click(cx.listener(|v, _, _, cx| v.set_section(Section::Deleted, cx))),
            )
            .children(pm_shell::menu::is_here("store").then(|| div().h(px(t.space.lg))))
            .children(pm_shell::menu::is_here("store").then(|| {
                self.nav_row(
                    &kit,
                    "home-store",
                    ("basket.fill", "Store".into()),
                    None,
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| (v.sink)(Outbound::Command("store"), cx)))
            }))
            .children(crate::collab::lists(cx).filter(|_| identity.is_some()).map(|lists| {
                let waiting = lists.waiting();
                self.nav_row(
                    &kit,
                    "home-notices",
                    ("bell.fill", "Notices".into()),
                    (waiting > 0).then_some(waiting),
                    self.notices,
                )
                .on_click(cx.listener(|v, _, _, cx| v.show_notices(cx)))
            }))
            .child(div().flex_1())
            .children(self.aero_offer(&kit, &account, window, cx))
            .children(pm_shell::menu::is_here("cloudSignIn").then(|| match identity {
                Some(name) => self
                    .nav_row(
                        &kit,
                        "home-account",
                        (&crate::cloud::avatar(cx), name),
                        None,
                        // Held while its menu is open, as a pull-down's button is.
                        self.menu == Some(Menu::Account),
                    )
                    .child(anchor(Menu::Account))
                    .tab_index(0)
                    .on_click(
                        cx.listener(|v, _, window, cx| v.open_menu(Menu::Account, window, cx)),
                    ),
                None => self
                    .nav_row(
                        &kit,
                        "home-account",
                        ("person.crop.circle.fill", "Sign In".into()),
                        None,
                        false,
                    )
                    .on_click(
                        cx.listener(|v, _, _, cx| (v.sink)(Outbound::Command("cloudSignIn"), cx)),
                    ),
            }));
        // The sheet's header, drawn and quiet on one inset. First row: the
        // title, the search pill in the middle of the sheet, two icon
        // actions. Second row: the count, the sort as a text action and the
        // small view switch, the header's one raised element.
        let shown = self.controller.rows.len();
        let count = format!(
            "{shown} {}",
            if shown == 1 { "project" } else { "projects" }
        );
        let sort = self.controller.query.sort;
        let opening = self
            .controller
            .opening()
            .map(|name| format!("Opening “{name}”…"))
            .or_else(|| self.notice.clone());
        // Newer work in the original app: one quiet line, never in the way.
        let recent = opening.is_none() && crate::recent_work::newer();
        // An invite too, until it is answered.
        let invite = (opening.is_none() && !recent)
            .then(|| self.invite_line(&kit, cx))
            .flatten();
        if self.new_project.is_none() && pm_shell::text::available(window) {
            let push = |identifier: &'static str, label: &'static str, symbol: &'static str, cx: &mut Context<Self>| {
                let tokens = t.clone();
                cx.new(|cx| {
                    NativeControl::new(
                        ControlSpec {
                            kind: Kind::Push,
                            label,
                            identifier,
                            value: &Value::Null,
                            options: vec![],
                            disabled: false,
                            default: false,
                            destructive: false,
                            inline: false,
                            quiet: false,
                            pull: false,
                            tint: None,
                            symbol: Some(symbol),
                            glass: false,
                            well: false,
                        },
                        &tokens,
                        window,
                        cx,
                    )
                })
            };
            let open_file = push("home.open", "Open File…", "doc", cx);
            cx.subscribe(&open_file, |v: &mut Self, _, _: &Value, cx| {
                (v.sink)(Outbound::Command("open"), cx)
            })
            .detach();
            self.open_file = Some(open_file);
            let new_project = push("home.header", "New Project", "plus", cx);
            cx.subscribe(&new_project, |v: &mut Self, _, _: &Value, cx| {
                (v.sink)(Outbound::Command("newProject"), cx)
            })
            .detach();
            self.new_project = Some(new_project);
        }
        let sheet = (f32::from(window.viewport_size().width) - m.sidebar - m.dock_gap).max(0.);
        let notices = self.notices;
        let search_width = SEARCH_MAX.min(sheet - SEARCH_ROOM).max(CARD_LEAST);
        let search = self
            .search
            .clone()
            .map_or_else(
                || kit.search(None, Some("⌘F")),
                |field| {
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .h(px(m.control))
                        .child(field)
                },
            )
            .w(px(search_width));
        let side = || div().flex().flex_1().min_w(px(0.)).items_center();
        let title_row =
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(t.space.xl))
                .h(px(HEADER))
                .child(
                    side().child(
                        div()
                            .id("home-heading")
                            .flex_none()
                            .role(Role::Heading)
                            .aria_label(match notices {
                                true => "Notices".to_owned(),
                                false => format!("{}, {count}", section.title()),
                            })
                            .text_role(&t, Text::Headline)
                            .child(if notices { "Notices" } else { section.title() }),
                    ),
                )
                .children((!notices).then_some(search))
                .child(
                    side()
                        .justify_end()
                        .gap(px(t.space.sm))
                        // Open File and New Project are the system's plain
                        // push buttons. A window that cannot host them (a
                        // test) keeps the quiet icons.
                        .child(match &self.open_file {
                            Some(button) => button.clone().into_any_element(),
                            None => Self::header_action(
                                &kit,
                                "home-open",
                                "doc",
                                "Open File…",
                                "Open File… ⌘O",
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                (v.sink)(Outbound::Command("open"), cx)
                            }))
                            .into_any_element(),
                        })
                        .child(match &self.new_project {
                            Some(button) => button.clone().into_any_element(),
                            None => Self::header_action(
                                &kit,
                                "home-new",
                                "plus",
                                "New Project",
                                "New Project ⌥⌘N",
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                (v.sink)(Outbound::Command("newProject"), cx)
                            }))
                            .into_any_element(),
                        }),
                );
        if self.view_switch.is_none() && pm_shell::text::available(window) {
            let tokens = t.clone();
            let index = json!(usize::from(self.layout == Layout::List));
            let switch = cx.new(|cx| {
                NativeControl::new(
                    ControlSpec {
                        kind: Kind::Segmented,
                        label: "Project layout",
                        identifier: "home.layout",
                        value: &index,
                        options: view_options(),
                        disabled: false,
                        default: false,
                        destructive: false,
                        inline: false,
                        quiet: false,
                        pull: false,
                        tint: None,
                        symbol: None,
                        glass: true,
                        well: false,
                    },
                    &tokens,
                    window,
                    cx,
                )
            });
            cx.subscribe(&switch, |v: &mut Self, _, value: &Value, cx| {
                let layout = if value.as_u64() == Some(1) { Layout::List } else { Layout::Grid };
                if layout != v.layout {
                    v.set_layout(layout, cx);
                }
            })
            .detach();
            self.view_switch = Some(switch);
        }
        // Until the window can host the system's control (the first frame),
        // its place stays empty: no drawn stand-in (PM-409).
        let view_switch = div()
            .flex_none()
            .w(px(2. * VIEW_CELL.0 + t.space.hair + 2. * m.border))
            .h(px(VIEW_CELL.1 + 2. * m.border));
        let controls_row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            .h(px(m.control))
            .child(
                div()
                    .flex_none()
                    .text_role(&t, Text::Body)
                    .font_features(kit::tabular())
                    .text_color(rgb(c.muted))
                    .id("home-count")
                    .aria_label(count.clone())
                    .child(count),
            )
            // A real project can take seconds to read: say so here until it
            // shows in the window.
            .children(opening.map(|name| {
                div()
                    .id("home-status")
                    .min_w(px(0.))
                    .truncate()
                    .text_role(&t, Text::Body)
                    .text_color(rgb(c.secondary))
                    .role(Role::Status)
                    .aria_label(name.clone())
                    .child(name)
            }))
            .children(invite)
            .children(recent.then(|| {
                div()
                    .id("home-recent-work")
                    .debug_selector(|| "home-recent-work".into())
                    .flex()
                    .min_w(px(0.))
                    .gap(px(t.space.sm))
                    .text_role(&t, Text::Body)
                    .role(Role::Button)
                    .aria_label(format!(
                        "{} {}",
                        crate::recent_work::NOTICE,
                        crate::recent_work::NOTICE_ACTION
                    ))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(c.secondary))
                            .child(crate::recent_work::NOTICE),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(c.accent))
                            .child(crate::recent_work::NOTICE_ACTION),
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        (v.sink)(Outbound::Command("bringInRecentWork"), cx)
                    }))
            }))
            .child(div().flex_1())
            // In the Trash: Empty Trash…, a text action like the sort. It
            // asks first; projects also leave after two weeks on their own.
            .children(
                (section == Section::Deleted && self.controller.trash_count() > 0).then(|| {
                    kit.wash(
                        div()
                            .id("home-empty-trash")
                            .debug_selector(|| "home-empty-trash".into())
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(t.space.sm))
                            .h(px(m.control))
                            .px(px(t.space.md + t.space.hair))
                            .rounded(px(t.radius.md))
                            .role(Role::Button)
                            .tab_index(0)
                            .aria_label("Empty Trash…")
                            .text_role(&t, Text::Body)
                            .text_color(rgb(c.muted))
                            .child(kit.symbol("trash", m.symbol_toolbar, Weight::Regular, c.muted))
                            .child("Empty Trash…")
                            .on_click(cx.listener(|v, _, _, cx| {
                                let _ = v.controller.empty_trash();
                                v.pump(cx);
                            })),
                        kit::key("home-empty-trash"),
                        t.radius.md,
                    )
                }),
            )
            // The sort is a text action: it opens our menu.
            .child(
                kit.wash(
                    div()
                        .id("home-sort")
                        .debug_selector(|| "home-sort".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(t.space.sm))
                        .h(px(m.control))
                        .px(px(t.space.md + t.space.hair))
                        .rounded(px(t.radius.md))
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(format!("Sort projects: {}", sort.label()))
                        .text_role(&t, Text::Body)
                        .text_color(rgb(c.muted))
                        .child(kit.symbol(
                            "arrow.up.arrow.down",
                            m.symbol_toolbar,
                            Weight::Regular,
                            c.muted,
                        ))
                        .child(sort.label())
                        .child(anchor(Menu::Sort))
                        .on_click(
                            cx.listener(|v, _, window, cx| v.open_menu(Menu::Sort, window, cx)),
                        ),
                    kit::key("home-sort"),
                    t.radius.md,
                ),
            )
            .child(div().flex_none().w(px(t.space.md)))
            .child(match &self.view_switch {
                Some(switch) => switch.clone().into_any_element(),
                None => view_switch.into_any_element(),
            });
        let [header_slots, top_slots, bottom_slots] = ["home.header", "home.top", "home.bottom"]
            .map(|id| crate::builtins::window_slot(self.slot_owner.as_ref(), id, &t, window, cx));
        let header = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(t.space.lg))
            .px(px(INSET))
            .pb(px(t.space.md))
            .child(title_row)
            .children((!notices).then_some(controls_row))
            .children(header_slots);
        // Body: cards or rows; an empty section says so with v1's copy.
        let width = (sheet - 2. * INSET).max(0.);
        // As many cards of the usual width as fit when four or more do;
        // on a narrow sheet, one to three wider ones.
        let column_gap = t.space.xl;
        let fit = |least: f32| ((width + column_gap) / (least + column_gap)).floor() as usize;
        self.columns = if fit(CARD) >= 4 {
            fit(CARD)
        } else {
            fit(CARD_LEAST).clamp(1, 3)
        };
        let card_width =
            ((width - column_gap * (self.columns - 1) as f32) / self.columns as f32).floor();
        let text = t.text(Text::Title).size * t.text(Text::Title).leading
            + t.text(Text::Caption).size * t.text(Text::Caption).leading;
        let card_height =
            ((card_width * 9. / 16.).round() + t.space.md + text.ceil() + t.space.xs).round();
        let centred = || {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(t.space.xl))
                .pb(px(m.toolbar * 2.))
        };
        let body: AnyElement = match self.controller.content() {
            _ if notices => self.notices_body(&kit, now, cx),
            // Loading: the grid's own shape, breathing, so nothing jumps when
            // the projects arrive.
            Content::Loading => div()
                .flex_1()
                .px(px(INSET))
                .pt(px(t.space.sm))
                .flex()
                .gap(px(column_gap))
                .children((0..self.columns.min(4)).map(|_| {
                    div()
                        .w(px(card_width))
                        .h(px((card_width * 9. / 16.).round()))
                        .rounded(px(t.radius.xl))
                        .bg(ink(c.text, t.translucency.hover))
                }))
                .with_animation(
                    "home-loading",
                    Animation::new(std::time::Duration::from_millis(1400))
                        .repeat()
                        .with_easing(pulsating_between(0.45, 1.)),
                    |this, delta| this.opacity(delta),
                )
                .into_any_element(),
            Content::Unavailable { message, action } => centred()
                .child(kit.empty_state("exclamationmark.triangle", message, ""))
                .child(
                    kit.button("home-retry", action, Button::Neutral, None, None)
                        .on_click(cx.listener(|v, _, _, cx| {
                            let _ = v.controller.refresh();
                            v.pump(cx);
                        })),
                )
                .into_any_element(),
            Content::Empty(state) => centred()
                .id("home-empty")
                .role(Role::Group)
                .aria_label(state.title)
                .child(kit.empty_state(state.symbol, state.title, &state.detail))
                .when_some(state.action, |d, action| {
                    d.child(
                        kit.button("home-create", action, Button::Primary, Some("plus"), None)
                            .on_click(cx.listener(|v, _, _, cx| {
                                (v.sink)(Outbound::Command("newProject"), cx)
                            })),
                    )
                })
                .into_any_element(),
            Content::Projects => {
                let mut rows = self.controller.rows.clone();
                let mut seen = std::collections::HashSet::new();
                self.repeated = rows
                    .iter()
                    .map(Row::title)
                    .filter(|title| !seen.insert(title.clone()))
                    .collect();
                self.numbers = numbers(&rows);
                self.titles = rows.iter().map(|r| self.shown_title(r)).collect();
                if self.controller.opening().is_some() {
                    let held = self
                        .held_order
                        .get_or_insert_with(|| rows.iter().map(|r| r.id.clone()).collect());
                    // Cards keep their places; a new one goes at the end.
                    rows.sort_by_key(|r| held.iter().position(|id| *id == r.id).unwrap_or(usize::MAX));
                } else {
                    self.held_order = None;
                }
                let list = div()
                    .id("home-projects")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(INSET))
                    // Room for a card to lift under the pointer.
                    .pt(px(t.space.sm))
                    .pb(px(t.space.xxl))
                    .role(Role::List)
                    .aria_label(section.title());
                match self.layout {
                    Layout::Grid => {
                        // Cards are placed by hand so a sort or a search slides
                        // them to their new places; a resize places them at once.
                        let layout = (self.columns, card_width as u32);
                        let slide = (self.grid == layout).then_some(Preset::Layout);
                        self.grid = layout;
                        let row_gap = t.space.xl;
                        let lines = rows.len().div_ceil(self.columns);
                        let mut grid = div()
                            .relative()
                            .w_full()
                            .h(px(lines as f32 * (card_height + row_gap)));
                        for (i, row) in rows.iter().enumerate() {
                            let (column, line) = (i % self.columns, i / self.columns);
                            let x = kit.animate(
                                kit::key(&format!("card-x-{}", row.id)),
                                column as f32 * (card_width + column_gap),
                                slide,
                            );
                            let y = kit.animate(
                                kit::key(&format!("card-y-{}", row.id)),
                                line as f32 * (card_height + row_gap),
                                slide,
                            );
                            grid =
                                grid.child(div().absolute().left(px(x)).top(px(y)).child(
                                    self.card(&kit, row, (card_width, card_height), now, cx),
                                ));
                        }
                        list.child(grid).into_any_element()
                    }
                    Layout::List => {
                        self.grid = (0, 0);
                        list.child(
                            div().flex().flex_col().gap(px(t.space.hair)).children(
                                rows.iter()
                                    .map(|row| self.list_row(&kit, row, now, cx))
                                    .collect::<Vec<_>>(),
                            ),
                        )
                        .into_any_element()
                    }
                }
            }
        };
        #[cfg(debug_assertions)]
        let body = if kit::GALLERY.load(std::sync::atomic::Ordering::Relaxed) {
            if self.gallery_native.is_empty() && pm_shell::text::available(window) {
                type Sample = (Kind, &'static str, Value, Vec<Value>, Option<u32>);
                let specs: [Sample; 9] = [
                    (Kind::Switch, "Switch off", json!(false), vec![], None),
                    (Kind::Switch, "Switch on", json!(true), vec![], None),
                    (Kind::Checkbox, "Checkbox", json!(true), vec![], None),
                    (Kind::Radio, "Radio", json!(true), vec![], None),
                    (Kind::Slider, "Slider", json!(0.35), vec![], None),
                    (
                        Kind::Segmented,
                        "Timeline mode",
                        json!(0),
                        vec![json!("Layers"), json!("Tracks")],
                        None,
                    ),
                    (
                        Kind::Popup,
                        "Appearance",
                        json!("Dark"),
                        vec![json!("System"), json!("Light"), json!("Dark")],
                        None,
                    ),
                    (Kind::Push, "Open…", Value::Null, vec![], None),
                    (
                        Kind::Push,
                        "New Project",
                        Value::Null,
                        vec![],
                        Some(t.colors.accent),
                    ),
                ];
                for (kind, label, value, options, tint) in specs {
                    let tokens = t.clone();
                    self.gallery_native.push(cx.new(|cx| {
                        NativeControl::new(
                            ControlSpec {
                                kind,
                                label,
                                identifier: "home.gallery",
                                value: &value,
                                options,
                                disabled: false,
                                default: false,
                                destructive: false,
                                inline: false,
                                quiet: false,
                                pull: false,
                                tint,
                                symbol: None,
                                glass: true,
                                well: false,
                            },
                            &tokens,
                            window,
                            cx,
                        )
                    }));
                }
            }
            self.gallery(&kit, cx)
        } else {
            body
        };
        // Files from Finder held over Home: what letting go does.
        let dropping = cx
            .active_drag()
            .and_then(|drag| drag.value.downcast_ref::<ExternalPaths>())
            .map(|paths| drop_label(paths.paths()))
            .map(|label| {
                div()
                    .debug_selector(|| "home-drop-target".into())
                    .absolute()
                    .inset_0()
                    .corner(&t, m.panel_radius)
                    .border(px(m.border * 2.))
                    .border_color(rgb(c.accent))
                    // Home dims so the label reads over cards and text.
                    .bg(gpui::rgba(pm_design::settings::with_alpha(c.panel, 0.85)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(t.space.xl))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .px(px(t.space.xl))
                            .py(px(t.space.lg))
                            .bg(rgb(c.floating))
                            .corner(&t, t.radius.lg)
                            .elevated(&t, Elevation::Menu)
                            .text_role(&t, Text::Title)
                            .child(label),
                    )
            });
        // One inset sheet on the window ground, as Settings.
        let content = div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .mr(px(m.dock_gap))
            .mb(px(m.dock_gap))
            .flex()
            .flex_col()
            .corner(&t, m.panel_radius)
            .bg(rgb(c.panel))
            .elevated(&t, Elevation::Panel)
            .overflow_hidden()
            .child(header)
            .children(top_slots)
            .child(body)
            .children(bottom_slots)
            .children(dropping);
        div()
            .id("home")
            .relative()
            .debug_selector(|| "home".into())
            .size_full()
            .flex()
            .text_color(rgb(c.text))
            .text_role(&t, Text::Body)
            .font_family(pm_design::TEXT_FONT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .children(crate::builtins::screens::render(
                self.slot_owner.as_ref(), section.key(), || self.screen_state(),
                Some(sidebar.into_any_element()), content.into_any_element(),
                self.native_content.clone(), window, cx,
            ))
            .children(self.delete_toast.clone())
            .child(kit.settle())
    }
}
/// Development builds: every kit control and strip state in place of the
/// projects (`--open reviewKit`), so a design review sees the whole system on
/// screen in either appearance without a pointer.
#[cfg(debug_assertions)]
impl ProjectLibrary {
    fn gallery(&self, kit: &Kit, cx: &App) -> AnyElement {
        use pm_design::StripState;
        let t = &kit.t;
        let c = &t.colors;
        let section = |title: &str| {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(t.space.md))
                .w(px(420.))
                .child(
                    div()
                        .text_role(t, Text::Caption)
                        .text_color(rgb(c.muted))
                        .child(title.to_string()),
                )
        };
        let line = || div().flex().flex_wrap().items_center().gap(px(t.space.md));
        let buttons = |disabled: bool| {
            let row = line()
                .child(kit.button(
                    format!("g-primary-{disabled}"),
                    "New Project",
                    Button::Primary,
                    Some("plus"),
                    None,
                ))
                .child(kit.button(
                    format!("g-neutral-{disabled}"),
                    "Open…",
                    Button::Neutral,
                    None,
                    None,
                ))
                .child(kit.button(
                    format!("g-popup-{disabled}"),
                    "Dark",
                    Button::Neutral,
                    None,
                    Some("chevron.down"),
                ))
                .child(kit.button(
                    format!("g-quiet-{disabled}"),
                    "Recently edited",
                    Button::Quiet,
                    None,
                    Some("chevron.down"),
                ))
                .child(kit.button(
                    format!("g-danger-{disabled}"),
                    "Delete",
                    Button::Destructive,
                    None,
                    None,
                ));
            if disabled { kit.disabled(row) } else { row }
        };
        let strip = |fill: u32, state: StripState, name: &str| {
            let s = t.strip(fill, state);
            let height = t.metrics.track_row - 2. * t.strip_gap();
            div()
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .w(px(96.))
                .h(px(height))
                .px(px(t.space.md))
                .rounded(px(t.strip_radius(height)))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(ink(s.top, s.opacity), 0.),
                    linear_color_stop(ink(s.bottom, s.opacity), 1.),
                ))
                .shadow(vec![
                    BoxShadow {
                        color: ink(s.light.0, s.light.1).into(),
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(0.5),
                        spread_radius: px(0.),
                        inset: true,
                    },
                    BoxShadow {
                        color: ink(s.ring.0, s.ring.1).into(),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(s.ring_width),
                        inset: true,
                    },
                ])
                .text_role(t, Text::Caption)
                .text_color(rgb(s.foreground))
                .child(name.to_string())
                .when(state == StripState::Hover, |d| {
                    let grip = t.trim_grip();
                    d.child(
                        div()
                            .absolute()
                            .right(px(grip.inset))
                            .top(relative((1. - grip.height) / 2.))
                            .w(px(grip.width))
                            .h(relative(grip.height))
                            .rounded_full()
                            .bg(rgb(grip.color)),
                    )
                })
        };
        let states = [
            (StripState::Rest, "Rest"),
            (StripState::Hover, "Hover"),
            (StripState::Selected, "Selected"),
            (StripState::Dragging, "Dragging"),
            (StripState::Disabled, "Disabled"),
        ];
        let roles = [
            (Text::Display, "Display 24"),
            (Text::Heading, "Heading 15"),
            (Text::Title, "Title 13"),
            (Text::Reading, "Reading 13"),
            (Text::Label, "Label 12"),
            (Text::Body, "Body 12"),
            (Text::Caption, "Caption 11"),
            (Text::Timecode, "00:01:23:12"),
        ];
        div()
            .id("kit-gallery")
            .flex_1()
            .overflow_y_scroll()
            .px(px(INSET))
            .pb(px(t.space.xxl))
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(t.space.section))
            .child(
                section("Real AppKit controls (hosted; the system draws them)")
                    .w(px(560.))
                    .child(line().gap(px(t.space.lg)).children(self.gallery_native.iter().cloned()))
                    .children(self.gallery_native.first().map(|switch| {
                        let (w, h) = (switch.read(cx).width(), switch.read(cx).height());
                        div()
                            .text_role(t, Text::Caption)
                            .text_color(rgb(c.faint))
                            .child(format!("NSSwitch at regular size is {w}×{h} pt"))
                    })),
            )
            .child(
                section("Buttons: rest, then disabled")
                    .child(buttons(false))
                    .child(buttons(true)),
            )
            .child(
                section("Icon buttons")
                    .child(
                        line()
                            .child(kit.icon_button("g-icon-a", "magnifyingglass", "Search", false))
                            .child(kit.icon_button("g-icon-b", "plus", "Add", false))
                            .child(kit.icon_button("g-icon-c", "sidebar.leading", "Sidebar", true)),
                    ),
            )
            .child(
                section("Search, switch, checkbox, radio, slider, progress")
                    .child(kit.search(None, Some("⌘F")))
                    .child(
                        line()
                            .child(kit.switch("g-switch-off", false))
                            .child(kit.switch("g-switch-on", true))
                            .child(kit.check("g-check-off", false, false))
                            .child(kit.check("g-check-on", true, false))
                            .child(kit.check("g-radio-off", false, true))
                            .child(kit.check("g-radio-on", true, true))
                            .child(kit.disclosure(false))
                            .child(kit.disclosure(true)),
                    )
                    .child(kit.slider("g-slider", 0.35))
                    .child(kit.progress(Some(0.6)))
                    .child(kit.progress(None)),
            )
            .child(
                section("Rows and a menu")
                    .child(kit.row("g-row-a", false).child("Gaussian Blur"))
                    .child(kit.row("g-row-b", true).child("Directional Blur"))
                    .child(kit.row("g-row-c", false).child("Sharpen"))
                    .child(
                        kit.menu()
                            .w(px(220.))
                            .child(kit.menu_light("g-menu", Some(t.metrics.row)))
                            .child(kit.menu_row("g-menu-a", "Recently edited", Some(true), None))
                            .child(kit.menu_row("g-menu-b", "Name", Some(false), None))
                            .child(kit.menu_row(
                                "g-menu-c",
                                "Open in New Window",
                                Some(false),
                                Some("⌘O"),
                            )),
                    ),
            )
            .child(
                section("Card and form rows, banner, empty state")
                    .child(
                        kit.card()
                            .child(kit.form_row(
                                "Reopen last project on launch",
                                Some("Open only the project you were last working on."),
                                kit.switch("g-form-switch", true).into_any_element(),
                            ))
                            .child(kit.form_row(
                                "Appearance",
                                Some("Follow your system setting, or pick a light or dark theme."),
                                kit.button(
                                    "g-form-popup",
                                    "Dark",
                                    Button::Neutral,
                                    None,
                                    Some("chevron.down"),
                                )
                                .into_any_element(),
                            )),
                    )
                    .child(kit.banner("checkmark.circle.fill", c.success, "Exported to Desktop"))
                    .child(kit.empty_state(
                        "magnifyingglass",
                        "No Results",
                        "No project matches this search.",
                    )),
            )
            .child(
                section("Timeline strips by layer colour and state")
                    .w(px(560.))
                    .children(
                        [c.labels.teal, c.labels.violet, c.labels.orange, c.labels.gray].map(
                            |fill| {
                                line()
                                    .gap(px(t.strip_gap()))
                                    .children(states.map(|(state, name)| strip(fill, state, name)))
                            },
                        ),
                    ),
            )
            .child(
                section("Type scale").children(roles.map(|(role, sample)| {
                    div()
                        .text_role(t, role)
                        .text_color(rgb(c.text))
                        .child(sample)
                })),
            )
            .into_any_element()
    }
}
/// What dropping `paths` on Home does.
fn drop_label(paths: &[PathBuf]) -> String {
    use crate::new_from_media::{files_label, is_project};
    match paths.iter().find(|p| is_project(p)) {
        Some(project) => format!("Drop to open {}", files_label(std::slice::from_ref(project))),
        None => format!("Drop to start a project with {}", files_label(paths)),
    }
}
/// The defaults of `createNewProjectForm`, for a window with no project.
pub fn default_format() -> Format {
    Format {
        width: 1920,
        height: 1080,
        fps: 30.,
        duration: 10.,
        background: "#09090A".into(),
    }
}
/// S018's `Current` seed: the open composition's format. A key the composition
/// doesn't author comes from the project, and a missing background from the
/// shipped default.
pub fn current_format(published: Option<&pm_kernel::Published>) -> Option<Format> {
    let snapshot = &published?.snapshot;
    let root = snapshot.root()?;
    let open = snapshot.open_comp();
    let comp = pm_kernel::model::comp_node(root, open.as_deref()).unwrap_or(root);
    let get = |key: &str| comp.get(key).or_else(|| root.get(key));
    let number = |key: &str| get(key).and_then(crate::node_number);
    Some(Format {
        width: number("w")? as u32,
        height: number("h")? as u32,
        fps: number("fps")?,
        duration: number("dur")?,
        background: get("bg")
            .and_then(crate::node_string)
            .map_or_else(|| default_format().background, str::to_owned),
    })
}

#[cfg(test)]
#[path = "project_library_tests.rs"]
mod tests;
