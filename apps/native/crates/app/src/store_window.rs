//! Window ▸ Store (S075–S078): browse the storefront and its seven kinds,
//! search, read an extension's page with its versions and what it uses, and
//! install, update or uninstall. Library lists what the Store installed on
//! this Mac and which of those have updates (the shipped app's "Needs
//! attention"). Every request runs on a worker; installs go through the same
//! verified path the palette used, so a Store extension runs contained as
//! before, and every window rescans when one lands.
#[path = "store_owner_page.rs"]
mod owner_page;
#[path = "store_publish_page.rs"]
mod publish_page;
#[path = "store_profile_page.rs"]
mod profile_page;
#[path = "store_readme.rs"]
mod readme;
use pm_services::store::SourceChange;
use profile_page::{Place, ProfilePage, open_listing};
use publish_page::{PublishPage, PublishPhase};

use crate::{
    code_highlight::{self, Spans},
    info_button::InfoButton,
    store_button::{Push, Segments},
    store_motion::{Skeleton, StoreMotion, Swap},
};
use gpui::{prelude::*, *};
use pm_compat_runner::{StoreAuthority, discovery, store_install, store_install::Edits};
use pm_design::Text;
use pm_design::Tokens;
use pm_services::surfaces::publishing::{Draft, Problem};
use pm_services::{
    ServiceErrorCode,
    store::{InstalledRelease, StoreClient, StoreTransport},
    surfaces::store::{
        Catalog, CatalogQuery, CatalogState, Compatibility, Detail, DetailAction, Health,
        ItemFacts, ItemGroup, KINDS, Listing, compatibility, detail_action, format_size,
        access_list, access_sentence, includes_text, kind_label, permission_lines,
        relative_date, waiting_text,
    },
};
use pm_shell::{
    kit::{self, Button, Kit, Recipes, ink},
    motion::Motion,
    native_control::{ControlSpec, Kind, NativeControl},
    symbol::Weight,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

pub type Client = StoreClient<Box<dyn StoreTransport + Send>>;
/// An open file: its text, how many lines, and its coloured spans.
#[derive(Clone)]
struct Code {
    text: SharedString,
    lines: usize,
    spans: Spans,
    /// The file read as Markdown, when it is.
    prose: Vec<readme::Block>,
}
impl Code {
    fn new(path: &str, text: &str) -> Self {
        let text = text.lines().collect::<Vec<_>>().join("\n").replace('\t', "    ");
        Self {
            lines: text.split('\n').count(),
            spans: code_highlight::highlight(path, &text),
            prose: readme::parse(path, &text),
            text: text.into(),
        }
    }
}
type CardAnchors = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;
/// What the window reaches outside itself; tests hand in a fixture Store.
#[derive(Clone)]
pub struct Services {
    pub client: Arc<dyn Fn() -> pm_services::Result<Client> + Send + Sync>,
    pub kernel: Arc<dyn StoreAuthority>,
    pub profile: PathBuf,
    /// Where releases come from and the keys they must be signed with;
    /// `None` while this build pins no Store key (installs are refused).
    pub source: Option<Arc<store_install::Source>>,
    /// The Powermove account's registry client, for publishing.
    pub account: Arc<dyn Fn() -> crate::cloud::Http + Send + Sync>,
}
impl Services {
    /// The app's Store over the system HTTP stack, bound to the Store origin.
    pub fn system(kernel: pm_kernel::KernelHandle, profile: PathBuf) -> Self {
        Self {
            client: Arc::new(|| {
                let origin = store_install::origin();
                let transport: Box<dyn StoreTransport + Send> = Box::new(Http { origin });
                StoreClient::new(origin, transport)
            }),
            kernel: Arc::new(kernel),
            account: {
                let profile = profile.clone();
                Arc::new(move || crate::cloud::account_http(&profile))
            },
            profile,
            source: store_install::source().ok().flatten().map(Arc::new),
        }
    }
}
/// Puts the keyboard in the search field, as it is written here.
const SEARCH_KEY: &str = if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl+K" };
/// `pm-services`' Store transport on the system HTTP stack: the Store origin
/// only, at the request and at every redirect.
struct Http {
    origin: &'static str,
}
impl StoreTransport for Http {
    fn send(
        &mut self,
        request: pm_services::store::Request,
        max_bytes: usize,
    ) -> pm_services::Result<pm_services::store::Response> {
        use pm_services::{ServiceError, store::Method};
        let (method, body) = match request.method {
            Method::Get => ("GET", Vec::new()),
            Method::PostVersions => (
                "POST",
                serde_json::to_vec(&request.body.unwrap_or(Value::Null)).unwrap_or_default(),
            ),
        };
        let mut headers = vec![("X-Powermove-Client".into(), client_header())];
        if method == "POST" {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        let response = pm_compat_runner::net::send(
            pm_runtime_v8::FetchRequest {
                url: request.url.into(),
                method: method.into(),
                headers,
                body,
                max_response_bytes: max_bytes,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
            },
            pm_compat_runner::net::Reach::Origin(self.origin),
        )
        .map_err(|error| ServiceError::message(ServiceErrorCode::Offline, error.to_string()))?;
        Ok(pm_services::store::Response {
            status: response.status,
            body: response.body,
        })
    }
}
/// `X-Powermove-Client`, as the shipped app names itself to the registry.
fn client_header() -> String {
    format!("desktop/{}", env!("CARGO_PKG_VERSION"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Extensions,
    Installed,
    Updates,
    MadeByYou,
}
impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Extensions => "Extensions",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
            Self::MadeByYou => "Made by You",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    MostInstalled,
    Newest,
    Name,
}

impl Sort {
    const ALL: [Self; 3] = [Self::MostInstalled, Self::Newest, Self::Name];

    fn key(self) -> &'static str {
        match self {
            Self::MostInstalled => "installs",
            Self::Newest => "new",
            Self::Name => "name",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::MostInstalled => "Most installed",
            Self::Newest => "Newest",
            Self::Name => "Name",
        }
    }
}

fn kind_counts(items: &[Listing]) -> [usize; KINDS.len()] {
    let mut counts = [0; KINDS.len()];
    for item in items {
        if let Some(index) = KINDS.iter().position(|(kind, _)| *kind == item.category) {
            counts[index] += 1;
        }
    }
    counts
}

/// The alert before an extension starts with access its files ask for that
/// the person hasn't allowed (Allow…, in the Store and in Settings): its
/// title and its line.
pub(crate) fn waiting_words(name: &str, asks: &[String]) -> (String, String) {
    let sentences: Vec<String> = asks.iter().map(|p| access_sentence(p)).collect();
    (
        format!("Allow {name} to {}?", access_list(&sentences)),
        "Its files as they are now ask for this, so it waits for your OK before it starts."
            .to_owned(),
    )
}

/// The alert before an install that asks for something: its title, its
/// line, the button that allows it and whether Return presses that button.
/// Return installs what stays in its sandbox; full access is never the
/// default answer.
fn consent_words(name: &str, asks: &[String], updating: bool) -> (String, String, &'static str, bool) {
    if asks.iter().any(|p| p == "full-access") {
        return (
            format!("Give {name} full access?"),
            format!(
                "{} outside its sandbox with Powermove’s access to your projects, files and network. Only continue if you trust its maker.",
                if updating { "This version runs" } else { "It runs" }
            ),
            if updating { "Allow and Update" } else { "Allow and Install" },
            false,
        );
    }
    let sentences: Vec<String> = asks.iter().map(|p| access_sentence(p)).collect();
    (
        format!("{} {name}?", if updating { "Update" } else { "Install" }),
        format!("It will be able to {}.", access_list(&sentences)),
        if updating { "Allow and Update" } else { "Install" },
        true,
    )
}

/// How a test answers the consent alert, which a window with no AppKit
/// window behind it can't show (`None`: nobody answers, as in the app).
#[cfg(test)]
pub(crate) mod consent_answer {
    thread_local!(static ANSWER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) });
    pub fn set(answer: Option<bool>) {
        ANSWER.with(|a| a.set(answer));
    }
    pub(super) fn get() -> Option<bool> {
        ANSWER.with(std::cell::Cell::get)
    }
}

/// "1 install", "12 installs", "1.2k installs".
fn installs_text(count: u64) -> String {
    let noun = if count == 1 { "install" } else { "installs" };
    format!("{} {noun}", short_count(count))
}

fn short_count(count: u64) -> String {
    let (unit, suffix) = if count >= 1_000_000 {
        (1_000_000, "m")
    } else if count >= 1_000 {
        (1_000, "k")
    } else {
        return count.to_string();
    };
    let rounded = count as f64 / unit as f64;
    let value = format!("{rounded:.1}");
    format!("{}{suffix}", value.trim_end_matches(".0"))
}

fn listing_pick(listing: &Listing) -> Option<Pick> {
    let (release, version, _, _) = listing.latest.as_ref()?;
    Some(Pick {
        release: release.clone(),
        repo: listing.repo_id.clone(),
        extension: listing.slug.clone(),
        version: version.clone(),
        name: listing.name.clone(),
        declared: Some(listing.permissions.clone()),
        approved: listing.permissions.clone(),
        handle: Some(listing.handle.clone()),
        replace: false,
    })
}

/// One storefront shelf: its id (`featured`, `new` or a kind), its title and
/// its listings.
#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    pub id: String,
    pub title: String,
    pub listings: Vec<Listing>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}
/// A Store install on this Mac: its folder carries the Store marker.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    pub size_bytes: u64,
    /// The extension API its manifest is written for.
    api: Option<u32>,
    pub repo: Option<String>,
    pub release: Option<String>,
    /// (version, release id) of a newer release the Store has.
    pub update: Option<(String, String)>,
    update_facts: UpdateFacts,
    /// What its manifest asks for.
    permissions: Option<Vec<String>>,
    /// What the person already decided on for this install, by this Mac's
    /// record of the release installed (`None`: no record of it).
    decided: Option<Vec<String>>,
    links: Option<Vec<String>>,
    category: String,
    tagline: String,
    broken: bool,
    /// It asks for full access and the person gave it to this publisher.
    full_access_allowed: bool,
    /// Access its files declare that the person hasn't allowed (an edit
    /// here, a version put back): it waits for their OK before it starts.
    pub(crate) waiting: Vec<String>,
    /// The Store no longer lists it.
    pub removed: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UpdateFacts {
    notes: Option<String>,
    access: Vec<String>,
    /// The permissions among it the person is asked to allow.
    asks: Vec<String>,
    /// What the update declares, when both it and the decisions already
    /// made are known.
    shown: Option<Vec<String>>,
}

impl UpdateFacts {
    /// An update Update All may take: what it asks for is known, and
    /// nothing in it is new.
    fn plain(&self) -> bool {
        self.shown.is_some() && self.access.is_empty()
    }
}

impl Installed {
    fn pick(&self) -> Option<Pick> {
        if self.removed {
            return None;
        }
        let (version, release) = self.update.as_ref()?;
        Some(Pick {
            release: release.clone(),
            repo: self.repo.clone()?,
            extension: self.id.clone(),
            version: version.clone(),
            name: self.name.clone(),
            declared: self.update_facts.shown.clone(),
            approved: self.update_facts.asks.clone(),
            handle: None,
            replace: false,
        })
    }

    fn attention_key(&self) -> Option<(String, Option<String>)> {
        if self.removed {
            Some((self.id.clone(), None))
        } else {
            Some((self.id.clone(), Some(self.update.as_ref()?.1.clone())))
        }
    }

    fn update_facts(&self, release: &pm_services::surfaces::store::Release) -> UpdateFacts {
        let mut facts = UpdateFacts {
            notes: release.notes.clone(),
            ..Default::default()
        };
        let (Some(before), Some(after)) = (&self.decided, &release.permissions) else {
            return facts;
        };
        facts.shown = Some(after.clone());
        let hosts: Vec<_> = release
            .link_hosts
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|host| {
                self.links
                    .as_ref()
                    .is_some_and(|links| !links.contains(host))
            })
            .map(|host| host.trim_start_matches("https://"))
            .collect();
        let new_links = !hosts.is_empty() && after.iter().any(|p| p == "network");
        for permission in after.iter().filter(|p| !before.contains(p)) {
            facts.asks.push(permission.clone());
            facts.access.push(access_sentence(permission));
        }
        if new_links {
            facts
                .access
                .push(format!("open {} in your browser", hosts.join(", ")));
        }
        facts
    }
}

/// A release a person chose to install: the page's extension and version
/// for it, which its signed envelope must name.
#[derive(Clone, Debug)]
pub struct Pick {
    pub release: String,
    pub repo: String,
    pub extension: String,
    pub version: String,
    pub name: String,
    /// The access the page listed for this release (`None`: it couldn't
    /// say): the release must declare exactly these.
    pub declared: Option<Vec<String>>,
    /// What the person was asked about and allowed: only these are granted.
    pub approved: Vec<String>,
    /// The listing's publisher, as people see it (`@handle`).
    pub handle: Option<String>,
    /// The person agreed to replace another listing's install of the same
    /// extension (an original and its fork).
    pub replace: bool,
}
/// An extension made on this Mac (no Store marker): it can be published.
#[derive(Clone, Debug, PartialEq)]
pub struct Yours {
    pub id: String,
    pub name: String,
    pub version: String,
    pub size_bytes: u64,
    /// The extension API its manifest is written for.
    api: Option<u32>,
    /// The version this Mac last published.
    pub published: Option<String>,
    /// The Store coordinate (`handle/slug`) this Mac last published to.
    pub coordinate: Option<String>,
    category: String,
    changed: bool,
    /// Why its manifest can't be loaded (PM-505): the card says so instead of
    /// looking like a healthy extension.
    pub broken: Option<String>,
}
enum Reply {
    Shelves(u64, Result<Vec<Shelf>, String>),
    Catalog(pm_services::surfaces::store::SearchReply),
    Detail(u64, Box<Result<Detail, String>>),
    Profile(
        u64,
        Box<Result<Option<pm_services::surfaces::store::Profile>, String>>,
    ),
    OwnerListing(u64, Result<Listing, String>),
    OwnerChanged(u64, Listing, Result<String, String>),
    OwnerForks(u64, Result<Vec<Listing>, String>),
    ForkChanges(u64, String, Result<Vec<SourceChange>, String>),
    /// A release's files, read from its objects (by release id).
    SourceRelease(String, Result<Arc<SourceFiles>, String>),
    /// What is installed, what was made here, a note, and whether the Store
    /// was asked about updates (the first, local reply was not).
    /// From load `u64` (an older load's late answer is dropped).
    Library(u64, Vec<Installed>, Vec<Yours>, Option<String>, bool),
    Prepared(
        u64,
        Box<Result<(Arc<crate::publish::Prepared>, Draft, Option<Arc<Image>>), String>>,
    ),
    Frozen(u64, Box<Result<crate::publish::Frozen, String>>),
    DraftIcon(u64, Result<(String, Arc<Image>), String>),
    PublishProgress(u64, crate::publish::Progress),
    Published(u64, String, Result<String, String>),
    IconUpdated(Result<String, String>),
    IconLoaded(String, Option<Arc<Image>>),
    Done(String),
    /// An install, update or uninstall finished: its message, the extension
    /// whose History to offer, and the listing's install count as the Store
    /// answered the report (repo, count).
    Installed(String, Option<String>, Option<(String, u64)>),
}

/// A load the page is still waiting for.
struct Waiting {
    kind: Skeleton,
    /// It has taken longer than [`SLOW_LOAD`], so the page says so.
    slow: bool,
    /// Dropped with the wait, which cancels it.
    _timer: Task<()>,
}
/// How long a page loads in silence. A stalled connection fails only at its
/// 30-second deadline, far too long to show nothing but a placeholder.
pub(crate) const SLOW_LOAD: std::time::Duration = std::time::Duration::from_secs(5);

pub struct StoreWindow {
    waiting: Option<Waiting>,
    native_content: std::rc::Rc<std::cell::Cell<bool>>,
    pub(crate) slot_owner: Option<WeakEntity<crate::session::Controller>>,
    motion: Motion<u64>,
    transitions: StoreMotion,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    listing_scroll: Point<Pixels>,
    extensions_scroll: Point<Pixels>,
    kind_filter: Option<usize>,
    sort: Sort,
    all_listings: Vec<Listing>,
    sort_anchor: Rc<RefCell<Option<Bounds<Pixels>>>>,
    show_versions: bool,
    /// The height under a page's title, for a state centred in it.
    page_room: f32,
    /// The Safety row's ⓘ, Settings' own.
    trust_info: Option<Entity<InfoButton>>,
    source_paths: Option<Load<Vec<String>>>,
    source_file: Option<(String, Load<Code>)>,
    /// The last release whose files were read, by id: read once per release.
    source_release: Option<(String, Arc<SourceFiles>)>,
    /// `source_release`'s README.
    readme: Option<Code>,
    /// The release whose files are on their way.
    source_fetching: Option<String>,
    /// The folders closed in the release's file tree.
    source_closed: HashSet<String>,
    source_generation: u64,
    frame_kit: Option<Kit>,
    services: Services,
    tokens: Tokens,
    pub page: Page,
    pub query: String,
    search: Option<Entity<NativeControl>>,
    kind_anchor: Rc<RefCell<Option<Bounds<Pixels>>>>,
    #[cfg(test)]
    capture_account: Option<&'static str>,
    #[cfg(test)]
    capture_avatar: Option<String>,
    pub focus: FocusHandle,
    pub shelves: Load<Vec<Shelf>>,
    catalog: Catalog,
    pub detail: Option<(Listing, Load<Detail>)>,
    /// The open profile; it or `detail`, never both.
    pub(crate) profile: Option<ProfilePage>,
    /// The pages under the open one, oldest first.
    trail: Vec<Place>,
    pub library: Load<Vec<Installed>>,
    /// Extensions made on this Mac (Library › Yours).
    pub yours: Vec<Yours>,
    publishing: Option<PublishPage>,
    publish_generation: u64,
    just_published: Option<String>,
    owner_forks: Option<Load<Vec<Listing>>>,
    fork_changes: Option<(String, Load<Vec<SourceChange>>)>,
    owner: Option<pm_shell::OsWindow>,
    /// The extension or repository an install, update or uninstall is running for.
    pub busy: Option<String>,
    pub message: Option<String>,
    /// The message that points to an extension's History (edits that
    /// clashed with an update are there), and that extension.
    message_history: Option<(String, String)>,
    /// Installing with Install and Set Up: its values sheet opens once the
    /// install lands (the extension id).
    setup_after: Option<String>,
    /// Shown as a page of the editor window, under its toolbar: the sidebar
    /// keeps no room for window buttons.
    pub embedded: bool,
    generation: u64,
    /// The storefront's own requests: a page opened meanwhile keeps it.
    shelves_generation: u64,
    /// The Library's own loads: a later load's answer wins.
    library_generation: u64,
    checking_updates: bool,
    /// The Library's last check couldn't reach the Store: Installed, Updates
    /// and Made by You show the offline state with Try Again at their top,
    /// never "up to date".
    store_unreachable: bool,
    dismissed_updates: HashSet<(String, Option<String>)>,
    tx: async_channel::Sender<Reply>,
    /// A Library card's open "…" menu (v1.2.0's card menu), each card's
    /// button where it was drawn, and the row the pointer lights.
    pub(crate) card_menu: Option<CardMenu>,
    card_anchors: CardAnchors,
    /// Each installed card's real NSSwitch, by extension id.
    switches: HashMap<String, Entity<NativeControl>>,
    /// Decoded Store listing icons keyed by icon URL (`None` while loading or unavailable).
    pub(crate) icons: HashMap<String, Option<Arc<Image>>>,
}
/// The Library card whose "…" menu is open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CardMenu {
    id: String,
    name: String,
    repo: Option<String>,
    /// Made on this Mac (Library › Made by You).
    yours: bool,
    /// Published to the Store from this Mac.
    published: bool,
    /// The Store coordinate (`handle/slug`) when known from provenance.
    coordinate: Option<String>,
    /// The card's corner is not its switch (Update, Publish…): On and Off
    /// are in the menu.
    switch_in_menu: bool,
}
/// What a Library card's menu does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CardAct {
    Turn(bool),
    ChangeIcon,
    CheckForUpdates,
    /// A Store install edited here, published as the person's own listing.
    PublishYours,
    ShowInFinder,
    Uninstall,
}

impl StoreWindow {
    fn motion(&mut self) -> &mut Motion<u64> {
        &mut self.motion
    }
    fn kit(&self) -> &Kit {
        self.frame_kit
            .as_ref()
            .expect("Store controls are built during render")
    }
    pub fn new(services: Services, tokens: Tokens, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::unbounded();
        cx.spawn(async move |this, cx| {
            while let Ok(reply) = rx.recv().await {
                if this.update(cx, |v, cx| v.receive(reply, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // The storefront last seen draws at once; a fresh one replaces it.
        let shelves = cached_shelves(&services.profile).map_or(Load::Loading, Load::Ready);
        let mut window = Self {
            waiting: None,
            motion: Motion::default(),
            transitions: StoreMotion::default(),
            scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            listing_scroll: Point::default(),
            extensions_scroll: Point::default(),
            kind_filter: None,
            sort: Sort::MostInstalled,
            all_listings: Vec::new(),
            sort_anchor: Default::default(),
            show_versions: false,
            trust_info: None,
            page_room: 0.,
            source_paths: None,
            source_file: None,
            source_release: None,
            readme: None,
            source_fetching: None,
            source_closed: HashSet::new(),
            source_generation: 0,
            frame_kit: None,
            services,
            tokens,
            page: Page::Extensions,
            query: String::new(),
            search: None,
            kind_anchor: Default::default(),
            #[cfg(test)]
            capture_account: None,
            #[cfg(test)]
            capture_avatar: None,
            focus: cx.focus_handle(),
            shelves,
            catalog: Catalog::default(),
            detail: None,
            profile: None,
            trail: Vec::new(),
            library: Load::Loading,
            yours: Vec::new(),
            publishing: None,
            publish_generation: 0,
            just_published: None,
            owner_forks: None,
            fork_changes: None,
            owner: None,
            native_content: std::rc::Rc::new(std::cell::Cell::new(true)),
            slot_owner: None,
            message_history: None,
            setup_after: None,
            busy: None,
            message: None,
            embedded: false,
            generation: 0,
            shelves_generation: 0,
            library_generation: 0,
            checking_updates: false,
            store_unreachable: false,
            dismissed_updates: HashSet::new(),
            tx,
            card_menu: None,
            card_anchors: Default::default(),
            switches: Default::default(),
            icons: Default::default(),
        };
        if let Load::Ready(shelves) = &window.shelves {
            let urls: Vec<String> = shelves
                .iter()
                .flat_map(|s| s.listings.iter())
                .filter_map(|l| l.icon_url.clone())
                .collect();
            window.ensure_icons(urls);
        }
        window.load_shelves();
        window.load_catalog();
        window.load_library();
        window
    }
    /// Back to the Store from elsewhere (an editor, Finder, Settings): what
    /// is on this Mac may have changed, so its pages read it again, and an
    /// owner page offers Publish Update for an edit made meanwhile.
    pub(crate) fn returned(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Extensions && self.busy.is_none() && self.publishing.is_none() {
            self.load_library();
            cx.notify();
        }
    }
    /// The window's tokens now (Settings › Appearance switched while the
    /// Store was open): its page, sidebar and search field follow.
    pub(crate) fn set_tokens(&mut self, tokens: Tokens, cx: &mut Context<Self>) {
        if self.tokens == tokens {
            return;
        }
        self.tokens = tokens;
        cx.notify();
    }
    /// The native search field; only a real AppKit window can host one.
    pub fn attach_search(&mut self, window: &Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            NativeControl::header_search_with_shortcut(
                "Search extensions",
                "store-search",
                &self.query,
                SEARCH_KEY,
                &self.tokens,
                window,
                cx,
            )
        });
        cx.subscribe(&field, |v, _, event: &Value, cx| {
            if let Some(text) = event.as_str() {
                v.set_query(text, cx);
            } else if event["key"] == "Escape" {
                if let Some(field) = &v.search {
                    field.read(cx).clear_search();
                }
                v.set_query("", cx);
            }
        })
        .detach();
        self.search = Some(field);
        self.owner = pm_shell::os_window(window);
    }
    /// Runs `work` on a worker with a fresh Store client.
    fn run(&self, work: impl FnOnce(pm_services::Result<Client>) -> Reply + Send + 'static) {
        let (client, tx) = (self.services.client.clone(), self.tx.clone());
        std::thread::Builder::new()
            .name("pm-store".into())
            .spawn(move || {
                let _ = tx.send_blocking(work(client()));
            })
            .ok();
    }
    /// Fetches any unseen Store listing icon PNGs on a background worker,
    /// caching content-addressed bytes under `profile/caches/store-icons/`.
    fn ensure_icons(&mut self, urls: impl IntoIterator<Item = String>) {
        let mut pending = Vec::new();
        for url in urls {
            if !url.is_empty() && !self.icons.contains_key(&url) {
                self.icons.insert(url.clone(), None);
                pending.push(url);
            }
        }
        if pending.is_empty() {
            return;
        }
        let profile = self.services.profile.clone();
        let client_fn = self.services.client.clone();
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("pm-store-icons".into())
            .spawn(move || {
                let mut client = client_fn().ok();
                for url in pending {
                    let cache = icon_cache_file(&profile, &url);
                    let cached = cache.as_deref().and_then(cached_icon);
                    let bytes = cached.or_else(|| {
                        let fetched = client.as_mut()?.icon(&url).ok()?;
                        if let Some(path) = &cache
                            && path
                                .parent()
                                .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
                        {
                            let partial = path.with_extension("png.partial");
                            if std::fs::write(&partial, &fetched).is_ok() {
                                let _ = std::fs::rename(&partial, path);
                            }
                        }
                        Some(fetched)
                    });
                    let image = bytes.map(|b| Arc::new(Image::from_bytes(ImageFormat::Png, b)));
                    let _ = tx.send_blocking(Reply::IconLoaded(url, image));
                }
            })
            .ok();
    }
    fn icon_for_url(&self, url: Option<&str>) -> Option<Arc<Image>> {
        self.icons.get(url?)?.clone()
    }
    fn shelf_icon_by_repo(&self, repo_id: Option<&str>) -> Option<Arc<Image>> {
        let repo_id = repo_id?;
        let Load::Ready(shelves) = &self.shelves else {
            return None;
        };
        let url = shelves
            .iter()
            .flat_map(|s| s.listings.iter())
            .find(|l| l.repo_id == repo_id)
            .and_then(|l| l.icon_url.as_deref());
        self.icon_for_url(url)
    }
    fn shelf_icon_by_coordinate(&self, coordinate: Option<&str>) -> Option<Arc<Image>> {
        let coordinate = coordinate?;
        let Load::Ready(shelves) = &self.shelves else {
            return None;
        };
        let url = shelves
            .iter()
            .flat_map(|s| s.listings.iter())
            .find(|l| l.coordinate() == coordinate)
            .and_then(|l| l.icon_url.as_deref());
        self.icon_for_url(url)
    }
    fn load_shelves(&mut self) {
        self.shelves_generation += 1;
        let generation = self.shelves_generation;
        if !matches!(self.shelves, Load::Ready(_)) {
            self.shelves = Load::Loading;
        }
        let profile = self.services.profile.clone();
        self.run(move |client| {
            let result = client
                .and_then(|mut c| c.browse())
                .map_err(|error| error.to_string())
                .map(|shelves| {
                    keep_shelves(&profile, &shelves);
                    shelves_of(
                        shelves
                            .iter()
                            .map(|s| (s.id.as_str(), s.title.as_str(), &s.items)),
                    )
                });
            Reply::Shelves(generation, result)
        });
    }
    /// A kind's shelf or search results, through `pm-services`' catalog
    /// (stale replies are dropped; earlier results stay until replaced).
    fn load_catalog(&mut self) {
        self.waiting = None;
        let category = self.kind_filter.map(|i| KINDS[i].0.to_owned());
        let text = (!self.query.trim().is_empty()).then(|| self.query.trim().to_owned());
        match self
            .catalog
            .search_sorted(CatalogQuery { text, category }, Some(self.sort.key()))
        {
            Ok(work) => self.run(move |client| match client {
                Ok(mut client) => Reply::Catalog(work.run(&mut client)),
                Err(error) => Reply::Catalog(work.fail(error)),
            }),
            Err(_) => self.message = Some("Search is limited to 120 characters.".into()),
        }
    }
    fn more(&mut self, cx: &mut Context<Self>) {
        if let Some(work) = self.catalog.more() {
            self.run(move |client| match client {
                Ok(mut client) => Reply::Catalog(work.run(&mut client)),
                Err(error) => Reply::Catalog(work.fail(error)),
            });
            cx.notify();
        }
    }
    /// What the Store installed here, then which of those it has updates for.
    fn load_library(&mut self) {
        self.checking_updates = true;
        self.library_generation += 1;
        let generation = self.library_generation;
        let (kernel, profile) = (self.services.kernel.clone(), self.services.profile.clone());
        let tx = self.tx.clone();
        // Updates and Made by You say when the Store can't be reached, even
        // with nothing installed from it to ask about.
        let probe = matches!(self.page, Page::Updates | Page::MadeByYou);
        self.run(move |client| {
            let mut installed = scan(kernel.as_ref(), &profile);
            let yours = yours(&profile);
            // What is on this Mac shows at once; updates fill in.
            let _ = tx.send_blocking(Reply::Library(
                generation,
                installed.clone(),
                yours.clone(),
                None,
                false,
            ));
            let releases: Vec<_> = installed
                .iter()
                .filter_map(|i| {
                    Some(InstalledRelease {
                        repo_id: i.repo.clone()?,
                        release_id: i.release.clone()?,
                    })
                })
                .filter(|r| uuid_like(&r.repo_id) && uuid_like(&r.release_id))
                .collect();
            let mut client = client;
            let checked = client
                .as_mut()
                .map_err(|error| pm_services::ServiceError::message(error.code, error.to_string()))
                .and_then(|c| {
                    if releases.is_empty() && probe {
                        c.browse().map(|_| Vec::new())
                    } else {
                        c.versions(&releases)
                    }
                });
            let note = match checked {
                Ok(versions) => {
                    for version in versions {
                        let Some(item) = installed
                            .iter_mut()
                            .find(|i| i.repo.as_deref() == Some(version.repo_id.as_str()))
                        else {
                            continue;
                        };
                        item.removed = version.state != "ok"
                            || (version.current.yanked && version.latest.is_none());
                        item.update = version
                            .latest
                            .filter(|l| {
                                is_update(
                                    (&item.version, item.release.as_deref()),
                                    (&l.version, &l.release_id),
                                )
                            })
                            .map(|l| (l.version, l.release_id));
                        if let (Some((_, release)), Some(handle), Some(slug), Ok(client)) =
                            (&item.update, &version.handle, &version.slug, &mut client)
                            && !item.removed
                            && let Ok(value) = client.detail(handle, slug)
                            && let Some(detail) = Detail::from_value(&value)
                            && let Some(next) =
                                detail.releases.iter().find(|next| &next.id == release)
                        {
                            item.update_facts = item.update_facts(next);
                        }
                    }
                    None
                }
                Err(error) => Some(load_error(error)),
            };
            Reply::Library(generation, installed, yours, note, true)
        });
    }
    pub fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        // Leaving the Publish page keeps its draft; one being sent stays.
        if let Some(publishing) = &self.publishing {
            if !publishing.phase.closable() {
                return;
            }
            self.close_publish(cx);
        }
        if self.page == Page::Extensions {
            self.extensions_scroll = if self.over() {
                self.listing_scroll
            } else {
                self.scroll.offset()
            };
        }
        self.scroll.set_offset(if page == Page::Extensions {
            self.extensions_scroll
        } else {
            Point::default()
        });
        self.transitions
            .navigate(0., self.tokens.accessibility.reduce_motion);
        // A search is the catalogue's: another page clears it rather than
        // keep text in the field that the page doesn't filter by.
        let searched = page != Page::Extensions && !self.query.is_empty();
        if searched {
            self.query.clear();
            if let Some(field) = &self.search {
                field.read(cx).clear_search();
            }
        }
        // Back on the catalogue from another page: what was published
        // meanwhile shows without searching first.
        let returning = page == Page::Extensions && self.page != Page::Extensions;
        self.page = page;
        self.just_published = None;
        self.generation += 1;
        self.close_places();
        self.message = None;
        // What is on this Mac changes outside the Store (an import, an
        // agent's edit, a delete in Settings): its pages read it again.
        if page != Page::Extensions && self.busy.is_none() {
            self.load_library();
        }
        if searched || returning {
            self.load_catalog();
        }
        cx.notify();
    }
    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.query == text {
            return;
        }
        if self.page != Page::Extensions || self.over() {
            self.set_page(Page::Extensions, cx);
        }
        self.query = text.to_owned();
        self.refresh_catalog(cx);
    }

    pub(crate) fn set_kind_filter(&mut self, filter: Option<usize>, cx: &mut Context<Self>) {
        if self.kind_filter != filter {
            self.kind_filter = filter;
            self.refresh_catalog(cx);
        }
    }

    fn refresh_catalog(&mut self, cx: &mut Context<Self>) {
        self.scroll.set_offset(Point::default());
        self.extensions_scroll = Point::default();
        self.message = None;
        self.load_catalog();
        cx.notify();
    }
    pub fn open_detail(&mut self, listing: Listing, cx: &mut Context<Self>) {
        self.waiting = None;
        if self
            .just_published
            .as_deref()
            .is_some_and(|coordinate| coordinate != listing.coordinate())
        {
            self.just_published = None;
        }
        // Opened again (Try Again, an edit): the same page, not one over it.
        let again = self
            .detail
            .as_ref()
            .is_some_and(|(open, _)| open.repo_id == listing.repo_id);
        if again {
            self.detail_scroll.set_offset(Point::default());
        } else {
            self.leave();
        }
        self.show_versions = false;
        self.owner_forks = None;
        self.fork_changes = None;
        self.source_paths = None;
        self.source_file = None;
        self.source_closed.clear();
        self.source_generation += 1;
        self.transitions
            .navigate(1., self.tokens.accessibility.reduce_motion);
        self.ensure_icons(listing.avatar_url.clone());
        self.detail = Some((listing, Load::Loading));
        self.message = None;
        self.load_detail();
        cx.notify();
    }
    /// Asks the Store for the open listing's page.
    fn load_detail(&mut self) {
        let Some((listing, load)) = &mut self.detail else {
            return;
        };
        *load = Load::Loading;
        let (handle, slug) = (listing.handle.clone(), listing.slug.clone());
        self.generation += 1;
        let generation = self.generation;
        self.run(move |client| {
            let detail = client
                .and_then(|mut c| c.detail(&handle, &slug))
                .map_err(|error| error.to_string())
                .and_then(|value| Detail::from_value(&value).ok_or_else(|| GENERIC.to_owned()));
            Reply::Detail(generation, Box::new(detail))
        });
    }
    pub(crate) fn open_owner(&mut self, coordinate: &str, cx: &mut Context<Self>) {
        if let Some(listing) = self
            .known_listings()
            .into_iter()
            .find(|item| item.coordinate() == coordinate)
        {
            self.open_detail(listing, cx);
            return;
        }
        let Some((handle, slug)) = coordinate.split_once('/') else {
            return;
        };
        let (handle, slug) = (handle.to_owned(), slug.to_owned());
        self.generation += 1;
        let generation = self.generation;
        self.run(move |client| {
            Reply::OwnerListing(
                generation,
                client
                    .and_then(|mut c| c.detail(&handle, &slug))
                    .map_err(load_error)
                    .and_then(|value| {
                        Listing::from_value(&value).ok_or_else(|| GENERIC.to_owned())
                    }),
            )
        });
    }

    fn installed_repo(&self, repo: &str) -> bool {
        matches!(&self.library, Load::Ready(items) if items.iter().any(|i| i.repo.as_deref() == Some(repo)))
    }
    /// The Library row of a listing: the Store install from its repository.
    fn installed(&self, listing: &Listing) -> Option<&Installed> {
        let Load::Ready(items) = &self.library else {
            return None;
        };
        items
            .iter()
            .find(|i| i.repo.as_deref() == Some(listing.repo_id.as_str()))
    }
    /// The Store install another listing put here under the same extension
    /// id (an original and its fork share one): installing `pick` replaces it.
    fn is_store_install(&self, id: &str) -> bool {
        matches!(&self.library, Load::Ready(items) if items.iter().any(|i| i.id == id))
    }
    fn replaced_by(&self, pick: &Pick) -> Option<&Installed> {
        let Load::Ready(items) = &self.library else {
            return None;
        };
        items
            .iter()
            .find(|i| i.id == pick.extension && i.repo.as_deref() != Some(pick.repo.as_str()))
    }
    /// The extension made on this Mac this listing was published from (by
    /// its coordinate). One that only shares the id is another extension:
    /// the listing isn't installed.
    fn local_installed(&self, listing: &Listing) -> Option<&Yours> {
        let coordinate = listing.coordinate();
        self.yours
            .iter()
            .find(|y| y.coordinate.as_deref() == Some(coordinate.as_str()))
    }
    /// The detail page's primary action, by the shipped precedence.
    pub fn action(&self, detail: &Detail) -> DetailAction {
        self.listing_action(&detail.listing, detail.declares_values)
    }

    fn listing_action(&self, listing: &Listing, declares_values: bool) -> DetailAction {
        let item = self
            .installed(listing)
            .map(|i| ItemFacts {
                group: ItemGroup::Store,
                health: if self.needs_trust(&i.id) {
                    Health::NeedsTrust
                } else {
                    Health::Ready
                },
                enabled: self.running(&i.id),
                fork: false,
                published_repo: None,
                update: i.update.is_some(),
                update_modified: false,
                removed: i.removed,
                publish: None,
            })
            .or_else(|| {
                self.local_installed(listing).is_some().then(|| ItemFacts {
                    group: ItemGroup::Store,
                    health: Health::Ready,
                    enabled: true,
                    fork: false,
                    published_repo: None,
                    update: false,
                    update_modified: false,
                    removed: false,
                    publish: None,
                })
            });
        let installing = self.busy.as_deref() == Some(listing.repo_id.as_str());
        detail_action(
            item.as_ref(),
            Some(&listing.repo_id),
            declares_values,
            installing,
            listing.latest.as_ref().and_then(|l| l.2),
        )
    }
    /// Installs (or updates to) a release, then every window rescans.
    pub fn install(&mut self, pick: Pick, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(source) = self.services.source.clone() else {
            self.message = Some(SIGNING.into());
            cx.notify();
            return;
        };
        let updating = self.installed_repo(&pick.repo);
        if updating {
            if matches!(
                &self.library,
                Load::Ready(items)
                    if items.iter().any(|i| {
                        i.repo.as_deref() == Some(pick.repo.as_str())
                            && i.release.as_deref() == Some(pick.release.as_str())
                    })
            ) {
                self.message = Some(format!("{} is already installed.", pick.name));
                cx.notify();
                return;
            }
        } else {
            if let Some(local) = self
                .yours
                .iter()
                .find(|y| y.id == pick.extension && !self.is_store_install(&y.id))
            {
                self.message = Some(local_clash_text(&pick.name, &local.name));
                cx.notify();
                return;
            }
            let replacing = self.replaced_by(&pick).is_some();
            if replacing && !pick.replace {
                // Asked first (`consent_then_install`): never replaced unasked.
                self.message = Some(format!(
                    "Another {} is installed. Open its page to replace it.",
                    pick.name
                ));
                cx.notify();
                return;
            }
            if !replacing
                && matches!(
                    &self.library,
                    Load::Ready(items) if items.iter().any(|i| i.id == pick.extension)
                )
            {
                self.message = Some(format!("{} is already installed.", pick.name));
                cx.notify();
                return;
            }
        }
        self.busy = Some(pick.repo.clone());
        self.message = None;
        let (kernel, profile) = (self.services.kernel.clone(), self.services.profile.clone());
        self.run(move |_| {
            match install_pick(&source, kernel.as_ref(), &profile, &pick, updating) {
                Ok((installed, counted)) => {
                    // The person allowed exactly what they were asked about,
                    // recorded with the install itself.
                    let mut said = installed_text(&pick.name, updating, &installed);
                    if pick.replace
                        && let Some(handle) = &pick.handle
                    {
                        said = format!("{} by @{handle} is installed.", pick.name);
                    }
                    Reply::Installed(
                        said,
                        matches!(installed.edits, Edits::Clashed(_)).then(|| pick.extension.clone()),
                        counted.map(|count| (pick.repo.clone(), count)),
                    )
                }
                Err(error) => Reply::Done(format!(
                    "Couldn’t {} {}. {error}",
                    if updating { "update" } else { "install" },
                    pick.name
                )),
            }
        });
        cx.notify();
    }
    /// Asks first (default Cancel); the folder and its values are archived.
    pub fn confirm_uninstall(
        &mut self,
        id: String,
        name: String,
        repo: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        use crate::alert::{Alert, Button};
        let Some(ns_window) = pm_shell::os_window(window) else {
            return;
        };
        let rx = Alert::new(
            format!("Uninstall {name}?"),
            "Its files move to the archive in your Powermove profile, and its settings are kept if you install it again.",
            vec![
                Button::new("Cancel", false).default().cancel(),
                Button::new("Uninstall", true).destructive(),
            ],
        )
        .sheet(&ns_window);
        cx.spawn(async move |this, cx| {
            if rx.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| v.uninstall(id, name, repo, cx));
            }
        })
        .detach();
    }
    pub fn uninstall(
        &mut self,
        id: String,
        name: String,
        repo: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(id.clone());
        let (kernel, profile) = (self.services.kernel.clone(), self.services.profile.clone());
        self.run(
            move |_| match store_install::uninstall(kernel.as_ref(), &profile, &id) {
                Ok(()) => {
                    pm_compat_runner::host::rescan_all();
                    let mut counted = None;
                    if let Some(repo) = repo {
                        // Named only if this app installed it from the Store.
                        pm_telemetry::store_removed(&id);
                        counted = crate::cloud::remember_install(&profile, &repo, None).map(|count| (repo, count));
                    }
                    Reply::Installed(format!("{name} is uninstalled."), None, counted)
                }
                Err(error) => Reply::Done(refusal(error)),
            },
        );
        cx.notify();
    }
    fn receive(&mut self, reply: Reply, cx: &mut Context<Self>) {
        let failure = match &reply {
            Reply::Shelves(_, Err(error)) => Some(error.as_str()),
            Reply::Detail(_, result) => result.as_ref().as_ref().err().map(String::as_str),
            Reply::Profile(_, result) => result.as_ref().as_ref().err().map(String::as_str),
            _ => None,
        };
        if let Some(error) = failure {
            crate::error_log::shared(cx)
                .borrow_mut()
                .push("Store", &pm_runtime_v8::plain_error(error));
        }
        match reply {
            Reply::Shelves(generation, result) if generation == self.shelves_generation => {
                self.shelves = match result {
                    Ok(shelves) => {
                        let urls: Vec<String> = shelves
                            .iter()
                            .flat_map(|s| s.listings.iter())
                            .filter_map(|l| l.icon_url.clone())
                            .collect();
                        self.ensure_icons(urls);
                        Load::Ready(shelves)
                    }
                    // Offline, the storefront last seen stays up.
                    Err(_) if matches!(self.shelves, Load::Ready(_)) => return,
                    Err(error) => Load::Failed(error),
                };
            }
            Reply::Catalog(reply) => {
                if let Some(error) = reply.error() {
                    crate::error_log::shared(cx)
                        .borrow_mut()
                        .push("Store", &pm_runtime_v8::plain_error(&error.to_string()));
                }
                if self.catalog.receive(reply)
                    && self.kind_filter.is_none()
                    && self.query.trim().is_empty()
                    && self.catalog.state == CatalogState::Ready
                {
                    self.all_listings = self.catalog_items();
                }
                let urls: Vec<String> = self
                    .catalog_items()
                    .into_iter()
                    .filter_map(|l| l.icon_url)
                    .collect();
                self.ensure_icons(urls);
            }
            Reply::Detail(generation, result) if generation == self.generation => {
                let mut pictures = Vec::new();
                if let Some((_, load)) = &mut self.detail {
                    *load = match *result {
                        Ok(detail) => {
                            let listing = &detail.listing;
                            pictures.extend(listing.icon_url.clone());
                            pictures.extend(listing.avatar_url.clone());
                            Load::Ready(detail)
                        }
                        Err(error) => Load::Failed(error),
                    };
                }
                self.ensure_icons(pictures);
                self.fetch_source_ahead();
            }
            Reply::Profile(generation, result) if generation == self.generation => {
                self.profile_arrived(*result);
            }
            Reply::OwnerListing(generation, result) if generation == self.generation => {
                match result {
                    Ok(listing) => self.open_detail(listing, cx),
                    Err(error) => self.message = Some(error),
                }
            }
            Reply::OwnerForks(generation, result)
                if generation == self.source_generation && self.owner_forks.is_some() =>
            {
                self.owner_forks = Some(result.map_or_else(Load::Failed, Load::Ready));
            }
            Reply::ForkChanges(generation, repo, result)
                if generation == self.source_generation =>
            {
                if self
                    .fork_changes
                    .as_ref()
                    .is_some_and(|(selected, _)| selected == &repo)
                {
                    self.fork_changes = Some((repo, result.map_or_else(Load::Failed, Load::Ready)));
                }
            }
            Reply::OwnerChanged(generation, listing, result) => {
                self.busy = None;
                if result.is_ok() {
                    self.just_published = None;
                    self.load_shelves();
                    self.load_catalog();
                    self.load_library();
                    if generation == self.generation {
                        self.open_detail(listing, cx);
                    }
                }
                self.message = Some(result.unwrap_or_else(|error| error));
            }
            Reply::SourceRelease(release, result)
                if self.source_fetching.as_ref() == Some(&release) =>
            {
                self.source_fetching = None;
                // Fetched ahead, it waits; a failure is asked again when the
                // source is opened.
                let waited = matches!(self.source_paths, Some(Load::Loading));
                let paths = match result {
                    Ok(files) => {
                        let paths = files.keys().cloned().collect();
                        self.readme = readme::find(files.keys()).and_then(|path| {
                            Some(Code::new(path, &source_text(&files[path])?))
                        });
                        self.source_release = Some((release, files));
                        Load::Ready(paths)
                    }
                    Err(error) => Load::Failed(error),
                };
                if waited {
                    self.source_paths = Some(paths);
                    self.read_main_source(cx);
                } else {
                    self.transitions.swap(Swap::Card, &self.tokens);
                }
            }
            Reply::Library(generation, mut items, yours, note, checked)
                if generation == self.library_generation =>
            {
                // A local listing keeps what the Store last said about each
                // install, until it is asked again.
                if (!checked || note.is_some())
                    && let Load::Ready(known) = &self.library
                {
                    for item in &mut items {
                        if let Some(was) = known
                            .iter()
                            .find(|k| k.id == item.id && k.release == item.release)
                        {
                            item.update = was.update.clone();
                            item.removed = was.removed;
                            item.update_facts = was.update_facts.clone();
                        }
                    }
                }
                if checked {
                    self.checking_updates = false;
                    self.store_unreachable = note.is_some();
                }
                self.library = Load::Ready(items);
                self.yours = yours;
            }
            Reply::Prepared(generation, result) if generation == self.publish_generation => {
                match *result {
                    Ok((prepared, draft, icon)) => {
                        if let Some(page) = &mut self.publishing {
                            page.name = draft.name.clone();
                            page.prepared = Some(prepared);
                            page.draft = draft;
                            page.icon = icon;
                            page.phase = PublishPhase::Editing;
                            page.fields.clear();
                        }
                        self.persist_publish();
                    }
                    Err(message) => {
                        self.publishing = None;
                        self.message = Some(message);
                    }
                }
            }
            Reply::Frozen(generation, result) if generation == self.publish_generation => {
                match *result {
                    Ok(frozen) => self.confirm_publish(frozen, cx),
                    Err(message) => {
                        if let Some(page) = &mut self.publishing {
                            page.phase = PublishPhase::Editing;
                            page.problem = Some(message);
                        }
                    }
                }
            }
            Reply::DraftIcon(generation, result) if generation == self.publish_generation => {
                if let Some(page) = &mut self.publishing
                    && page.phase == PublishPhase::Editing
                {
                    match result {
                        Ok((png, icon)) => {
                            page.draft.icon_png = Some(png);
                            page.icon = Some(icon);
                            page.problem = None;
                        }
                        Err(error) => page.problem = Some(error),
                    }
                    self.persist_publish();
                }
            }
            Reply::PublishProgress(generation, progress)
                if generation == self.publish_generation =>
            {
                if let Some(page) = &mut self.publishing {
                    page.phase = match progress {
                        crate::publish::Progress::Uploading(files) => {
                            PublishPhase::Uploading(files)
                        }
                        crate::publish::Progress::Publishing => PublishPhase::Publishing,
                    };
                }
            }
            Reply::Published(generation, coordinate, result)
                if generation == self.publish_generation =>
            {
                match result {
                    Ok(_) => {
                        self.publishing = None;
                        self.just_published = Some(coordinate.clone());
                        self.load_library();
                        self.load_shelves();
                        self.load_catalog();
                        self.open_owner(&coordinate, cx);
                        self.message = Some("Published. It’s live in the Store.".into());
                    }
                    Err(error) => {
                        if let Some(page) = &mut self.publishing {
                            page.phase = PublishPhase::Editing;
                            page.problem = Some(error);
                        }
                    }
                }
            }
            Reply::IconUpdated(result) => {
                let refreshed = result.is_ok();
                self.message = Some(result.unwrap_or_else(|e| e));
                self.busy = None;
                if refreshed {
                    self.icons.clear();
                    self.load_shelves();
                    self.load_library();
                }
            }
            Reply::IconLoaded(url, image) => {
                self.icons.insert(url, image);
            }
            Reply::Done(message) => {
                self.message = Some(message);
                self.setup_after = None;
                if self.busy.take().is_some() {
                    self.load_library();
                }
            }
            Reply::Installed(message, history, counted) => {
                if let Some((repo, count)) = counted {
                    self.counted(&repo, count);
                }
                self.message_history = history.map(|id| (message.clone(), id));
                self.message = Some(message);
                if self.busy.take().is_some() {
                    self.load_library();
                }
            }
            _ => {}
        }
        cx.notify();
    }
    /// The Store's install count for a listing, as it answered an install
    /// or uninstall report: every copy of it this window holds says so now,
    /// not after the cached pages expire.
    pub(crate) fn counted(&mut self, repo: &str, count: u64) {
        let listings = self
            .all_listings
            .iter_mut()
            .chain(self.detail.iter_mut().flat_map(open_listing))
            .chain(self.profile.iter_mut().flat_map(ProfilePage::listings))
            .chain(self.trail.iter_mut().flat_map(Place::listings))
            .chain(match &mut self.shelves {
                Load::Ready(shelves) => shelves.iter_mut().flat_map(|s| s.listings.iter_mut()).collect(),
                _ => vec![],
            });
        for listing in listings.filter(|l| l.repo_id == repo) {
            listing.install_count = count;
        }
        for item in self.catalog.items.iter_mut().filter(|i| i["repoId"] == repo) {
            item["installCount"] = json!(count);
        }
    }
    /// The kind or search page's rows once its request answered.
    #[cfg(test)]
    pub fn rows_for_tests(&self) -> Vec<String> {
        if self.catalog.state != CatalogState::Ready {
            return vec!["(loading)".into()];
        }
        self.catalog_items().into_iter().map(|l| l.slug).collect()
    }
    pub fn publish(&mut self, id: String, window: &Window, cx: &mut Context<Self>) {
        self.owner = pm_shell::os_window(window);
        if self.busy.is_some() || self.publishing.is_some() {
            return;
        }
        let installed = match &self.library {
            Load::Ready(items) => items.iter().find(|item| item.id == id).map(|item| &item.name),
            _ => None,
        };
        let name = self
            .yours
            .iter()
            .find(|item| item.id == id)
            .map(|item| &item.name)
            .or(installed)
            .map_or_else(|| id.clone(), Clone::clone);
        self.close_places();
        self.page = Page::MadeByYou;
        self.message = None;
        self.publishing = Some(PublishPage::new(id, name));
        self.prepare_publish(cx);
    }

    fn prepare_publish(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &mut self.publishing else {
            return;
        };
        self.publish_generation += 1;
        let generation = self.publish_generation;
        let id = page.id.clone();
        page.phase = PublishPhase::Preparing;
        page.problem = None;
        let (account, profile) = (self.services.account.clone(), self.services.profile.clone());
        self.run(move |_| {
            let mut http = account();
            let result = crate::publish::prepare(&mut http, &profile, &id, &crate::publish::trial)
                .map(|prepared| {
                    let mut draft = Draft::for_plan(&prepared.plan);
                    if prepared.plan.first_publish {
                        draft.icon_png = crate::publish::default_icon_png(&prepared);
                        draft.notes = prepared.plan.listing["about"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                    }
                    if let Some(saved) = crate::publish::read_draft(&profile, &id)
                        && saved.last_version == prepared.plan.last_version
                    {
                        draft = saved.draft;
                    }
                    if !prepared.plan.first_publish {
                        let listing = Draft::for_plan(&prepared.plan);
                        draft.name = listing.name;
                        draft.tagline = listing.tagline;
                        draft.category = listing.category;
                    }
                    draft.visibility = "public".into();
                    crate::publish::draft_reasons(&prepared, &mut draft);
                    let icon = draft
                        .icon_png
                        .as_deref()
                        .and_then(publish_page::decode_icon);
                    (Arc::new(prepared), draft, icon)
                });
            Reply::Prepared(generation, Box::new(result))
        });
        cx.notify();
    }

    fn close_publish(&mut self, cx: &mut Context<Self>) {
        if self
            .publishing
            .as_ref()
            .is_some_and(|page| !page.phase.closable())
        {
            return;
        }
        self.persist_publish();
        self.publish_generation += 1;
        self.publishing = None;
        self.transitions.set_agent_sidebar(false, true);
        self.set_page(Page::MadeByYou, cx);
        self.load_library();
    }

    fn persist_publish(&mut self) {
        let Some(page) = &mut self.publishing else {
            return;
        };
        let Some(prepared) = &page.prepared else {
            return;
        };
        let draft = crate::publish::SavedDraft {
            draft: page.draft.clone(),
            last_version: prepared.plan.last_version.clone(),
        };
        page.saved = crate::publish::save_draft(&self.services.profile, &page.id, &draft).is_ok();
    }

    fn submit_publish(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &mut self.publishing else {
            return;
        };
        if page.phase != PublishPhase::Editing {
            return;
        }
        let Some(prepared) = page.prepared.clone() else {
            return;
        };
        let Ok(mut form) = page.draft.form(&prepared.plan) else {
            return;
        };
        if prepared.plan.first_publish {
            if let Some(form) = form.as_object_mut() {
                form.remove("notes");
            }
            let about = page.draft.notes.trim();
            if !about.is_empty() {
                form["listing"]["about"] = json!(about);
            }
        }
        page.phase = PublishPhase::Freezing;
        page.problem = None;
        let generation = self.publish_generation;
        self.run(move |_| {
            Reply::Frozen(
                generation,
                Box::new(crate::publish::freeze(&prepared, &form, now_seconds())),
            )
        });
        cx.notify();
    }

    /// Confirm the same frozen snapshot that will be uploaded.
    fn confirm_publish(&mut self, frozen: crate::publish::Frozen, cx: &mut Context<Self>) {
        use crate::alert::{Alert, Button};
        let Some(page) = &mut self.publishing else {
            return;
        };
        let Some(owner) = self.owner.clone() else {
            page.phase = PublishPhase::Editing;
            page.problem = Some("Publishing needs an app window.".into());
            return;
        };
        page.phase = PublishPhase::Confirming;
        let generation = self.publish_generation;
        let (message, detail) = frozen.confirmation();
        let rx = Alert::new(
            message,
            detail,
            vec![
                Button::new("Publish", true).default(),
                Button::new("Cancel", false).cancel(),
            ],
        )
        .sheet(&owner);
        cx.spawn(async move |this, cx| {
            let publish = rx.recv().await == Ok(Some(true));
            let _ = this.update(cx, |v, cx| {
                if generation == v.publish_generation {
                    v.upload(publish.then_some(frozen), cx);
                }
            });
        })
        .detach();
    }

    fn upload(&mut self, frozen: Option<crate::publish::Frozen>, cx: &mut Context<Self>) {
        let Some(page) = &mut self.publishing else {
            return;
        };
        let Some(frozen) = frozen else {
            page.phase = PublishPhase::Editing;
            cx.notify();
            return;
        };
        let Some(prepared) = page.prepared.clone() else {
            return;
        };
        page.phase = PublishPhase::Uploading(None);
        let (account, profile) = (self.services.account.clone(), self.services.profile.clone());
        let generation = self.publish_generation;
        let tx = self.tx.clone();
        let coordinate = frozen.coordinate.clone();
        self.run(move |_| {
            let mut http = account();
            let result = crate::publish::upload_with_progress(
                &mut http,
                &profile,
                &prepared,
                frozen,
                |progress| {
                    let _ = tx.send_blocking(Reply::PublishProgress(generation, progress));
                },
            );
            if result.is_ok() {
                crate::publish::remove_draft(&profile, &prepared.plan.local_id);
            }
            Reply::Published(generation, coordinate, result)
        });
        cx.notify();
    }

    fn recheck_publish(&mut self, cx: &mut Context<Self>) {
        if self
            .publishing
            .as_ref()
            .is_none_or(|page| page.phase != PublishPhase::Editing)
        {
            return;
        }
        self.persist_publish();
        self.prepare_publish(cx);
    }

    fn choose_publish_icon(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self
            .publishing
            .as_ref()
            .is_none_or(|page| page.phase != PublishPhase::Editing)
        {
            return;
        }
        let Some(owner) = pm_shell::os_window(window) else {
            return;
        };
        let rx = crate::platform::choose_paths(
            &owner,
            false,
            false,
            &["png", "jpg", "jpeg"],
            "Choose Icon",
        );
        let generation = self.publish_generation;
        cx.spawn(async move |this, cx| {
            if let Ok(mut paths) = rx.recv().await
                && let Some(path) = paths.pop()
            {
                let _ = this.update(cx, |v, _| {
                    v.run(move |_| {
                        let result = std::fs::read(path)
                            .map_err(|_| "Powermove couldn’t read that image file.".to_owned())
                            .and_then(|bytes| crate::publish::prepare_icon_png(&bytes))
                            .and_then(|png| {
                                publish_page::decode_icon(&png)
                                    .map(|image| (png, image))
                                    .ok_or("Powermove couldn’t display that icon.".to_owned())
                            });
                        Reply::DraftIcon(generation, result)
                    });
                });
            }
        })
        .detach();
    }

    /// Library › Made by You › Change Icon…: pick a PNG/JPEG and update the
    /// existing Store listing via `PATCH /v1/repos/:handle/:slug`.
    pub fn change_icon(
        &mut self,
        id: String,
        coordinate: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || self.publishing.is_some() {
            return;
        }
        let Some(owner) = pm_shell::os_window(window) else {
            return;
        };
        let rx = crate::platform::choose_paths(
            &owner,
            false,
            false,
            &["png", "jpg", "jpeg"],
            "Choose Icon",
        );
        cx.spawn(async move |this, cx| {
            if let Ok(mut paths) = rx.recv().await
                && let Some(path) = paths.pop()
            {
                let _ = this.update(cx, |v, cx| v.upload_icon(id, coordinate, path, cx));
            }
        })
        .detach();
    }
    fn upload_icon(
        &mut self,
        id: String,
        coordinate: Option<String>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || self.publishing.is_some() {
            return;
        }
        self.busy = Some(id.clone());
        self.message = None;
        let account = self.services.account.clone();
        self.run(move |_| {
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return Reply::IconUpdated(Err(
                        "Powermove couldn’t read that image file.".to_owned()
                    ));
                }
            };
            let mut http = account();
            Reply::IconUpdated(crate::publish::update_icon(
                &mut http,
                coordinate.as_deref(),
                &id,
                &bytes,
            ))
        });
        cx.notify();
    }
    fn catalog_items(&self) -> Vec<Listing> {
        self.catalog
            .items
            .iter()
            .filter_map(Listing::from_value)
            .collect()
    }
    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.native_content.get() && event.keystroke.key != "escape" {
            return;
        }
        if matches!(event.keystroke.key.as_str(), "f" | "k") && event.keystroke.modifiers.secondary() {
            if let Some(field) = &self.search {
                field.read(cx).focus();
            }
            return;
        }
        if event.keystroke.key == "escape" {
            if self.publishing.as_ref().is_some_and(|p| p.agent_open) {
                cx.stop_propagation();
                self.close_publish_agent(cx);
                return;
            }
            if self.publishing.is_some() {
                cx.stop_propagation();
                self.close_publish(cx);
                return;
            }
            if !self.over() && self.embedded {
                pm_shell::send_menu_command("closeTab");
            } else {
                self.back(cx);
            }
        }
    }
}

const CATEGORIES: [(&str, &str); 7] = [
    ("effects", "Effect"),
    ("transitions", "Transition"),
    ("panels", "Panel"),
    ("themes", "Theme"),
    ("commands", "Commands"),
    ("layers", "Layer"),
    ("tools", "Tool"),
];
fn install_pick(
    source: &store_install::Source,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    pick: &Pick,
    updating: bool,
) -> Result<(store_install::Installed, Option<u64>), String> {
    let installed = store_install::install_from(
        source,
        kernel,
        profile,
        "native",
        &store_install::Request {
            release: &pick.release,
            repo: &pick.repo,
            extension: &pick.extension,
            version: &pick.version,
            declared: pick.declared.as_deref(),
            approved: &pick.approved,
        },
    )
    .map_err(refusal)?;
    pm_compat_runner::host::rescan_all();
    pm_telemetry::store_installed(&pick.extension, !updating);
    let counted = crate::cloud::remember_install(profile, &pick.repo, Some(&pick.release));
    Ok((installed, counted))
}
/// The message line after an install or update: what became of edits made
/// on this Mac, in one sentence, and whether History has caught up.
fn installed_text(name: &str, updating: bool, installed: &store_install::Installed) -> String {
    let said = match &installed.edits {
        _ if !updating => format!("{name} is installed."),
        Edits::None => format!("{name} is updated."),
        Edits::Kept => format!("{name} is updated, and your edits are kept."),
        Edits::Clashed(files) if installed.history_pending => {
            format!(
                "{name} is updated. Your edits to {} clashed with it; they’re kept, and History shows them once it catches up.",
                files_text(files)
            )
        }
        Edits::Clashed(files) => format!(
            "{name} is updated. Your edits to {} clashed with it, so they’re in History, one version back.",
            files_text(files)
        ),
    };
    let mut said = said;
    if !installed.set_aside.is_empty() {
        said.push_str(&format!(
            " This version has its own {}, so yours stayed with the earlier files in the archive in your Powermove profile.",
            files_text(&installed.set_aside)
        ));
    }
    if installed.history_pending && !matches!(installed.edits, Edits::Clashed(_)) {
        return format!("{said} History couldn’t be updated yet; Powermove tries again when it next opens.");
    }
    said
}
fn files_text(files: &[String]) -> String {
    match files {
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        more => format!("{} files", more.len()),
    }
}

/// Installing a listing over another listing's install of the same
/// extension (an original and its fork): who each is, and that the edits
/// made to the one installed stay in its History.
pub(crate) fn replace_words(
    name: &str,
    old_handle: Option<&str>,
    new_handle: Option<&str>,
) -> (String, String) {
    let old = old_handle.map_or_else(|| name.to_owned(), |h| format!("{name} by @{h}"));
    let new = new_handle.map_or_else(|| "this version".to_owned(), |h| format!("@{h}’s version"));
    (
        format!("Replace {old} with {new}?"),
        "Only one of them can be installed. Your edits to the one you have stay in its History, there if you install it again.".to_owned(),
    )
}
/// Installing a listing whose extension shares its id with one made on
/// this Mac: it would replace that one, which is never done unasked.
pub(crate) fn local_clash_text(name: &str, local: &str) -> String {
    format!(
        "{name} can’t be installed beside the {local} you made on this Mac. Delete yours in Settings › Mods & Extensions first."
    )
}
/// The original's name in "Forked from", never its `handle/slug`: its
/// listing's when this window has seen it, else the fork's own (a fork keeps
/// its original's name unless renamed).
pub(crate) fn fork_origin_name(
    origin: &pm_services::surfaces::store::ForkOrigin,
    known: &[Listing],
    fork_name: &str,
) -> String {
    known
        .iter()
        .find(|listing| listing.repo_id == origin.repo_id)
        .map(|listing| listing.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(fork_name.trim())
        .to_owned()
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
/// An install or uninstall failure as the sentence the Store gave for it.
fn refusal(error: pm_runtime_v8::Error) -> String {
    store_install::said(error, "Powermove couldn’t change this extension. Try again.")
}
/// A publish form's first problem, as one sentence.
fn problem_text(
    problem: &pm_services::surfaces::publishing::FieldProblem,
    plan: &pm_services::surfaces::publishing::Plan,
    version: &str,
) -> String {
    match problem.problem {
        Problem::VersionRequired => "Enter a version, such as 1.0.0.".into(),
        Problem::VersionInvalid => "Use a version like 1.2.3.".into(),
        Problem::VersionNotHigher => format!(
            "Use a version higher than {}.",
            plan.highest_version().unwrap_or("the last one")
        ),
        Problem::VersionWithdrawn => format!(
            "{} was used before and withdrawn. Choose a higher version.",
            version.trim()
        ),
        Problem::NotesTooLong => "Release notes can be up to 4,000 characters.".into(),
        Problem::NameRequired => "Add a name for the Store.".into(),
        Problem::NameTooLong => "Names can be up to 80 characters.".into(),
        Problem::TaglineTooLong => "Taglines can be up to 160 characters.".into(),
        Problem::WaiverTooShort | Problem::WaiverTooLong => format!(
            "{} looks like a random key. Remove it, or add `// powermove-secret-ok: <why>` beside it.",
            problem.field
        ),
        _ => "This extension can’t be published as it is.".into(),
    }
}
pub(crate) fn publish_sign_in_message(service: bool, window: bool) -> (&'static str, bool) {
    if !service {
        (
            "Publishing needs a Powermove account, which isn't available in this build yet.",
            false,
        )
    } else if !window {
        (
            "Sign in to publish. The sign-in sheet needs an app window.",
            false,
        )
    } else {
        (crate::publish::SIGN_IN, true)
    }
}

/// A release's files by path.
type SourceFiles = std::collections::BTreeMap<String, Vec<u8>>;
/// A release's files from its objects: every object must hash to its id, the
/// tree must be whole, and the commit the one the Store names (when it does).
fn source_files(frames: &[u8], commit: Option<&str>) -> Result<SourceFiles, String> {
    let unreadable = || "Powermove couldn't read this release's files.".to_owned();
    let release = pm_ext_history::Release::parse(frames).map_err(|_| unreadable())?;
    if commit.is_some_and(|commit| release.imported.commit.to_string() != commit) {
        return Err(unreadable());
    }
    Ok(release
        .files()
        .map_err(|_| unreadable())?
        .into_iter()
        .map(|(path, file)| (path, file.data))
        .collect())
}
/// The listing's extension as it would be installed here.
#[derive(Clone)]
struct Here {
    id: String,
    repo: String,
    version: String,
}
impl Here {
    fn new(listing: &Listing, release: &pm_services::surfaces::store::Release) -> Self {
        Self {
            id: listing.slug.clone(),
            repo: listing.repo_id.clone(),
            version: release.version.clone(),
        }
    }
}
/// The largest release whose files are fetched when its page opens; a
/// larger one's wait until they are asked for.
const SOURCE_AHEAD: u64 = 4 * 1024 * 1024;
/// The release a listing offers now.
fn live_release(detail: &Detail) -> Option<&pm_services::surfaces::store::Release> {
    let latest = detail.listing.latest.as_ref()?;
    detail.releases.iter().find(|release| release.id == latest.0)
}
/// Release `release`'s files from this Mac's history, when it is the release
/// installed here: the Store's commit when history holds it (an install
/// from objects), else the version tagged with its number, else the version
/// its install recorded (an install from its archive). History checks every
/// object and bounds the expansion.
fn installed_source(
    profile: &std::path::Path,
    here: &Here,
    release: &str,
    commit: Option<&str>,
) -> Option<SourceFiles> {
    if !pm_ext_history::extension_id(&here.id) {
        return None;
    }
    let marker = pm_compat_runner::store_host::marker(&profile.join("extensions").join(&here.id))?;
    if marker["releaseId"] != release || marker["repoId"] != here.repo.as_str() {
        return None;
    }
    let history = pm_ext_history::History::new(profile);
    let key = pm_ext_history::store_key(&here.repo, &here.id);
    let held = commit
        .and_then(|c| pm_ext_history::ObjectId::from_hex(c.as_bytes()).ok())
        .and_then(|c| history.version(&key, c).ok())
        .or_else(|| {
            let release = history.release(&key, &here.version).ok()??;
            history.version(&key, release).ok()
        })
        .or_else(|| {
            history
                .log(&key, 1000)
                .ok()?
                .into_iter()
                .find(|v| v.trailer("Release") == Some(release))
        })?;
    let files = history.files(&key, held.tree).ok()?;
    Some(
        files
            .into_iter()
            .map(|(path, file)| (path, file.data))
            .collect(),
    )
}
/// A file as text for its preview: UTF-8, up to 512 KB.
fn source_text(bytes: &[u8]) -> Option<String> {
    (bytes.len() <= 512 * 1024)
        .then(|| std::str::from_utf8(bytes).ok())
        .flatten()
        .map(|text| text.trim_start_matches('\u{feff}').to_owned())
}
const GENERIC: &str = "Something went wrong. Try again.";
const SIGNING: &str = "Installing from the Store isn't available in this build.";
/// One folder of a release's files: its folders, then its files, each by
/// name. A file carries its index in `paths`.
fn folder_entries<'a>(paths: &'a [String], folder: &str) -> Vec<(&'a str, Option<usize>)> {
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for (i, path) in paths.iter().enumerate() {
        let inside = if folder.is_empty() {
            Some(path.as_str())
        } else {
            path.strip_prefix(folder)
                .and_then(|rest| rest.strip_prefix('/'))
        };
        let Some(rest) = inside else { continue };
        match rest.split_once('/') {
            Some((name, _)) if folders.contains(&name) => {}
            Some((name, _)) => folders.push(name),
            None => files.push((rest, Some(i))),
        }
    }
    folders.sort_by_key(|name| name.to_lowercase());
    files.sort_by_key(|(name, _)| name.to_lowercase());
    folders
        .into_iter()
        .map(|name| (name, None))
        .chain(files)
        .collect()
}

/// What an extension may do, in full sentences.
fn trust_words(detail: &Detail) -> String {
    let mut lines: Vec<_> = permission_lines(&detail.listing.permissions)
        .into_iter()
        .map(|(label, _)| format!("{label}."))
        .collect();
    if !detail.link_hosts.is_empty() {
        lines.push(format!(
            "Opens {} in your browser without asking.",
            detail.link_hosts.join(", ")
        ));
    }
    if lines.is_empty() {
        lines.push("This extension asks for no extra permissions.".into());
    }
    lines.push("Checked on every version before it went live.".into());
    lines.join(" ")
}
/// The file a release opens on: its entry, else its first source file.
fn main_file(paths: &[String]) -> Option<&String> {
    let entry = |path: &&String| {
        let name = path.rsplit('/').next().unwrap_or(path);
        name.starts_with("index.") || name.starts_with("main.")
    };
    let script = |path: &&String| file_symbol(path) == "file.code";
    paths
        .iter()
        .filter(script)
        .filter(entry)
        .min_by_key(|path| path.matches('/').count())
        .or_else(|| paths.iter().find(script))
        .or_else(|| paths.first())
}
/// A file's icon by its extension.
fn file_symbol(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    match extension.as_str() {
        "json" | "jsonc" => "file.data",
        "md" | "txt" => "doc.text",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => "photo",
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "glsl" | "frag" | "vert" | "wgsl"
        | "metal" | "css" | "scss" | "html" | "svelte" => "file.code",
        _ => "file",
    }
}

/// A failed read, as one sentence for the person who asked (v1.2.0 `actionErrorText`).
fn load_error(error: pm_services::ServiceError) -> String {
    match error.code {
        ServiceErrorCode::Offline => "Can’t reach the Store. Check your connection and try again.",
        ServiceErrorCode::NotFound => "This extension isn’t on the Store.",
        _ => GENERIC,
    }
    .into()
}
fn uuid_like(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}
/// Total size in bytes of regular files inside an extension folder, without
/// following symlinks.
fn directory_size(root: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}
/// Extensions made on this Mac (no Store marker), with what was published.
pub fn yours(profile: &std::path::Path) -> Vec<Yours> {
    let provenance: Value = std::fs::read(profile.join("extensions-provenance.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut made: Vec<_> = discovery::scan(&[profile.join("extensions")])
        .into_iter()
        // Made here, or a Store install the person published as their own.
        .filter(|found| found.store.is_none() || provenance[&found.id]["published"].is_object())
        .collect();
    // Edits can replace the whole folder. Its history survives those swaps,
    // but may have started after the extension was originally created.
    let history = pm_ext_history::History::new(profile);
    made.sort_by_cached_key(|found| {
        let key = match found
            .store
            .as_ref()
            .and_then(|store| store["repoId"].as_str())
        {
            Some(repo) => pm_ext_history::store_key(repo, &found.id),
            None => format!("local~{}", found.id),
        };
        let history_dir = history.root().join(key);
        let created = [&found.directory, &history_dir]
            .into_iter()
            .filter_map(|path| std::fs::symlink_metadata(path).ok()?.created().ok())
            .min();
        // Stable sort preserves discovery's ID order for ties and missing dates.
        std::cmp::Reverse(created)
    });
    made.into_iter()
        .map(|found| {
            let manifest = found.manifest.as_ref().ok();
            let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
            let size_bytes = directory_size(&found.directory);
            let record = &provenance[&found.id]["published"];
            let published = text(record.get("version"));
            // A fork's folder keeps the version it was installed as; its
            // own listing's is the one it published.
            let version = match (&found.store, &published) {
                (Some(_), Some(published)) => published.clone(),
                _ => text(manifest.and_then(|m| m.get("version"))).unwrap_or_default(),
            };
            let changed = record["publishedTreeSha"].as_str().map_or_else(
                || published.as_ref().is_some_and(|last| last != &version),
                |tree| crate::publish::local_tree_changed(profile, &found.id, tree),
            );
            Yours {
                name: text(manifest.and_then(|m| m.get("name"))).unwrap_or(found.id.clone()),
                version,
                size_bytes,
                api: manifest.and_then(manifest_api),
                published,
                coordinate: text(record.get("coordinate")),
                category: manifest
                    .map(crate::publish::category)
                    .unwrap_or_default()
                    .into(),
                changed,
                broken: found.manifest.as_ref().err().cloned(),
                id: found.id,
            }
        })
        .collect()
}
/// The Store installs in this profile's extensions folder.
pub fn scan(kernel: &dyn StoreAuthority, profile: &std::path::Path) -> Vec<Installed> {
    discovery::scan(&[profile.join("extensions")])
        .into_iter()
        .filter_map(|found| {
            let marker = found.store.clone()?;
            let manifest = found.manifest.as_ref().ok();
            let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
            let size_bytes = directory_size(&found.directory);
            let full_access_allowed = store_install::full_access(kernel, &found);
            let decided = store_install::decided(kernel, &found);
            let waiting = store_install::waiting(kernel, &found);
            // The release it was installed as, whatever its folder's
            // manifest names now.
            let version = store_install::installed_release_version(kernel, &found)
                .or_else(|| text(manifest.and_then(|m| m.get("version"))))
                .unwrap_or_default();
            Some(Installed {
                name: text(manifest.and_then(|m| m.get("name"))).unwrap_or(found.id.clone()),
                version,
                size_bytes,
                api: manifest.and_then(manifest_api),
                repo: text(marker.get("repoId")),
                release: text(marker.get("releaseId")),
                id: found.id,
                update: None,
                update_facts: UpdateFacts::default(),
                permissions: manifest.map(|m| manifest_strings(m, "permissions")),
                decided,
                links: manifest.map(|m| manifest_strings(m, "links")),
                category: manifest
                    .map(crate::publish::category)
                    .unwrap_or_default()
                    .into(),
                tagline: text(manifest.and_then(|m| m.get("description"))).unwrap_or_default(),
                broken: manifest.is_none(),
                full_access_allowed,
                waiting,
                removed: false,
            })
        })
        .collect()
}
fn manifest_api(manifest: &Value) -> Option<u32> {
    manifest["apiVersion"].as_u64().and_then(|api| api.try_into().ok())
}
/// The end of a row's facts: the extension API it is written for.
fn api_fact(api: Option<u32>) -> String {
    api.map(|api| format!(" · API v{api}")).unwrap_or_default()
}
fn manifest_strings(manifest: &Value, field: &str) -> Vec<String> {
    manifest[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn today() -> (i32, u32, u32) {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    pm_services::surfaces::store::civil_from_days(days)
}

impl StoreWindow {
    fn button(
        &self,
        id: impl Into<SharedString>,
        label: &str,
        enabled: bool,
        primary: bool,
    ) -> Push {
        Push::new(id, label.to_owned(), enabled, primary, &self.tokens, self.kit())
    }
    /// A placeholder's block, `width` × `height`.
    fn skeleton_block(&self, width: f32, height: f32, corner: f32) -> Div {
        let t = &self.tokens;
        // Ink reads fainter on the light page, where the blocks all but
        // vanished and a slow load looked like an empty one.
        let strength = if t.scheme == pm_design::Scheme::Light {
            2.5
        } else {
            1.5
        };
        div()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .corner(t, corner)
            .bg(ink(t.colors.text, t.translucency.hover * strength))
    }

    /// The page's own shape while it loads: the same card, header and rows,
    /// breathing as one.
    fn skeleton(&self, kind: Skeleton) -> Div {
        let t = &self.tokens;
        let m = &t.metrics;
        let bar = |width: f32| self.skeleton_block(width, t.space.md + t.space.hair, t.radius.xs);
        let button = || self.skeleton_block(m.control * 2., m.control, m.control / 2.);
        let page = div().flex().flex_col().gap(px(t.space.xl));
        let page = if kind == Skeleton::Detail {
            let strip = div()
                .flex()
                .items_center()
                .gap(px(t.space.xl))
                .h(px(m.control))
                .child(button())
                .children([64., 48., 56.].map(bar))
                .child(div().flex_1())
                .child(button());
            let head = self
                .card_head()
                .child(self.skeleton_block(HEAD_SYMBOL, HEAD_SYMBOL, HEAD_SYMBOL / 2.))
                .child(bar(96.))
                .child(div().flex_1())
                .child(bar(48.));
            let rows = [(48., 144.), (40., 72.), (88., 24.), (72., 176.), (56., 32.), (48., 88.)]
                .map(|(name, value)| {
                    self.table_row()
                        .child(self.skeleton_block(ROW_SYMBOL, ROW_SYMBOL, t.radius.xs))
                        .child(div().flex_none().w(px(m.value_column * 1.5)).child(bar(name)))
                        .child(bar(value))
                        .into_any_element()
                });
            page.child(strip).child(self.list_card(head, rows.into()))
        } else if kind == Skeleton::Profile {
            let facts = div()
                .flex()
                .items_center()
                .gap(px(t.space.xl))
                .h(px(m.control))
                .children([72., 112., 104.].map(bar));
            let icon = profile_page::SHARE_ICON;
            let rows = [(64., 176.), (88., 136.), (48., 208.), (104., 160.), (72., 192.)]
                .map(|(name, value)| {
                    self.table_row()
                        .child(self.skeleton_block(icon, icon, t.radius.sm))
                        .child(div().flex_none().w(px(m.value_column * 1.5)).child(bar(name)))
                        .child(bar(value))
                        .child(div().flex_1())
                        .child(bar(56.))
                        .into_any_element()
                });
            page.child(facts)
                .child(self.list_card(self.card_head().child(bar(80.)), rows.into()))
        } else {
            let rows = [(112., 312.), (88., 264.), (152., 344.), (72., 288.), (104., 232.)]
                .map(|(name, tagline)| {
                    self.list_line()
                        .child(self.skeleton_block(self.row_icon(), self.row_icon(), t.radius.lg))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(t.space.lg))
                                .children([name, tagline, 160.].map(bar)),
                        )
                        .child(button())
                        .into_any_element()
                });
            // The catalogue's filter and sort, so the list lands where it was.
            let filters = (kind == Skeleton::Catalogue).then(|| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.skeleton_block(m.control * 7., m.control, m.control / 2.))
                    .child(bar(96.))
            });
            page.children(filters)
                .child(self.rows_card(rows.into()))
        };
        let breath = (self.transitions.phase() * std::f32::consts::TAU).cos();
        page.opacity(0.75 + 0.25 * breath)
    }


    fn settling(
        &self,
        kind: Skeleton,
        loading: bool,
        content: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Div {
        let placeholder = || self.skeleton(kind);
        if loading {
            let what = if kind == Skeleton::Profile { "profile" } else { "extensions" };
            let slow = self.waiting.as_ref().is_some_and(|wait| wait.slow);
            return div()
                .flex()
                .flex_col()
                .gap(px(self.tokens.space.xl))
                .children(slow.then(|| {
                    self.notice_row("clock", "This is taking longer than usual", cx)
                        .debug_selector(|| "store-slow".into())
                }))
                .child(
                    div()
                        .id("store-loading")
                        .debug_selector(|| "store-skeleton".into())
                        .role(Role::Status)
                        .aria_label(if slow {
                            format!("Still loading {what}. This is taking longer than usual.")
                        } else {
                            format!("Loading {what}")
                        })
                        .child(placeholder()),
                );
        }
        let fade = self.transitions.fade();
        div()
            .relative()
            .child(div().opacity(fade).child(content))
            .when(self.transitions.placeholder() == Some(kind), |body| {
                body.child(
                    div()
                        .id("store-loading-out")
                        .aria_hidden()
                        .absolute()
                        .inset_0()
                        .opacity(1. - fade)
                        .child(placeholder()),
                )
            })
    }
    /// Starts the clock on a load, once each, and forgets it when it ends.
    fn watch_load(&mut self, loading: Option<Skeleton>, cx: &mut Context<Self>) {
        if self.waiting.as_ref().map(|wait| wait.kind) == loading {
            return;
        }
        self.waiting = loading.map(|kind| Waiting {
            kind,
            slow: false,
            _timer: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLOW_LOAD).await;
                let _ = this.update(cx, |v, cx| {
                    if let Some(wait) = &mut v.waiting {
                        wait.slow = true;
                        cx.notify();
                    }
                });
            }),
        });
    }
    /// Asks the Store again for the page showing; an earlier answer still on
    /// its way is dropped.
    fn retry_button(&self, cx: &mut Context<Self>) -> Push {
        self.button("store-retry", "Try Again", true, false)
            .on_click(cx.listener(|v, _, _, cx| {
                v.waiting = None;
                if v.detail.is_some() {
                    v.load_detail();
                } else if v.profile.is_some() {
                    v.load_profile();
                } else if v.page == Page::Extensions {
                    v.load_shelves();
                    v.load_catalog();
                } else {
                    v.load_library();
                }
                cx.notify();
            }))
    }
    /// One line about the connection over the page's rows, with Try Again.
    fn notice_row(&self, symbol: &str, text: &'static str, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        self.outline_card().child(
            self.table_row()
                .py(px(t.space.md))
                .child(
                    self.kit()
                        .symbol(symbol, ROW_SYMBOL, Weight::Regular, t.colors.muted),
                )
                .child(div().flex_1().min_w(px(0.)).child(text))
                .child(self.retry_button(cx)),
        )
    }
    /// The Store can't be reached: the page's own empty state, or a row over
    /// what this Mac already has.
    fn load_failed(&self, over_rows: bool, cx: &mut Context<Self>) -> Div {
        if over_rows {
            return self.notice_row("wifi.exclamationmark", "Can’t reach the Store", cx);
        }
        self.empty_page(
            "wifi.exclamationmark",
            "Can’t Reach the Store",
            "Check your internet connection and try again.",
            Some(self.retry_button(cx).into_any_element()),
        )
    }
    fn status(&self, text: &str) -> Div {
        div()
            .px(px(self.tokens.space.md))
            .pb(px(self.tokens.space.xl))
            .text_color(rgb(self.tokens.colors.secondary))
            .child(text.to_string())
    }

    /// A page with nothing to list, as Home's: centred, saying what would be
    /// here and the way to it.
    fn empty_page(
        &self,
        symbol: &str,
        title: &str,
        body: &str,
        action: Option<AnyElement>,
    ) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h(px(self.page_room))
            .pb(px(t.space.section * 2.))
            .child(self.kit().empty_state(symbol, title, body))
            .children(action.map(|action| div().pt(px(t.space.lg)).child(action)))
    }
    /// Made by You and its loading rows sit directly on the page.
    fn rows_card(&self, rows: Vec<AnyElement>) -> Div {
        let list = self.separated(rows);
        if self.page == Page::MadeByYou {
            list
        } else {
            self.outline_card().child(list)
        }
    }
    /// A list under its own filled head.
    fn list_card(&self, head: Div, rows: Vec<AnyElement>) -> Div {
        self.outline_card()
            .child(head)
            .child(self.kit().separator())
            .child(self.separated(rows))
    }
    /// A card's filled head row.
    fn card_head(&self) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .items_center()
            .gap(px(t.space.md))
            .min_h(px(t.metrics.form_row + t.space.md))
            .px(px(t.space.lg))
            .bg(rgb(t.colors.fill))
    }
    fn row_icon(&self) -> f32 {
        self.tokens.metrics.control + self.tokens.space.xl + self.tokens.space.xs
    }
    /// One extension's line in a list card, its insets.
    fn list_line(&self) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .items_center()
            .gap(px(t.space.lg))
            .px(px(t.space.lg))
            .py(px(t.space.lg))
    }
    /// The open page: its title, then what it lists.
    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // One offline pattern on every page: the state with Try Again leads
        // whatever this Mac still knows.
        let offline = if self.page == Page::Extensions {
            matches!(self.catalog.state, CatalogState::Failed(_))
        } else {
            self.store_unreachable && !self.checking_updates
        };
        let cards = match self.page {
            Page::Extensions => self.extensions(cx),
            Page::Installed => self.installed_cards(offline, cx),
            Page::Updates => self.updates_cards(offline, cx),
            Page::MadeByYou => vec![self.made_card(cx)],
        };
        offline
            .then(|| self.load_failed(!cards.is_empty(), cx).into_any_element())
            .into_iter()
            .chain(cards.into_iter().map(IntoElement::into_any_element))
            .collect()
    }

    /// A list page's title, as a listing's: its name, how much it holds, and
    /// what the page itself can do.
    fn page_title(&self, loading: bool, cx: &mut Context<Self>) -> Div {
        let actions = match self.page {
            // Offline, the row above the list has Try Again.
            Page::Updates
                if !loading
                    && !self.store_unreachable
                    && self.waiting_updates().next().is_some() =>
            {
                Some(self.updates_actions(cx).into_any_element())
            }
            Page::MadeByYou if !loading && !self.yours.is_empty() => {
                Some(self.add_folder(cx).into_any_element())
            }
            _ => None,
        };
        self.title_block(None, self.page.title().to_owned().into(), [], actions)
    }
    fn add_folder(&self, cx: &mut Context<Self>) -> Push {
        self.button(
            "store-import-folder",
            "Add Folder…",
            self.busy.is_none(),
            false,
        )
        .on_click(cx.listener(|v, _, window, cx| v.choose_folder(window, cx)))
    }

    pub(crate) fn known_listings(&self) -> Vec<Listing> {
        let shelves = match &self.shelves {
            Load::Ready(shelves) => shelves.as_slice(),
            _ => &[],
        };
        let mut seen = std::collections::HashSet::new();
        self.all_listings
            .iter()
            .chain(shelves.iter().flat_map(|shelf| &shelf.listings))
            .filter(|item| seen.insert(item.repo_id.as_str()))
            .cloned()
            .collect()
    }

    fn display_listings(&self) -> Vec<Listing> {
        if self.catalog.state == CatalogState::Ready || self.catalog.next_cursor.is_some() {
            return self.catalog_items();
        }
        let query = self.query.trim().to_lowercase();
        let mut items = self.known_listings();
        items.retain(|item| {
            self.kind_filter.is_none_or(|i| item.category == KINDS[i].0)
                && (query.is_empty()
                    || [
                        &item.name,
                        &item.handle,
                        &item.tagline,
                        &item.category,
                        &item.slug,
                    ]
                    .iter()
                    .any(|part| part.to_lowercase().contains(&query)))
        });
        items.sort_by(|a, b| match self.sort {
            Sort::MostInstalled => b.install_count.cmp(&a.install_count),
            Sort::Newest => b
                .latest
                .as_ref()
                .map(|l| &l.3)
                .cmp(&a.latest.as_ref().map(|l| &l.3)),
            Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        items
    }

    fn extensions(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let t = &self.tokens;
        let items = self.display_listings();
        let filtered = self.kind_filter.is_some() || !self.query.is_empty();
        if items.is_empty() {
            if self.catalog.state != CatalogState::Ready {
                return vec![];
            }
            let show_all = filtered.then(|| {
                self.button("store-show-all", "Show All", true, false)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.kind_filter = None;
                        v.query.clear();
                        if let Some(field) = &v.search {
                            field.read(cx).clear_search();
                        }
                        v.refresh_catalog(cx);
                    }))
                    .into_any_element()
            });
            let body = if filtered {
                "Try another word or kind."
            } else {
                "New ones appear here once they’re published."
            };
            let empty = self.empty_page("magnifyingglass", "No Extensions Found", body, show_all);
            return self
                .kind_filter
                .map(|_| self.catalog_controls(cx))
                .into_iter()
                .chain([empty])
                .collect();
        }
        let rows = items
            .iter()
            .map(|listing| self.extension_row(listing, cx))
            .collect();
        let mut cards = vec![self.catalog_controls(cx), self.rows_card(rows)];
        if self.catalog.next_cursor.is_some() && self.catalog.state != CatalogState::Loading {
            cards.push(
                div().flex().justify_center().pt(px(t.space.xs)).child(
                    self.button("store-more", "Show More", true, false)
                        .on_click(cx.listener(|v, _, _, cx| v.more(cx))),
                ),
            );
        }
        cards
    }

    fn open_sort_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = *self.sort_anchor.borrow() else {
            return;
        };
        let options =
            Sort::ALL.map(|sort| json!({"label": sort.label(), "checked": sort == self.sort}));
        let this = cx.entity().downgrade();
        crate::v4_native::menu_at(
            window,
            &options,
            crate::v4_native::Place::Below(bounds),
            cx,
            move |index, cx| {
                let Some(sort) = index.and_then(|i| Sort::ALL.get(i).copied()) else {
                    return;
                };
                let _ = this.update(cx, |v, cx| {
                    if sort != v.sort {
                        v.sort = sort;
                        v.refresh_catalog(cx);
                    }
                });
            },
        );
    }

    /// `seed` is the extension's id: one generated picture per extension,
    /// the same on every page that shows it.
    fn icon_well(&self, seed: &str, icon: Option<Arc<Image>>, side: f32) -> Div {
        let t = &self.tokens;
        let (from, to) = art(seed);
        div()
            .flex_none()
            .size(px(side))
            .corner(
                t,
                if side < t.metrics.control {
                    t.radius.sm
                } else if side < t.metrics.control * 2. {
                    t.radius.lg
                } else {
                    t.radius.xl
                },
            )
            .overflow_hidden()
            .bg(linear_gradient(
                135.,
                linear_color_stop(rgb(from), 0.),
                linear_color_stop(rgb(to), 1.),
            ))
            .children(icon.map(|image| {
                img(ImageSource::Image(image))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
            }))
    }



    /// An extension as a list shows it: the whole row opens its page.
    fn extension_row(&self, listing: &Listing, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let id = format!("store-list-{}", listing.repo_id);
        let item = listing.clone();
        let slug = item.slug.clone();
        let action = self.listing_action(listing, false);
        let label = match action {
            DetailAction::Install => "Get",
            DetailAction::Installing if self.installed(listing).is_some() => "Updating…",
            _ => action.label(),
        };
        let action = if action == DetailAction::Installed {
            div()
                .text_role(t, Text::Reading)
                .text_color(rgb(c.muted))
                .child("Installed")
                .into_any_element()
        } else {
            let item = item.clone();
            self.button(
                format!("{id}-action"),
                label,
                self.busy.is_none() && action.enabled(),
                false,
            )
            .on_click(cx.listener(move |v, _, window, cx| {
                cx.stop_propagation();
                if v.busy.is_some() || !action.enabled() {
                    return;
                }
                match action {
                    DetailAction::Install => {
                        if let Some(pick) = listing_pick(&item)
                            .filter(|_| v.services.source.is_some() && item.permissions.is_empty())
                        {
                            // Asks first when it replaces another listing's install.
                            v.consent_then_install(pick, None, window, cx);
                        } else {
                            v.open_detail(item.clone(), cx);
                        }
                    }
                    DetailAction::TurnOn => {
                        let id = v
                            .installed(&item)
                            .map(|i| i.id.clone())
                            .unwrap_or_else(|| item.slug.clone());
                        v.turn(&id, true, cx);
                    }
                    DetailAction::Update => v.set_page(Page::Updates, cx),
                    _ => v.open_detail(item.clone(), cx),
                }
            }))
            .into_any_element()
        };
        let facts = format!(
            "{} · {}{}",
            kind_label(&listing.category),
            installs_text(listing.install_count),
            api_fact(listing.latest.as_ref().and_then(|latest| latest.2))
        );
        let maker = self.maker_link(
            format!("{id}-maker"),
            listing.handle.clone(),
            &listing.handle,
            cx,
        );
        let meta = div()
            .flex()
            .child(maker)
            .child(div().min_w(px(0.)).truncate().child(format!(" · {facts}")));
        self.list_row(
            &id,
            self.icon_well(
                &listing.slug,
                self.icon_for_url(listing.icon_url.as_deref()),
                self.row_icon(),
            ),
            div()
                .flex()
                .items_center()
                .gap(px(t.space.xs))
                .child(div().min_w(px(0.)).truncate().child(listing.name.clone()))
                .children(
                    listing
                        .verified
                        .then(|| self.seal(format!("{id}-verified"), t.metrics.symbol_panel)),
                ),
            &listing.tagline,
            meta,
            action,
        )
        .role(Role::Button)
        .aria_label(listing.name.clone())
        .debug_selector(move || format!("store-row-{slug}"))
        .on_click(cx.listener(move |v, _, _, cx| v.open_detail(item.clone(), cx)))
        .into_any_element()
    }

    /// The verified maker's mark.
    fn seal(&self, id: String, side: f32) -> Stateful<Div> {
        let t = &self.tokens;
        div()
            .id(id)
            .flex_none()
            .role(Role::Image)
            .aria_label("Verified")
            .child(self.kit().symbol(
                "checkmark.seal.fill",
                side,
                Weight::Semibold,
                t.colors.verified,
            ))
    }

    /// One extension in a list card: its icon, its name over what it does
    /// and its quiet facts, then its action.
    fn list_row(
        &self,
        id: &str,
        icon: Div,
        name: Div,
        tagline: &str,
        meta: Div,
        action: AnyElement,
    ) -> Stateful<Div> {
        let t = &self.tokens;
        let c = &t.colors;
        self.list_line()
            .id(id.to_owned())
            .hover_style(|d| d.bg(rgb(c.hover)))
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(t.space.hair))
                    .child(
                        name.text_role(t, Text::Title)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!tagline.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .text_role(t, Text::Reading)
                                .text_color(rgb(c.secondary))
                                .child(tagline.to_owned()),
                        )
                    })
                    .child(
                        meta.text_role(t, Text::Body)
                            .font_features(kit::tabular())
                            .text_color(rgb(c.muted))
                            .truncate(),
                    ),
            )
            .child(div().flex().flex_none().justify_end().child(action))
    }

    /// Home's sidebar: quiet navigation rows on the window's own ground,
    /// the account at the foot; no group names, no counts but what waits.
    fn sidebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.tokens;
        let m = &t.metrics;
        let me = self.me(cx);
        let identity = me
            .as_ref()
            .map(|(handle, _)| format!("@{handle}"))
            .or_else(|| crate::cloud::store_identity(cx));
        // Your own profile is the account row's page, not the list's under it.
        let at_home = self
            .profile
            .as_ref()
            .zip(me.as_ref())
            .is_some_and(|(open, (handle, _))| open.handle == *handle);
        let updates = self.waiting_updates().count();
        let nav = |page, id: &'static str, label: &str, symbol: &str, count: Option<usize>| {
            self.kit()
                .nav_row(id, symbol, label.to_owned(), count, self.page == page && !at_home)
                .debug_selector(move || id.into())
                .when_some(count, |d, n| d.aria_label(format!("{label}, {n}")))
                .on_click(cx.listener(move |v, _, _, cx| v.set_page(page, cx)))
        };
        div()
            .id("store-sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(m.sidebar))
            .h_full()
            .px(px(Kit::SIDEBAR_INSET))
            .pt(px(t.space.sm))
            .pb(px(m.dock_gap))
            .role(Role::Group)
            .aria_label("Store")
            .child(nav(Page::Extensions, "store-extensions", "Extensions", "sparkle", None))
            .child(div().h(px(t.space.lg)))
            .child(nav(Page::Installed, "store-library", "Installed", "square.grid.2x2", None))
            .child(nav(
                Page::Updates,
                "store-updates",
                "Updates",
                "arrow.clockwise",
                (updates > 0).then_some(updates),
            ))
            .child(nav(Page::MadeByYou, "store-made-by-you", "Made by You", "pencil", None))
            .child(div().flex_1())
            .children(identity.map(|label| {
                let picture = me.as_ref().and_then(|(_, picture)| picture.as_deref());
                let row = self
                    .kit()
                    .nav_row_led(
                        "store-account",
                        |ink| {
                            if picture.is_some() {
                                return self.avatar(&label, picture, Kit::NAV_SYMBOL, ink).into_any_element();
                            }
                            // Without one on the profile, the account's own face.
                            pm_shell::avatar::element(&crate::cloud::avatar(cx), Kit::NAV_SYMBOL).into_any_element()
                        },
                        label.clone(),
                        None,
                        at_home,
                    )
                    .debug_selector(|| "store-account".into());
                match &me {
                    Some((handle, _)) => {
                        let handle = handle.clone();
                        row.on_click(cx.listener(move |v, _, _, cx| v.open_profile(&handle, cx)))
                    }
                    None => row,
                }
            }))
    }
    /// Whether the extension runs: on, and not stopped for this run.
    fn running(&self, id: &str) -> bool {
        self.services
            .kernel
            .state()
            .extensions
            .get(id)
            .is_some_and(|e| e.enabled && !e.stopped_this_run())
    }
    /// Turns an installed extension off or on without uninstalling it: its
    /// panels, effects and commands stop or come back at once (PM-435).
    /// Turns an extension off or on. The kernel write waits on the kernel,
    /// so it runs on a worker: on the main thread (the card menu's Turn Off,
    /// handled inside a mouse-up) it aborted the app (PM-503).
    pub(crate) fn turn(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let kernel = self.services.kernel.clone();
        let Some(tx) = pm_kernel::state::switch_extension(&kernel.state(), id, on) else {
            return;
        };
        let written = cx
            .background_executor()
            .spawn(async move { kernel.transact(tx) });
        cx.spawn(async move |this, cx| {
            let result = written.await;
            let _ = this.update(cx, |v, cx| {
                if let Err(error) = result {
                    v.message = Some(error);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    /// Each Library card that just runs gets its real NSSwitch (made here,
    /// before drawing; a card that goes takes its switch with it).
    fn ensure_switches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !pm_shell::text::available(window) {
            return;
        }
        let Load::Ready(items) = &self.library else {
            return;
        };
        // Store installs with nothing to update, and what was made here and
        // published as it is (nothing to publish): their corner is the switch.
        let wanted: Vec<(String, String)> = items
            .iter()
            .map(|i| (i.id.clone(), i.name.clone()))
            .chain(
                self.yours
                    .iter()
                    .filter(|y| y.published.as_deref() == Some(y.version.as_str()))
                    .map(|y| (y.id.clone(), y.name.clone())),
            )
            .collect();
        self.switches
            .retain(|id, _| wanted.iter().any(|(w, _)| w == id));
        for (id, name) in wanted {
            if self.switches.contains_key(&id) {
                continue;
            }
            let on = json!(self.running(&id));
            let identifier = format!("store.switch.{id}");
            let tokens = self.tokens.clone();
            let control = cx.new(|cx| {
                NativeControl::new(
                    ControlSpec {
                        kind: Kind::Switch,
                        label: &name,
                        identifier: &identifier,
                        value: &on,
                        options: vec![],
                        disabled: false,
                        default: false,
                        destructive: false,
                        inline: false,
                        quiet: false,
                        pull: false,
                        tint: None,
                        symbol: None,
                        glass: false,
                        well: false,
                    },
                    &tokens,
                    window,
                    cx,
                )
            });
            let flip = id.clone();
            cx.subscribe(&control, move |v: &mut Self, _, value: &Value, cx| {
                if let Some(on) = value.as_bool() {
                    v.turn(&flip, on, cx);
                }
            })
            .detach();
            self.switches.insert(id, control);
        }
    }
    /// The extension's folder on this Mac.
    fn folder(&self, id: &str) -> Option<PathBuf> {
        let state = self.services.kernel.state();
        let entry = state.extensions.get(id)?;
        let folder = entry.source.get("hostRecord")?.get("folder")?;
        folder.as_str().map(PathBuf::from)
    }
    /// The rows of a card's "…" menu, v1.2.0's: On or Off when the corner
    /// holds another action, Check for Updates for a Store extension, Show in
    /// Finder, then Uninstall… on its own.
    fn card_rows(&self, menu: &CardMenu) -> Vec<(String, CardAct)> {
        let mut rows = Vec::new();
        if menu.switch_in_menu {
            let on = self.running(&menu.id);
            rows.push((
                if on { "Turn Off" } else { "Turn On" }.to_owned(),
                CardAct::Turn(!on),
            ));
        }
        if menu.yours && menu.published {
            rows.push(("Change Icon…".to_owned(), CardAct::ChangeIcon));
        }
        if !menu.yours {
            rows.push(("Check for Updates".to_owned(), CardAct::CheckForUpdates));
            // Once published it's in Made by You, with Publish Update….
            if !self.yours.iter().any(|item| item.id == menu.id) {
                rows.push(("Publish Your Version…".to_owned(), CardAct::PublishYours));
            }
        }
        if self.folder(&menu.id).is_some() {
            rows.push((pm_environment::SHOW_IN_FOLDER.to_owned(), CardAct::ShowInFinder));
        }
        if !menu.yours {
            rows.push(("Uninstall…".to_owned(), CardAct::Uninstall));
        }
        rows
    }
    /// A card's corner: its one action, or its switch when it just runs,
    /// then the "…" button with the rest (v1.2.0's Library card).
    fn card_corner(
        &self,
        menu: CardMenu,
        action: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kit = self.kit();
        let id = menu.id.clone();
        let corner = match action {
            Some(action) => action,
            // The real NSSwitch, in step with the extension's state.
            None if self.switches.contains_key(&id) => {
                let on = json!(self.running(&id));
                let control = self.switches[&id].clone();
                control.update(cx, |p, cx| p.update(&on, &[], false, cx));
                control.into_any_element()
            }
            None => {
                let on = self.running(&id);
                let flip = id.clone();
                let selector = format!("store-switch-{id}");
                kit.switch(format!("store-switch-{id}"), on)
                    .debug_selector(move || selector.clone())
                    .aria_label(format!("{}: {}", menu.name, if on { "on" } else { "off" }))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        let on = v.running(&flip);
                        v.turn(&flip, !on, cx);
                    }))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .items_center()
            .gap(px(self.tokens.space.xs))
            .child(corner)
            .child(self.card_more(menu, format!("store-more-{id}"), cx))
            .into_any_element()
    }

    fn card_more(&self, menu: CardMenu, selector: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.card_menu.as_ref().is_some_and(|m| m.id == menu.id);
        let anchors = self.card_anchors.clone();
        let at = menu.id.clone();
        self.kit()
            .icon_button(
                selector.clone(),
                "ellipsis",
                format!("More actions for {}", menu.name),
                open,
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        anchors.borrow_mut().insert(at.clone(), bounds);
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .debug_selector(move || selector.clone())
            .tab_index(0)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |v, _, window, cx| {
                cx.stop_propagation();
                v.open_card_menu(menu.clone(), window, cx);
            }))
    }
    /// A card's "…" menu: the system's, hanging from its button, Uninstall…
    /// after a separator.
    fn open_card_menu(&mut self, menu: CardMenu, window: &mut Window, cx: &mut Context<Self>) {
        let Some(control) = self.card_anchors.borrow().get(&menu.id).copied() else {
            return;
        };
        let rows = self.card_rows(&menu);
        let mut options = vec![];
        let mut acts = vec![];
        for (i, (label, act)) in rows.into_iter().enumerate() {
            if act == CardAct::Uninstall && i > 0 {
                options.push(json!({"separator": true}));
                acts.push(None);
            }
            options.push(json!({"label": label}));
            acts.push(Some(act));
        }
        self.card_menu = Some(menu.clone());
        cx.notify();
        let (this, handle) = (cx.entity(), window.window_handle());
        let place = crate::v4_native::Place::Below(control);
        crate::v4_native::menu_at(window, &options, place, cx, move |index, cx| {
            let act = index.and_then(|i| acts.get(i).copied().flatten());
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |v, cx| {
                    v.card_menu = None;
                    if let Some(act) = act {
                        v.card_choose(menu, act, window, cx);
                    }
                    cx.notify();
                })
            });
        });
    }
    /// Runs a card menu's item.
    fn card_choose(
        &mut self,
        menu: CardMenu,
        act: CardAct,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match act {
            CardAct::Turn(on) => self.turn(&menu.id, on, cx),
            CardAct::ChangeIcon => self.change_icon(menu.id, menu.coordinate, window, cx),
            CardAct::CheckForUpdates => {
                if self.busy.is_none() {
                    self.message = None;
                    self.load_library();
                }
            }
            CardAct::PublishYours => self.publish(menu.id, window, cx),
            CardAct::ShowInFinder => {
                if let Some(folder) = self.folder(&menu.id) {
                    crate::platform::reveal(&folder);
                }
            }
            CardAct::Uninstall => self.confirm_uninstall(menu.id, menu.name, menu.repo, window, cx),
        }
    }
    /// What is installed: what needs the person first, in a card of its own.
    fn installed_cards(&self, offline: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let Load::Ready(items) = &self.library else {
            return vec![];
        };
        let t = &self.tokens;
        let (attention, installed): (Vec<_>, Vec<_>) = items
            .iter()
            .partition(|item| {
                item.removed
                    || item.broken
                    || self.needs_trust(&item.id)
                    || !item.waiting.is_empty()
                    || self.start_problem(&item.id).is_some()
            });
        let rows = |items: &[&Installed], cx: &mut Context<Self>| {
            items
                .iter()
                .map(|item| {
                    let id = item.id.clone();
                    let row_id = format!("store-installed-{id}");
                    let listing = self
                        .known_listings()
                        .into_iter()
                        .find(|listing| Some(&listing.repo_id) == item.repo.as_ref());
                    let started = self.start_problem(&item.id);
                    let trust = if self.needs_trust(&item.id) {
                        let item = (*item).clone();
                        Some(
                            self.button(
                                format!("store-trust-{}", item.id),
                                "Trust…",
                                self.busy.is_none(),
                                false,
                            )
                            .on_click(cx.listener(move |v, _, window, cx| {
                                cx.stop_propagation();
                                v.confirm_trust(&item, window, cx);
                            }))
                            .into_any_element(),
                        )
                    } else if !item.waiting.is_empty() {
                        let item = (*item).clone();
                        Some(
                            self.button(
                                format!("store-allow-{}", item.id),
                                "Allow…",
                                self.busy.is_none(),
                                false,
                            )
                            .on_click(cx.listener(move |v, _, window, cx| {
                                cx.stop_propagation();
                                v.confirm_waiting(&item, window, cx);
                            }))
                            .into_any_element(),
                        )
                    } else {
                        started.is_some().then(|| self.details_button(&item.id, cx))
                    };
                    let action = self.card_corner(
                        CardMenu {
                            id,
                            name: item.name.clone(),
                            repo: item.repo.clone(),
                            yours: false,
                            published: false,
                            coordinate: None,
                            switch_in_menu: false,
                        },
                        trust,
                        cx,
                    );
                    let category = listing
                        .as_ref()
                        .map_or(item.category.as_str(), |listing| listing.category.as_str());
                    let problem = if item.broken {
                        Some("Can’t load".to_owned())
                    } else if self.needs_trust(&item.id) {
                        Some("Needs trust".to_owned())
                    } else if !item.waiting.is_empty() {
                        Some(waiting_text(&item.waiting))
                    } else if let Some(why) = &started {
                        Some(format!("Couldn’t start: {why}"))
                    } else if item.removed {
                        Some("No longer on the Store".to_owned())
                    } else {
                        None
                    };
                    let warned = problem.is_some();
                    let facts = problem.unwrap_or_else(|| {
                        let by = listing.as_ref().map(|l| format!("{} · ", l.handle));
                        let by = by.unwrap_or_default();
                        format!(
                            "{by}{} · {}{}",
                            kind_label(category),
                            item.version,
                            api_fact(item.api)
                        )
                    });
                    self.list_row(
                        &row_id,
                        self.icon_well(
                            &item.id,
                            self.shelf_icon_by_repo(item.repo.as_deref()),
                            self.row_icon(),
                        ),
                        div().truncate().child(item.name.clone()),
                        listing
                            .as_ref()
                            .map_or(item.tagline.as_str(), |listing| listing.tagline.as_str()),
                        div().child(div().when(warned, |d| d.text_color(rgb(t.colors.warning))).child(facts)),
                        action,
                    )
                    .debug_selector(move || row_id.clone())
                    .when_some(listing, |row, listing| {
                        row.on_click(
                            cx.listener(move |v, _, _, cx| v.open_detail(listing.clone(), cx)),
                        )
                    })
                    .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        let mut cards = Vec::new();
        if !attention.is_empty() {
            cards.push(self.rows_card(rows(&attention, cx)));
        }
        if !installed.is_empty() {
            cards.push(self.rows_card(rows(&installed, cx)));
        }
        if cards.is_empty() && !offline {
            cards.push(self.empty_page(
                "square.grid.2x2",
                "Nothing Installed Yet",
                "Extensions you get from the Store appear here.",
                Some(
                    self.button("store-discover", "Browse Extensions", true, false)
                        .on_click(cx.listener(|v, _, _, cx| v.set_page(Page::Extensions, cx)))
                        .into_any_element(),
                ),
            ));
        }
        cards
    }
    fn setup_values(
        &mut self,
        item: &Installed,
        declarations: &[pm_services::surfaces::store::SetupValue],
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
        if self.busy.is_some() || declarations.is_empty() {
            return;
        }
        let Some(owner) = pm_shell::os_window(window) else {
            return;
        };
        let fields = declarations
            .iter()
            .map(|declaration| {
                let mut field = Field::new(
                    &declaration.key,
                    &declaration.label,
                    NativePiece::TextField,
                    vec![String::new()],
                );
                field.secure = declaration.secret;
                field.description = declaration.hint.clone();
                field
            })
            .collect();
        let mut surface = Surface::sheet(
            DialogId("store-setup-values".into()),
            WindowId("store".into()),
            &format!("Set Up {}", item.name),
            fields,
            "Save",
        );
        surface.line = Some(
            "Enter the values you want to change. Blank fields keep their current values."
                .into(),
        );
        surface.buttons = vec![Button::cancel(false), Button::action("Save")];
        let sheet = crate::sheets::OpenSheet::present(
            crate::sheets::from_surface(&surface, &self.tokens),
            &owner,
            declarations
                .first()
                .map(|declaration| declaration.key.as_str()),
        );
        let actions = sheet.actions.clone();
        let declarations = declarations.to_owned();
        let id = item.id.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(action) = actions.recv().await {
                match action.as_str() {
                    "apply" => {
                        let values: Vec<_> = declarations
                            .iter()
                            .map(|declaration| {
                                (declaration.key.clone(), sheet.text(&declaration.key))
                            })
                            .filter(|(_, value)| !value.is_empty())
                            .collect();
                        sheet.close();
                        if !values.is_empty() {
                            let _ = this.update(cx, |v, cx| {
                                if v.busy.is_some() {
                                    return;
                                }
                                v.busy = Some(id.clone());
                                let profile = v.services.profile.clone();
                                v.run(move |_| {
                                    Reply::Done(
                                        crate::extension_vars::save_store_values(
                                            &profile, &id, values,
                                        )
                                        .map(|()| "Extension settings saved.".to_owned())
                                        .unwrap_or_else(|error| error),
                                    )
                                });
                                cx.notify();
                            });
                        }
                        break;
                    }
                    "cancel" => {
                        sheet.close();
                        break;
                    }
                    _ => {}
                }
            }
        })
        .detach();
    }

    /// Settings › Extensions › this extension: its status, with Reload.
    fn details_button(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let id = id.to_owned();
        self.button(format!("store-details-{id}"), "Details…", true, false)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                crate::settings_window::show_page(format!("extension:{id}"), cx)
            }))
            .into_any_element()
    }

    fn confirm_trust(&mut self, item: &Installed, window: &Window, cx: &mut Context<Self>) {
        use crate::alert::{Alert, Button};
        if self.busy.is_some() {
            return;
        }
        let Some(owner) = pm_shell::os_window(window) else {
            return;
        };
        let rx = Alert::new(
            format!("Give {} full access?", item.name),
            "This lets the extension run outside its sandbox with Powermove’s access. Only continue if you trust its maker.",
            vec![Button::new("Cancel", false).default().cancel(), Button::new("Allow Full Access", true)],
        ).sheet(&owner);
        let (id, release) = (item.id.clone(), item.release.clone().unwrap_or_default());
        cx.spawn(async move |this, cx| {
            if rx.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| {
                    if v.busy.is_some() {
                        return;
                    }
                    v.busy = Some(id.clone());
                    let (kernel, profile) = (v.services.kernel.clone(), v.services.profile.clone());
                    v.run(move |_| {
                        Reply::Done(
                            match store_install::allow_full_access(kernel.as_ref(), &profile, "native", &id, &release) {
                                Ok(()) => {
                                    pm_compat_runner::host::reload_all(&id);
                                    "Full access allowed.".to_owned()
                                }
                                Err(error) => refusal(error),
                            },
                        )
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Allow…: what its files wait on is asked as the app asks before an
    /// install, then allowed for its publisher, and it starts.
    fn confirm_waiting(&mut self, item: &Installed, window: &Window, cx: &mut Context<Self>) {
        use crate::alert::{Alert, Button};
        if self.busy.is_some() {
            return;
        }
        let Some(owner) = pm_shell::os_window(window) else {
            return;
        };
        let (title, body) = waiting_words(&item.name, &item.waiting);
        let rx = Alert::new(
            title,
            body,
            vec![Button::new("Cancel", false).cancel(), Button::new("Allow", true).default()],
        )
        .sheet(&owner);
        let (id, asks) = (item.id.clone(), item.waiting.clone());
        let sentences: Vec<String> = asks.iter().map(|p| access_sentence(p)).collect();
        let done = format!("{} can {} now.", item.name, access_list(&sentences));
        cx.spawn(async move |this, cx| {
            if rx.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| {
                    if v.busy.is_some() {
                        return;
                    }
                    v.busy = Some(id.clone());
                    let (kernel, profile) = (v.services.kernel.clone(), v.services.profile.clone());
                    v.run(move |_| {
                        Reply::Done(
                            match store_install::allow_waiting(kernel.as_ref(), &profile, &id, &asks) {
                                Ok(()) => {
                                    pm_compat_runner::host::reload_all(&id);
                                    done
                                }
                                Err(error) => refusal(error),
                            },
                        )
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Install and Set Up: once the install is in the library, its values
    /// sheet opens over the page that installed it.
    fn open_setup_after_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(id) = self.setup_after.clone() else {
            return;
        };
        let Load::Ready(items) = &self.library else {
            return;
        };
        let Some(item) = items.iter().find(|item| item.id == id).cloned() else {
            return;
        };
        self.setup_after = None;
        let Some((_, Load::Ready(detail))) = &self.detail else {
            return;
        };
        let declarations = detail.setup_values.clone();
        cx.defer_in(window, move |v, window, cx| {
            v.setup_values(&item, &declarations, window, cx)
        });
    }
    /// What it asks for is shown first, in the app's alert, and installing
    /// consents to exactly that, recorded with the install (full access for
    /// this release only). Nothing to ask: it installs at once. When the
    /// alert can't be shown, nothing installs.
    fn consent_then_install(
        &mut self,
        pick: Pick,
        set_up: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        use crate::alert::{Alert, Button};
        if !pick.replace
            && let Some(old) = self.replaced_by(&pick)
            && let Some(owner) = pm_shell::os_window(window)
        {
            let old_handle = old.repo.as_deref().and_then(|repo| {
                self.known_listings()
                    .into_iter()
                    .find(|l| l.repo_id == repo)
                    .map(|l| l.handle)
            });
            let (title, body) =
                replace_words(&old.name, old_handle.as_deref(), pick.handle.as_deref());
            let rx = Alert::new(
                title,
                body,
                vec![
                    Button::new("Cancel", false).default().cancel(),
                    Button::new("Replace", true),
                ],
            )
            .sheet(&owner);
            let window = window.window_handle();
            cx.spawn(async move |this, cx| {
                if rx.recv().await == Ok(Some(true)) {
                    let _ = window.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |v, cx| {
                            let pick = Pick {
                                replace: true,
                                ..pick
                            };
                            v.consent_then_install(pick, set_up, window, cx);
                        });
                    });
                }
            })
            .detach();
            return;
        }
        let asks = pick.approved.clone();
        if asks.is_empty() {
            self.setup_after = set_up;
            self.install(pick, cx);
            return;
        }
        // A test's window asks nobody, also where sheets are drawn in it.
        let Some(owner) = pm_shell::os_window(window).filter(|_| !cfg!(test)) else {
            #[cfg(test)]
            if let Some(allowed) = consent_answer::get() {
                if allowed {
                    self.setup_after = set_up;
                    self.install(pick, cx);
                }
                return;
            }
            self.message = Some(format!(
                "Powermove couldn’t ask you about the access {} needs, so nothing changed. Try again.",
                pick.name
            ));
            cx.notify();
            return;
        };
        let updating = self.installed_repo(&pick.repo);
        let (title, body, allow, allow_is_default) = consent_words(&pick.name, &asks, updating);
        let buttons = if allow_is_default {
            vec![Button::new("Cancel", false).cancel(), Button::new(allow, true).default()]
        } else {
            vec![Button::new("Cancel", false).default().cancel(), Button::new(allow, true)]
        };
        let rx = Alert::new(title, body, buttons).sheet(&owner);
        cx.spawn(async move |this, cx| {
            if rx.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| {
                    v.setup_after = set_up;
                    v.install(pick, cx);
                });
            }
        })
        .detach();
    }
    /// It asks for full access its publisher wasn't given yet: known from
    /// this Mac's files at once, before any window's host has run it.
    fn needs_trust(&self, id: &str) -> bool {
        let Load::Ready(items) = &self.library else {
            return self.host_says_needs_trust(id);
        };
        match items.iter().find(|item| item.id == id) {
            Some(item) => {
                item.permissions
                    .as_ref()
                    .is_some_and(|p| p.iter().any(|p| p == "full-access"))
                    && !item.full_access_allowed
            }
            None => self.host_says_needs_trust(id),
        }
    }
    /// Why an installed extension couldn't start, in plain words, as the
    /// window that tried said it.
    pub(crate) fn start_problem(&self, id: &str) -> Option<String> {
        let state = self.services.kernel.state();
        let health = state.extensions.get(id)?.source.get("hostRecord")?.get("health")?;
        match health.get("state")?.as_str()? {
            // The compiler's words are for its author, in the log.
            "build-error" => Some("Its code couldn’t be built, so it can’t start.".into()),
            "activation-error" | "runtime-error" => Some(
                health
                    .get("error")
                    .and_then(pm_model::Value::as_str)
                    .map(pm_runtime_v8::plain_error)
                    .unwrap_or_else(|| "It stopped with an error.".into()),
            ),
            _ => None,
        }
    }
    fn host_says_needs_trust(&self, id: &str) -> bool {
        self.services
            .kernel
            .state()
            .extensions
            .get(id)
            .and_then(|entry| {
                entry
                    .source
                    .get("hostRecord")?
                    .get("health")?
                    .get("state")?
                    .as_str()
            })
            == Some("needs-trust")
    }

    fn waiting_updates(&self) -> impl Iterator<Item = &Installed> {
        let items = match &self.library {
            Load::Ready(items) => items.as_slice(),
            _ => &[],
        };
        items.iter().filter(|item| {
            item.attention_key()
                .is_some_and(|key| !self.dismissed_updates.contains(&key))
        })
    }

    fn updates_actions(&self, cx: &mut Context<Self>) -> Div {
        let enabled = self.busy.is_none() && !self.checking_updates;
        let plain = self
            .waiting_updates()
            .filter(|item| item.update_facts.plain() && item.pick().is_some())
            .count();
        div()
            .flex()
            .items_center()
            .gap(px(self.tokens.space.sm))
            .children((plain > 1).then(|| {
                self.button("store-update-all", "Update All", enabled, false)
                    .on_click(cx.listener(|v, _, _, cx| v.update_all(cx)))
            }))
            .child(
                self.button(
                    "store-check-updates",
                    if self.checking_updates {
                        "Checking…"
                    } else {
                        "Check Now"
                    },
                    enabled,
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    if v.busy.is_none() && !v.checking_updates {
                        v.message = None;
                        v.dismissed_updates.retain(|(_, release)| release.is_none());
                        v.load_library();
                        cx.notify();
                    }
                })),
            )
    }

    fn updates_cards(&self, offline: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let items: Vec<_> = self.waiting_updates().collect();
        if items.is_empty() {
            // Offline is never "up to date".
            if offline {
                return vec![];
            }
            let (title, body) = if self.checking_updates {
                ("Checking for Updates…", "Asking the Store about what you have installed.")
            } else {
                ("Everything Is Up to Date", "New versions of what you have installed appear here.")
            };
            let check = self.updates_actions(cx).into_any_element();
            return vec![self.empty_page("arrow.clockwise", title, body, Some(check))];
        }
        let rows = items
            .into_iter()
            .filter_map(|item| self.update_row(item, cx))
            .collect();
        vec![self.rows_card(rows)]
    }

    /// A waiting update: what changes, anything new it asks for, and the
    /// person's answer.
    fn update_row(&self, item: &Installed, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = &self.tokens;
        let c = &t.colors;
        let key = item.attention_key()?;
        let dismiss = |label: &str| {
            let key = key.clone();
            self.button(format!("store-dismiss-{}", item.id), label, true, false)
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.dismissed_updates.insert(key.clone());
                    cx.notify();
                }))
        };
        let mut lines: Vec<(u32, String)> = Vec::new();
        let mut actions = div().flex().flex_none().items_center().gap(px(t.space.sm));
        let mut version = item.version.clone();
        if item.removed {
            lines.push((c.secondary, "No longer on the Store. It keeps working in your projects but won’t get updates.".into()));
            let (id, name, repo) = (item.id.clone(), item.name.clone(), item.repo.clone());
            actions = actions.child(dismiss("Keep")).child(
                self.button(
                    format!("store-remove-{}", item.id),
                    "Remove…",
                    self.busy.is_none(),
                    false,
                )
                .on_click(cx.listener(move |v, _, window, cx| {
                    if v.busy.is_none() {
                        v.confirm_uninstall(id.clone(), name.clone(), repo.clone(), window, cx);
                    }
                })),
            );
        } else if let Some(pick) = item.pick() {
            let added = !item.update_facts.access.is_empty();
            version = format!("{} → {}", item.version, pick.version);
            if let Some(notes) = &item.update_facts.notes {
                lines.push((c.secondary, notes.clone()));
            }
            if added {
                lines.push((
                    c.warning,
                    format!("New: it wants to {}.", access_list(&item.update_facts.access)),
                ));
            }
            if item.update_facts.shown.is_none() {
                lines.push((c.muted, "Its details didn’t load. If it asks for anything new, it won’t update until they do.".into()));
            }
            let busy = self.busy.as_deref() == Some(pick.repo.as_str());
            let enabled = self.busy.is_none() && self.services.source.is_some();
            actions = actions
                .children(added.then(|| dismiss(&format!("Stay on {}", item.version))))
                .child(
                    self.button(
                        format!("store-update-{}", item.id),
                        if busy {
                            "Updating…"
                        } else if added {
                            "Allow and Update"
                        } else {
                            "Update"
                        },
                        enabled,
                        false,
                    )
                    .on_click(cx.listener(move |v, _, window, cx| {
                        // Full access asks in an alert, for each release.
                        if pick.approved.iter().any(|p| p == "full-access") {
                            v.consent_then_install(pick.clone(), None, window, cx)
                        } else {
                            v.install(pick.clone(), cx)
                        }
                    })),
                );
        }
        Some(
            self.list_line()
                .child(self.icon_well(
                    &item.id,
                    self.shelf_icon_by_repo(item.repo.as_deref()),
                    self.row_icon(),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.hair))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(t.space.md))
                                .text_role(t, Text::Title)
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(item.name.clone()),
                                )
                                .child(self.version_text(version)),
                        )
                        .children(lines.into_iter().map(|(color, line)| {
                            div()
                                .text_role(t, Text::Reading)
                                .text_color(rgb(color))
                                .child(line)
                        })),
                )
                .child(actions)
                .into_any_element(),
        )
    }

    fn update_all(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.checking_updates {
            return;
        }
        let Some(source) = self.services.source.clone() else {
            self.message = Some(SIGNING.into());
            cx.notify();
            return;
        };
        let picks: Vec<_> = self
            .waiting_updates()
            .filter(|item| item.update_facts.plain())
            .filter_map(Installed::pick)
            .collect();
        if picks.is_empty() {
            return;
        }
        self.busy = Some("updates".into());
        self.message = Some("Updating extensions…".into());
        let (kernel, profile) = (self.services.kernel.clone(), self.services.profile.clone());
        self.run(move |_| {
            let (mut notes, mut clashed) = (Vec::new(), Vec::new());
            for pick in &picks {
                match install_pick(&source, kernel.as_ref(), &profile, pick, true) {
                    Ok((installed, _)) if installed.edits == Edits::None && !installed.history_pending => {}
                    Ok((installed, _)) => {
                        if matches!(installed.edits, Edits::Clashed(_)) {
                            clashed.push(pick.extension.clone());
                        }
                        notes.push(installed_text(&pick.name, true, &installed))
                    }
                    Err(error) => notes.push(format!("{} — {error}", pick.name)),
                }
            }
            let message = if notes.is_empty() {
                format!("Updated {} extensions.", picks.len())
            } else {
                notes.join("\n")
            };
            // One extension's clash leads to its History.
            Reply::Installed(message, (clashed.len() == 1).then(|| clashed.remove(0)), None)
        });
        cx.notify();
    }

    /// What was made on this Mac, and the way to bring in a folder: the
    /// whole card takes a dropped one.
    fn made_card(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let rows: Vec<AnyElement> = self
            .yours
            .iter()
            .map(|item| {
                let id = item.id.clone();
                let disabled = self.busy.is_some() || self.publishing.is_some();
                let (status, color) = match (&item.broken, &item.published, item.changed) {
                    (Some(_), _, _) => ("Can’t load", c.warning),
                    (None, None, _) => ("Not published", c.muted),
                    (None, Some(_), true) => ("Changes to publish", c.text),
                    _ => ("Published", c.muted),
                };
                let action = if item.broken.is_some() {
                    self.broken_action(item, cx)
                } else if item.published.is_some() && !item.changed && item.coordinate.is_some() {
                    let coordinate = item.coordinate.clone().unwrap_or_default();
                    self.button(format!("store-owner-{id}"), "View Listing", true, false)
                        .on_click(cx.listener(move |v, _, _, cx| v.open_owner(&coordinate, cx)))
                        .into_any_element()
                } else {
                    let id = id.clone();
                    self.button(
                        format!("store-publish-{id}"),
                        if item.published.is_some() {
                            "Publish Update…"
                        } else {
                            "Publish…"
                        },
                        !disabled,
                        false,
                    )
                    .on_click(
                        cx.listener(move |v, _, window, cx| v.publish(id.clone(), window, cx)),
                    )
                    .into_any_element()
                };
                let row_id = format!("store-yours-{id}");
                let facts = format!(
                    "{} · {}{} · ",
                    kind_label(&item.category),
                    format_size(item.size_bytes),
                    api_fact(item.api)
                );
                self.list_row(
                    &row_id.clone(),
                    self.icon_well(
                        &id,
                        self.shelf_icon_by_coordinate(item.coordinate.as_deref()),
                        self.row_icon(),
                    ),
                    div().truncate().child(item.name.clone()),
                    "",
                    div().flex().child(facts).child(
                        div()
                            .id(format!("store-status-{id}"))
                            .text_color(rgb(color))
                            .when_some(item.broken.clone(), |d, why| {
                                d.tooltip(kit::tooltip(t, why))
                            })
                            .child(status),
                    ),
                    self.card_corner(
                        CardMenu {
                            id,
                            name: item.name.clone(),
                            repo: None,
                            yours: true,
                            published: item.published.is_some(),
                            coordinate: item.coordinate.clone(),
                            switch_in_menu: item.broken.is_none(),
                        },
                        Some(action),
                        cx,
                    ),
                )
                .debug_selector(move || row_id.clone())
                .into_any_element()
            })
            .collect();
        let list = if rows.is_empty() {
            self.empty_page(
                "folder",
                "Nothing Made Here Yet",
                "Ask the agent to make an extension, or drop its folder here.",
                Some(self.add_folder(cx).into_any_element()),
            )
        } else {
            self.rows_card(rows)
        };
        let (wash, edge) = (c.accent_wash, c.accent);
        // The whole page takes a dropped folder.
        div().child(
            div()
                .id("store-import-zone")
                .min_h(px(self.page_room))
                .corner(t, t.metrics.group_radius)
                .border_1()
                .border_color(gpui::rgba(0))
                .m(px(-t.metrics.border))
                .child(list)
                .on_drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.bg(rgb(wash)).border_color(rgb(edge))
                })
                .on_drop(cx.listener(|v, paths: &ExternalPaths, _, cx| {
                    if let [folder] = paths.paths() {
                        v.import_folder(folder.clone(), cx);
                    } else {
                        v.message = Some("Choose one extension folder at a time.".into());
                        cx.notify();
                    }
                })),
        )
    }

    fn choose_folder(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(owner) = pm_shell::os_window(window) else {
            return;
        };
        let rx = crate::platform::choose_paths(&owner, true, false, &[], "Choose Extension Folder");
        cx.spawn(async move |this, cx| {
            if let Ok(mut paths) = rx.recv().await
                && let Some(path) = paths.pop()
            {
                let _ = this.update(cx, |v, cx| v.import_folder(path, cx));
            }
        })
        .detach();
    }

    fn import_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some("import-folder".into());
        self.message = None;
        let profile = self.services.profile.clone();
        self.run(move |_| {
            Reply::Done(
                crate::publish::import_folder(&profile, &folder)
                    .map(|name| format!("{name} is ready in Made by You."))
                    .unwrap_or_else(|error| error),
            )
        });
        cx.notify();
    }

    fn broken_action(&self, item: &Yours, cx: &mut Context<Self>) -> AnyElement {
        let issues = item
            .broken
            .as_deref()
            .unwrap_or_default()
            .lines()
            .map(|line| format!("• {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        self.button(format!("store-issues-{}", item.id), "Details…", true, false)
            .on_click(cx.listener(move |_, _, window, _| {
                if let Some(owner) = pm_shell::os_window(window) {
                    let _ = crate::alert::Alert::new(
                        "Manifest issues",
                        &issues,
                        vec![crate::alert::Button::new("OK", ()).default()],
                    )
                    .notice()
                    .sheet(&owner);
                }
            }))
            .into_any_element()
    }

    /// An extension's page (S076): its head (art, name, what it does, who
    /// made it, and the action at the trailing edge), then About and a card
    /// of facts and one of versions, each under a small label as v1.2.0's.
    fn detail_view(
        &self,
        listing: &Listing,
        load: &Load<Detail>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let listing = match load {
            Load::Ready(detail) => &detail.listing,
            _ => listing,
        };
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        let shown = self.transitions.page().1;
        // Back is the header's (`render`), beside the page's title.
        let back = div();
        let icon = self.icon_for_url(listing.icon_url.as_deref());
        let seal = listing
            .verified
            .then(|| self.seal("store-detail-verified".into(), m.symbol_panel));
        let tagline = (!listing.tagline.is_empty())
            .then(|| div().child(listing.tagline.clone()).into_any_element());
        let head = self
            .listing_title(listing, icon, tagline)
            .pb(px(t.space.xl))
            .opacity(shown);
        let detail = match load {
            Load::Loading => {
                return vec![
                    back.into_any_element(),
                    head.into_any_element(),
                    self.settling(Skeleton::Detail, true, div(), cx)
                        .opacity(shown)
                        .into_any_element(),
                ];
            }
            Load::Failed(_) => {
                return vec![
                    back.into_any_element(),
                    head.into_any_element(),
                    self.settling(Skeleton::Detail, false, self.load_failed(false, cx), cx)
                        .opacity(shown)
                        .into_any_element(),
                ];
            }
            Load::Ready(detail) => detail,
        };
        if let Some(owner_view) = self.owner_view(detail, cx) {
            return vec![back.into_any_element(), owner_view.into_any_element()];
        }
        let action = self.action(detail);
        let installed = self.installed(listing).cloned();
        let primary = matches!(
            action,
            DetailAction::Install | DetailAction::InstallAndSetUp | DetailAction::Update
        );
        // Secondary actions of an installed extension stay in the system menu.
        let button = self
            .button(
                "store-action",
                action_title(action),
                self.action_enabled(action),
                false,
            )
            .on_click(cx.listener(|v, _, window, cx| v.run_detail_action(window, cx)));
        let mut actions = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap(px(t.space.xs))
            .opacity(self.transitions.fade() * shown)
            .child(button);
        if let Some(item) = &installed {
            actions = actions.child(self.card_more(
                CardMenu {
                    id: item.id.clone(),
                    name: item.name.clone(),
                    repo: item.repo.clone(),
                    yours: false,
                    published: false,
                    coordinate: None,
                    switch_in_menu: true,
                },
                "store-detail-more".into(),
                cx,
            ));
        }
        let mut out = Vec::new();
        if primary && self.services.source.is_none() {
            out.push(
                self.status(SIGNING)
                    .debug_selector(|| "store-signing".into())
                    .into_any_element(),
            );
        }
        let latest = live_release(detail);
        // The controls row: the version in a chip, quiet counts beside it,
        // the action at the trailing end.
        let mut meta = div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .gap(px(t.space.xl))
            .text_role(t, Text::Title);
        if let Some(release) = latest {
            meta = meta.child(self.version_chip(&release.version));
        }
        meta = meta
            .child(self.meta_item(
                "arrow.down.circle",
                short_count(listing.install_count),
                if listing.install_count == 1 { "install" } else { "installs" },
            ))
            .children(listing.fork_count.map(|n| {
                self.meta_item(
                    "arrow.triangle.branch",
                    short_count(n),
                    if n == 1 { "fork" } else { "forks" },
                )
            }))
            .child(self.meta_item(
                "square.stack.3d.up",
                kind_label(&listing.category).to_owned(),
                "",
            ));
        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.lg))
                .child(meta)
                .child(actions)
                .into_any_element(),
        );
        // The listing's table: who made it and what the latest version
        // changed, then one row per fact, like a folder's files.
        let history = latest.map(|release| {
            let date = relative_date(&release.published_at, today());
            div()
                .id("store-version-history")
                .debug_selector(|| "store-version-history".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(t.space.xs))
                .h(px(m.control * 0.8))
                .px(px(t.space.md))
                .rounded_full()
                .border_1()
                .border_color(rgb(c.hairline))
                .role(Role::Button)
                .aria_label("Version History")
                .text_role(t, Text::Reading)
                .text_color(rgb(c.muted))
                .hover_style(|d| d.bg(rgb(c.hover)))
                .child(if date.is_empty() { release.version.clone() } else { date })
                .child(self.kit().symbol(
                    if self.show_versions {
                        "chevron.up"
                    } else {
                        "chevron.down"
                    },
                    m.symbol_inline * 0.75,
                    Weight::Semibold,
                    c.muted,
                ))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.show_versions = !v.show_versions;
                    cx.notify();
                }))
        });
        let notes = latest
            .and_then(|release| release.notes.clone())
            .filter(|notes| !notes.trim().is_empty());
        let top = self
            .card_head()
            .text_role(t, Text::Reading)
            .child(
                div()
                    .id("store-maker")
                    .debug_selector(|| "store-maker".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(t.space.md))
                    .role(Role::Button)
                    .aria_label(format!("{}’s profile", listing.handle))
                    .hover_style(|d| d.opacity(0.75))
                    .child(self.avatar(
                        listing.owner_name.as_deref().unwrap_or(&listing.handle),
                        listing.avatar_url.as_deref(),
                        HEAD_SYMBOL,
                        c.secondary,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.xs))
                            .text_role(t, Text::Title)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(listing.handle.clone())
                            .children(seal),
                    )
                    .on_click({
                        let handle = listing.handle.clone();
                        cx.listener(move |v, _, _, cx| v.open_profile(&handle, cx))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_color(rgb(c.muted))
                    .children(notes),
            )
            .children(history);
        let mut rows: Vec<AnyElement> = vec![top.into_any_element()];
        if self.show_versions {
            for release in &detail.releases {
                let id = release.version.clone();
                let date = relative_date(&release.published_at, today());
                rows.push(
                    self.repo_row(
                        "clock.fill",
                        c.muted,
                        format!("Version {}", release.version),
                        div()
                            .flex()
                            .gap(px(t.space.md))
                            .child(
                                div().flex_1().min_w(px(0.)).truncate().children(
                                    release.notes.clone().filter(|n| !n.trim().is_empty()),
                                ),
                            )
                            .when(release.withdrawn, |d| {
                                d.child(div().text_color(rgb(c.warning)).child("Withdrawn"))
                            })
                            .child(div().flex_none().child(date)),
                    )
                    .id(SharedString::from(format!("store-version-{id}")))
                    .debug_selector(move || format!("store-version-{id}"))
                    .into_any_element(),
                );
            }
        }
        let full = permission_lines(&detail.listing.permissions)
            .iter()
            .any(|(_, warn)| *warn);
        let mut facts: Vec<AnyElement> = Vec::new();
        // Installed here and broken: said first, with the way to its details.
        if let Some((id, why)) = installed
            .as_ref()
            .and_then(|item| Some((item.id.clone(), self.start_problem(&item.id)?)))
        {
            facts.push(
                self.repo_row(
                    "exclamationmark.triangle.fill",
                    c.warning,
                    "Status".into(),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.md))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .debug_selector(|| "store-start-problem".into())
                                .child(format!("Couldn’t start: {why}")),
                        )
                        .child(self.details_button(&id, cx)),
                )
                .into_any_element(),
            );
        }
        facts.push(
            self.repo_row(
                if full {
                    "exclamationmark.shield"
                } else {
                    "checkmark.shield"
                },
                if full { c.warning } else { c.success },
                "Safety".into(),
                self.trust_line(detail),
            )
            .into_any_element(),
        );
        if !detail.contributes.is_empty() {
            facts.push(
                self.repo_row(
                    "sparkles",
                    c.muted,
                    "Adds".into(),
                    div().child(includes_text(&detail.contributes)),
                )
                .into_any_element(),
            );
        }
        let api = listing.latest.as_ref().and_then(|latest| latest.2);
        if let Some(api) = api {
            facts.push(
                self.repo_row(
                    "file.data",
                    c.muted,
                    "Extension API".into(),
                    div()
                        .debug_selector(|| "store-api".into())
                        .child(format!("v{api}")),
                )
                .into_any_element(),
            );
        }
        let compatibility = match compatibility(api) {
            Compatibility::SupportedLegacy | Compatibility::NativeV4 => "This version of Powermove",
            _ => "A newer version of Powermove",
        };
        facts.push(
            self.repo_row(
                "laptopcomputer",
                c.muted,
                "Works with".into(),
                div().child(compatibility),
            )
            .into_any_element(),
        );
        if let Some(licence) = &listing.licence {
            facts.push(
                self.repo_row("doc.text", c.muted, "Licence".into(), div().child(licence.clone()))
                    .into_any_element(),
            );
        }
        if let Some(origin) = &listing.forked_from {
            facts.push(
                self.repo_row(
                    "arrow.triangle.branch",
                    c.muted,
                    "Forked from".into(),
                    self.fork_origin("store-forked-from", origin, &listing.name, cx),
                )
                .into_any_element(),
            );
        }
        if let Some(release) = latest.filter(|r| r.file_count.is_some_and(|n| n > 0)) {
            let (id, commit) = (release.id.clone(), release.commit.clone());
            let here = Here::new(listing, release);
            let count = release.file_count.unwrap_or_default();
            let noun = if count == 1 { "File" } else { "Files" };
            facts.push(
                self.repo_row(
                    "chevron.left.forwardslash.chevron.right",
                    c.muted,
                    "Source".into(),
                    self.inline_action(
                        "store-source-toggle",
                        format!("Read {count} {noun}"),
                        "chevron.right",
                        false,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.open_source(&id, commit.clone(), here.clone(), cx)
                    })),
                )
                .into_any_element(),
            );
        }
        if let Some(item) = installed.filter(|item| !item.broken && !self.needs_trust(&item.id))
            && !detail.setup_values.is_empty()
        {
            let declarations = detail.setup_values.clone();
            facts.push(
                self.repo_row(
                    "slider.horizontal.3",
                    c.muted,
                    "Setup values".into(),
                    self.inline_action("store-setup", "Set Up…".into(), "chevron.right", false)
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.setup_values(&item, &declarations, window, cx);
                        })),
                )
                .into_any_element(),
            );
        }
        // Read N Files turns the facts into the release's files, in place.
        let body = match (&self.source_paths, latest) {
            (Some(paths), Some(_)) => self.source_view(paths, cx),
            _ => self.separated(facts),
        };
        out.push(
            self.outline_card()
                .child(self.separated(rows))
                .child(self.kit().separator())
                .child(body.opacity(self.transitions.swap_opacity(Swap::Rows)))
                .into_any_element(),
        );
        // The README reads under the table, as a repository's does; the
        // listing's own About stands in for a release without one. The
        // source has the page to itself.
        let release = latest.map(|release| release.id.as_str());
        let read = self.source_release.as_ref().map(|(id, _)| id.as_str()) == release;
        let readme = self
            .readme
            .as_ref()
            .filter(|readme| read && !readme.prose.is_empty());
        let about = detail
            .about
            .as_ref()
            .filter(|about| !about.trim().is_empty() && about.trim() != listing.tagline.trim());
        // Neither, while the files are on their way: the card fades in once,
        // with nothing under it to move.
        let reading = release.is_some() && self.source_fetching.as_deref() == release;
        let card = if self.source_paths.is_some() || (reading && readme.is_none()) {
            None
        } else if let Some(readme) = readme {
            Some(
                self.outline_card()
                    .debug_selector(|| "store-readme".into())
                    .child(self.card_header("book", "README".into()))
                    .child(self.kit().separator())
                    .child(self.prose(&readme.prose, Some(&listing.name))),
            )
        } else {
            about.map(|about| {
                self.outline_card()
                    .debug_selector(|| "store-about".into())
                    .child(self.card_header("book", "About".into()))
                    .child(self.kit().separator())
                    .child(
                        div()
                            .p(px(t.space.lg))
                            .text_role(t, Text::Reading)
                            .text_color(rgb(c.text))
                            .child(about.clone()),
                    )
            })
        };
        out.extend(card.map(|card| {
            card.opacity(self.transitions.swap_opacity(Swap::Card))
                .into_any_element()
        }));
        vec![
            back.into_any_element(),
            head.into_any_element(),
            self.settling(
                Skeleton::Detail,
                false,
                div().flex().flex_col().gap(px(t.space.xl)).children(out),
                cx,
            )
            .opacity(shown)
            .into_any_element(),
        ]
    }

    /// An outlined card: rows on the page's ground inside a hairline edge.
    fn outline_card(&self) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .corner(t, t.metrics.group_radius)
            .border_1()
            .border_color(rgb(t.colors.hairline))
    }

    /// The listing's table's rows, one hairline between each.
    fn separated(&self, rows: Vec<AnyElement>) -> Div {
        let mut list = div().flex().flex_col();
        for (i, row) in rows.into_iter().enumerate() {
            if i > 0 {
                list = list.child(self.kit().separator());
            }
            list = list.child(row);
        }
        list
    }

    /// One row of the listing's table, its height and insets.
    fn table_row(&self) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .items_center()
            .gap(px(t.space.md))
            .min_h(px(t.metrics.form_row + t.space.xs))
            .px(px(t.space.lg))
            .text_role(t, Text::Reading)
    }

    /// A row of the listing's table: a symbol and a name, then its value in
    /// the muted ink.
    fn repo_row(
        &self,
        symbol: &str,
        tint: u32,
        name: String,
        value: impl IntoElement,
    ) -> Div {
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        self.table_row()
            .child(self.kit().symbol(symbol, ROW_SYMBOL, Weight::Regular, tint))
            .child(
                div()
                    .flex_none()
                    .w(px(m.value_column * 1.5))
                    .font_weight(FontWeight(t.typography.medium_weight))
                    .text_color(rgb(c.text))
                    .child(name),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_color(rgb(c.muted))
                    .child(value),
            )
    }

    /// A listing page's title: its icon, a large name and the lines under it.
    fn listing_title(
        &self,
        listing: &Listing,
        icon: Option<Arc<Image>>,
        lines: impl IntoIterator<Item = AnyElement>,
    ) -> Div {
        let icon = self.icon_well(&listing.slug, icon, self.tokens.metrics.control * 2.);
        self.title_block(Some(icon), listing.name.clone().into(), lines, None)
    }

    /// Every Store page's title, over a hairline.
    fn title_block(
        &self,
        icon: Option<Div>,
        name: SharedString,
        lines: impl IntoIterator<Item = AnyElement>,
        actions: Option<AnyElement>,
    ) -> Div {
        let t = &self.tokens;
        let title = div()
            .flex()
            .items_center()
            .gap(px(t.space.lg))
            .children(icon)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.hair))
                    .text_role(t, Text::Reading)
                    .text_color(rgb(t.colors.muted))
                    .child(
                        div()
                            .id("store-heading")
                            .role(Role::Heading)
                            .aria_label(name.clone())
                            .truncate()
                            .text_role(t, Text::Display)
                            .text_color(rgb(t.colors.text))
                            .child(name),
                    )
                    .children(lines),
            )
            .children(actions);
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.xl))
            .pt(px(t.space.md))
            .child(title)
            .child(self.kit().separator())
    }

    /// The live version, in an outlined chip.
    fn version_chip(&self, version: &str) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.sm))
            .h(px(t.metrics.control))
            .px(px(t.space.lg))
            .rounded_full()
            .border_1()
            .border_color(rgb(t.colors.hairline))
            .child(
                self.kit()
                    .symbol("tag", t.metrics.symbol_panel, Weight::Regular, t.colors.muted),
            )
            .child(version.to_owned())
    }

    /// A quiet count in the controls row: a symbol, the figure and its noun.
    fn meta_item(&self, symbol: &str, figure: String, noun: &str) -> Div {
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.sm))
            .text_role(t, Text::Title)
            .text_color(rgb(c.muted))
            .child(self.kit().symbol(symbol, m.symbol_panel, Weight::Regular, c.muted))
            .child(
                div()
                    .flex()
                    .gap(px(t.space.xs))
                    .child(div().text_color(rgb(c.text)).child(figure))
                    .when(!noun.is_empty(), |d| d.child(noun.to_owned())),
            )
    }

    /// A text action with a small trailing chevron: a medium-weight label,
    /// or a quiet muted one under a section's content.
    fn inline_action(
        &self,
        id: &'static str,
        label: String,
        chevron: &str,
        quiet: bool,
    ) -> Stateful<Div> {
        let t = &self.tokens;
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .role(Role::Button)
            .aria_label(label.clone())
            .text_role(t, if quiet { Text::Reading } else { Text::Title })
            .text_color(rgb(if quiet { t.colors.muted } else { t.colors.text }))
            .hover_style(|d| d.opacity(0.75))
            .child(label)
            .child(self.kit().symbol(
                chevron,
                t.metrics.symbol_inline * 0.75,
                Weight::Semibold,
                t.colors.muted,
            ))
    }

    /// Whether the page's action can run now.
    fn action_enabled(&self, action: DetailAction) -> bool {
        match action {
            DetailAction::Install | DetailAction::InstallAndSetUp | DetailAction::Update => {
                self.services.source.is_some() && self.busy.is_none()
            }
            DetailAction::TurnOn | DetailAction::Trust | DetailAction::SetUp => self.busy.is_none(),
            _ => false,
        }
    }

    /// Runs the open page's action, read from the page as it is now.
    fn run_detail_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, Load::Ready(detail))) = self.detail.clone() else {
            return;
        };
        let action = self.action(&detail);
        if !self.action_enabled(action) {
            return;
        }
        let listing = &detail.listing;
        let installed = self.installed(listing).cloned();
        match action {
            DetailAction::SetUp => {
                if let Some(item) = installed {
                    self.setup_values(&item, &detail.setup_values, window, cx);
                }
            }
            DetailAction::Trust => {
                if let Some(item) = installed {
                    self.confirm_trust(&item, window, cx);
                }
            }
            DetailAction::TurnOn => {
                let id = installed
                    .map(|item| item.id)
                    .unwrap_or_else(|| listing.slug.clone());
                self.turn(&id, true, cx);
            }
            DetailAction::Update => {
                if let Some(item) = installed {
                    self.set_page(Page::Updates, cx);
                    self.message = Some(format!("Review the update for {}.", item.name));
                }
            }
            DetailAction::Install | DetailAction::InstallAndSetUp => {
                if let Some(pick) = listing_pick(listing) {
                    let set_up = (action == DetailAction::InstallAndSetUp)
                        .then(|| listing.slug.clone());
                    self.consent_then_install(pick, set_up, window, cx);
                }
            }
            _ => {}
        }
    }


    fn link(&self, id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
        let label = label.into();
        let id = id.into();
        let selector = id.clone();
        div()
            .id(id)
            .debug_selector(move || selector.to_string())
            .role(Role::Button)
            .aria_label(label.clone())
            .text_role(&self.tokens, Text::Title)
            .text_color(rgb(self.tokens.colors.text))
            .hover_style(|d| d.opacity(0.75))
            .child(label)
    }

    fn version_text(&self, version: String) -> Div {
        div()
            .text_role(&self.tokens, Text::Reading)
            .font_features(kit::tabular())
            .text_color(rgb(self.tokens.colors.muted))
            .child(version)
    }

    /// What it may do, in a few words; ⓘ says it in full, as in Settings.
    fn trust_line(&self, detail: &Detail) -> Div {
        let full = permission_lines(&detail.listing.permissions)
            .iter()
            .any(|(_, warn)| *warn);
        let info = match &self.trust_info {
            Some(info) => info.clone().into_any_element(),
            None => div()
                .id("store-trust-info-drawn")
                .child(self.kit().symbol(
                    "info.circle",
                    ROW_SYMBOL,
                    Weight::Regular,
                    self.tokens.colors.muted,
                ))
                .tooltip(kit::tooltip(&self.tokens, trust_words(detail)))
                .into_any_element(),
        };
        div()
            .flex()
            .items_center()
            .gap(px(self.tokens.space.sm))
            .child(if full {
                "Needs full access"
            } else {
                "Runs in the sandbox"
            })
            .child(
                div()
                    .debug_selector(|| "store-trust-info".into())
                    .child(info),
            )
    }

    /// The open listing's ⓘ says what that listing may do.
    fn ensure_trust_info(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((_, Load::Ready(detail))) = &self.detail else {
            self.trust_info = None;
            return;
        };
        let words = trust_words(detail);
        match &self.trust_info {
            Some(info) => info.read(cx).set_text(&words),
            None => {
                self.trust_info = InfoButton::new(&words, ROW_SYMBOL, window)
                    .map(|info| cx.new(|_| info));
            }
        }
    }

    /// Shows the release's files in the listing's table.
    fn open_source(
        &mut self,
        release: &str,
        commit: Option<String>,
        here: Here,
        cx: &mut Context<Self>,
    ) {
        self.source_generation += 1;
        self.source_closed.clear();
        self.transitions.swap(Swap::Rows, &self.tokens);
        if let Some((_, files)) = self
            .source_release
            .as_ref()
            .filter(|(id, _)| id == release)
        {
            self.source_paths = Some(Load::Ready(files.keys().cloned().collect()));
            self.read_main_source(cx);
            return;
        }
        self.source_paths = Some(Load::Loading);
        self.fetch_source(release, commit, here);
        cx.notify();
    }

    /// The open listing's files, before they are asked for: reading them is
    /// then a click, not a wait.
    fn fetch_source_ahead(&mut self) {
        let Some((listing, Load::Ready(detail))) = &self.detail else {
            return;
        };
        let Some(release) = live_release(detail)
            .filter(|r| r.size_bytes.is_some_and(|size| size <= SOURCE_AHEAD))
        else {
            return;
        };
        let (id, commit) = (release.id.clone(), release.commit.clone());
        let here = Here::new(listing, release);
        self.fetch_source(&id, commit, here);
    }

    /// Gets a release's files, once: from this Mac's history when it is
    /// installed here, else from its objects, each checked by its hash and
    /// their commit against the one the Store names for the release.
    fn fetch_source(&mut self, release: &str, commit: Option<String>, here: Here) {
        let have = self.source_release.as_ref().is_some_and(|(id, _)| id == release);
        if have || self.source_fetching.as_deref() == Some(release) {
            return;
        }
        let release = release.to_owned();
        self.source_fetching = Some(release.clone());
        let profile = self.services.profile.clone();
        let origin = self.services.source.as_ref().map(|source| source.origin);
        self.run(move |client| {
            // The copy installed here; else its git objects; else, on a
            // Store that doesn't send objects, its archive checked against
            // the registry's record.
            let files = installed_source(&profile, &here, &release, commit.as_deref()).map_or_else(
                || {
                    client
                        .and_then(|mut c| c.objects(&release))
                        .map_err(load_error)
                        .and_then(|frames| source_files(&frames, commit.as_deref()))
                        .or_else(|error| {
                            store_install::archived_files(origin.ok_or(error.clone())?, &release)
                                .map_err(|_| error)
                        })
                },
                Ok,
            );
            Reply::SourceRelease(release, files.map(Arc::new))
        });
    }

    /// Back to the listing's facts, with About under them.
    fn close_source(&mut self, cx: &mut Context<Self>) {
        self.source_generation += 1;
        self.source_paths = None;
        self.source_closed.clear();
        self.transitions.swap(Swap::Rows, &self.tokens);
        if self.source_file.take().is_some() {
            self.transitions.swap(Swap::Card, &self.tokens);
        }
        cx.notify();
    }

    /// Opens or closes a folder in the file tree.
    fn toggle_source_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        if !self.source_closed.remove(&folder) {
            self.source_closed.insert(folder);
        }
        cx.notify();
    }

    /// The source opens on its entry file.
    fn read_main_source(&mut self, cx: &mut Context<Self>) {
        if let Some(Load::Ready(paths)) = &self.source_paths
            && let Some(path) = main_file(paths).cloned()
        {
            self.read_source(path, cx);
        }
        cx.notify();
    }

    /// Opens one of the release's files beside the tree.
    fn read_source(&mut self, path: String, cx: &mut Context<Self>) {
        self.source_generation += 1;
        let code = self
            .source_release
            .as_ref()
            .and_then(|(_, files)| files.get(&path))
            .and_then(|bytes| source_text(bytes))
            .map_or_else(
                || Load::Failed("Powermove couldn't preview this file as text.".to_owned()),
                |text| Load::Ready(Code::new(&path, &text)),
            );
        self.source_file = Some((path, code));
        self.transitions.swap(Swap::Card, &self.tokens);
        cx.notify();
    }


    /// The release's files in place of the facts: a way back and the open
    /// file's path, then the file tree beside its text.
    fn source_view(&self, paths: &Load<Vec<String>>, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        let back = div()
            .id("store-source-back")
            .debug_selector(|| "store-source-back".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            .role(Role::Button)
            .aria_label("Details")
            .hover_style(|d| d.opacity(0.75))
            .child(
                self.kit()
                    .symbol("chevron.left", m.symbol_inline, Weight::Regular, c.muted),
            )
            .child("Details")
            .on_click(cx.listener(|v, _, _, cx| v.close_source(cx)));
        let mut nav = self
            .table_row()
            .child(div().flex_none().w(px(TREE_WIDTH - t.space.lg)).child(back));
        if let Some((path, code)) = &self.source_file {
            let (folder, name) = path.rsplit_once('/').map_or(("", path.as_str()), |(f, n)| (f, n));
            nav = nav.child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    // Level with the file's text under it.
                    .pl(px(t.space.lg - t.space.md))
                    .truncate()
                    .flex()
                    .when(!folder.is_empty(), |d| {
                        d.child(div().text_color(rgb(c.muted)).child(format!("{folder}/")))
                    })
                    .child(name.to_owned()),
            );
            if let Load::Ready(code) = code
                && code.prose.is_empty()
            {
                nav = nav.child(
                    div()
                        .flex_none()
                        .font_features(kit::tabular())
                        .text_color(rgb(c.muted))
                        .child(match code.lines {
                            1 => "1 line".to_owned(),
                            n => format!("{n} lines"),
                        }),
                );
            }
        }
        let body = match paths {
            Load::Loading => self.tree_skeleton(),
            Load::Failed(error) => self.card_status(error),
            Load::Ready(paths) => {
                let mut tree = div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(TREE_WIDTH))
                    .p(px(t.space.sm))
                    .gap(px(t.metrics.list_gap))
                    .border_r_1()
                    .border_color(rgb(c.hairline));
                self.tree_rows(paths, "", 0, &mut |row| {
                    tree.extend([row]);
                }, cx);
                div().flex().child(tree).child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .opacity(self.transitions.swap_opacity(Swap::Card))
                        .children(self.source_file.as_ref().map(|(_, code)| match code {
                            Load::Ready(code) if code.prose.is_empty() => self.code_lines(code),
                            Load::Ready(code) => self.prose(&code.prose, None),
                            Load::Failed(error) => self.card_status(error),
                            Load::Loading => self.card_status("Loading file…"),
                        })),
                )
            }
        };
        div()
            .flex()
            .flex_col()
            .child(nav)
            .child(self.kit().separator())
            .child(body)
    }

    /// A folder's rows in the file tree, and its open folders' under them.
    fn tree_rows(
        &self,
        paths: &[String],
        folder: &str,
        depth: usize,
        add: &mut dyn FnMut(AnyElement),
        cx: &mut Context<Self>,
    ) {
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        let open_file = self.source_file.as_ref().map(|(path, _)| path.as_str());
        for (name, file) in folder_entries(paths, folder) {
            let path = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            let open = file.is_none() && !self.source_closed.contains(&path);
            let selected = open_file == Some(path.as_str());
            let id = match file {
                Some(i) => format!("store-file-{i}"),
                None => format!("store-folder-{path}"),
            };
            let chevron = file.is_none().then(|| {
                self.kit().symbol(
                    if open { "chevron.down" } else { "chevron.right" },
                    m.symbol_inline * 0.75,
                    Weight::Semibold,
                    c.muted,
                )
            });
            let symbol = match (file, open) {
                (Some(_), _) => file_symbol(name),
                (None, true) => "folder.open",
                (None, false) => "folder",
            };
            let target = path.clone();
            add(div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .role(Role::Button)
                .aria_label(name.to_owned())
                .flex()
                .items_center()
                .gap(px(t.space.sm))
                .h(px(m.row))
                .pl(px(t.space.sm + depth as f32 * t.space.xl))
                .pr(px(t.space.sm))
                .corner(t, t.radius.nested(m.group_radius, t.space.sm))
                .text_role(t, Text::Reading)
                .text_color(rgb(if selected { c.text } else { c.secondary }))
                .when(selected, |d| d.bg(rgb(c.fill_strong)))
                .when(!selected, |d| d.hover_style(|d| d.bg(rgb(c.hover))))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .w(px(m.symbol_inline))
                        .children(chevron),
                )
                .child(self.kit().symbol(symbol, m.symbol_panel, Weight::Regular, c.muted))
                .child(div().flex_1().min_w(px(0.)).truncate().child(name.to_owned()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if file.is_some() {
                        v.read_source(target.clone(), cx)
                    } else {
                        v.toggle_source_folder(target.clone(), cx)
                    }
                }))
                .into_any_element());
            if open {
                self.tree_rows(paths, &path, depth + 1, add, cx);
            }
        }
    }

    /// The file tree and its code while they are on their way.
    fn tree_skeleton(&self) -> Div {
        let t = &self.tokens;
        let m = &t.metrics;
        let bar = |width: f32| self.skeleton_block(width, t.space.md + t.space.hair, t.radius.xs);
        let tree = [72., 96., 56., 112., 80.].map(|width| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.sm))
                .h(px(m.row))
                .pl(px(t.space.sm * 2. + m.symbol_inline))
                .child(self.skeleton_block(m.symbol_panel, m.symbol_panel, t.radius.xs))
                .child(bar(width))
        });
        let code = [240., 176., 312., 208., 264., 144.].map(|width| {
            div().flex().items_center().h(px(CODE_LINE)).child(bar(width))
        });
        div()
            .flex()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(TREE_WIDTH))
                    .p(px(t.space.sm))
                    .gap(px(m.list_gap))
                    .border_r_1()
                    .border_color(rgb(t.colors.hairline))
                    .children(tree),
            )
            .child(div().p(px(t.space.lg)).children(code))
    }

    /// An open file's text in its language's colours, numbered by line.
    fn code_lines(&self, code: &Code) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let numbers = (1..=code.lines)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        div()
            .debug_selector(|| "store-code".into())
            .flex()
            .py(px(t.space.lg))
            .text_role(t, Text::Body)
            .line_height(px(CODE_LINE))
            .font_family(pm_design::CODE_FONT)
            .child(
                div()
                    .flex_none()
                    .px(px(t.space.lg))
                    .text_right()
                    .text_color(rgb(c.muted))
                    .opacity(0.6)
                    .child(numbers),
            )
            .child(
                // Long lines scroll sideways; the page keeps the vertical
                // wheel.
                div()
                    .id("store-code-lines")
                    .debug_selector(|| "store-code-lines".into())
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .pr(px(t.space.lg))
                    .child(self.code_text(code)),
            )
    }

    /// Code in its language's colours, its lines unbroken.
    fn code_text(&self, code: &Code) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let dark = t.scheme == pm_design::Scheme::Dark;
        let spans = code.spans.iter().map(|(range, ink)| {
            let color = rgb(ink.color(dark).unwrap_or(c.muted));
            (range.clone(), HighlightStyle::color(gpui::rgb_to_hsla(color)))
        });
        div()
            .flex_none()
            .whitespace_nowrap()
            .text_role(t, Text::Body)
            .line_height(px(CODE_LINE))
            .font_family(pm_design::CODE_FONT)
            .text_color(rgb(c.text))
            .child(StyledText::new(code.text.clone()).with_highlights(spans))
    }

    /// A quiet line in a card's body while it loads or when it can't.
    fn card_status(&self, text: &str) -> Div {
        let t = &self.tokens;
        div()
            .p(px(t.space.xl))
            .text_color(rgb(t.colors.secondary))
            .child(text.to_owned())
    }

    /// A card's header row: a symbol and its title (About, a file's path).
    fn card_header(&self, symbol: &str, title: String) -> Div {
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        div()
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .min_h(px(m.form_row))
            .px(px(t.space.lg))
            .text_role(t, Text::Title)
            .child(
                self.kit()
                    .symbol(symbol, ROW_SYMBOL, Weight::Regular, c.muted),
            )
            .child(div().flex_1().min_w(px(0.)).truncate().child(title))
    }

    /// The sheet looks up its parent through GPUI. That window is unavailable
    /// until the button's window update finishes.
    pub(super) fn request_publish_sign_in(
        &mut self,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut App) + 'static,
    ) {
        self.message = None;
        cx.notify();
        cx.defer(open);
    }

    /// What the last action said, floating over the page's foot as the
    /// app's other toasts do: it never moves the page under it.
    fn message_line(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let message = self.message.as_deref()?;
        let sign_in = message == crate::publish::SIGN_IN;
        let (message, offer_sign_in) = if sign_in {
            publish_sign_in_message(crate::cloud::sign_in_available(cx), self.owner.is_some())
        } else {
            (message, false)
        };
        let toast = self
            .kit()
            .message_toast("store-message", message.to_owned())
            .debug_selector(|| "store-message".into())
            .role(Role::Status);
        // Round a button in it: concentric with the capsule it holds.
        let hold = |toast: Stateful<Div>| {
            toast.rounded_full().pr(px(self.tokens.space.md))
        };
        // Edits that clashed with an update: their versions are a click away.
        if let Some((_, id)) = self
            .message_history
            .clone()
            .filter(|(said, _)| said == message)
        {
            return Some(
                hold(toast).child(
                    self.button("store-show-history", "Show History", true, false)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            crate::settings_window::show_page(format!("extension:{id}"), cx)
                        })),
                ),
            );
        }
        // The same account sheet is available from Settings and the Store.
        if offer_sign_in && let Some(owner) = self.owner.clone() {
            return Some(
                hold(toast).child(
                    self.button("store-sign-in", "Sign In…", true, false)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let owner = owner.clone();
                            v.request_publish_sign_in(cx, move |cx| {
                                crate::cloud::open_sign_in(owner, cx)
                            });
                        })),
                ),
            );
        }
        Some(toast)
    }
}

impl StoreWindow {
    pub(crate) fn screen_page(&self) -> &'static str {
        if self.publishing.is_some() {
            return "publish";
        }
        if self.detail.is_some() {
            return "detail";
        }
        if self.profile.is_some() {
            return "profile";
        }
        match self.page {
            Page::Extensions => "extensions",
            Page::Installed => "installed",
            Page::Updates => "updates",
            Page::MadeByYou => "madeByYou",
        }
    }

    pub(crate) fn screen_state(&self) -> Value {
        let mut items = Vec::new();
        let mut total = 0;
        let mut add = |id: &str, name: &str, detail: &str, openable: bool| {
            total += 1;
            if items.len() < 200 {
                items.push(json!({"id":id,"name":name,"detail":detail,"openable":openable}));
            }
        };
        let profile = self.profile.as_ref();
        match self.page {
            _ if profile.is_some() => {
                let shared = profile.and_then(ProfilePage::known);
                for listing in shared.iter().flat_map(|p| &p.listings) {
                    add(&listing.repo_id, &listing.name, &listing.tagline, true);
                }
            }
            Page::Extensions => {
                for listing in self.display_listings() {
                    add(&listing.repo_id, &listing.name, &listing.tagline, true);
                }
            }
            Page::MadeByYou => {
                for item in &self.yours {
                    add(&item.id, &item.name, &item.version, item.coordinate.is_some());
                }
            }
            Page::Installed | Page::Updates => {
                let known: std::collections::HashSet<_> = self.known_listings()
                    .into_iter().map(|l| l.repo_id).collect();
                for item in self.screen_installed() {
                    add(&item.id, &item.name, &item.version,
                        item.repo.as_ref().is_some_and(|repo| known.contains(repo)));
                }
            }
        }
        fn status<T>(load: &Load<T>) -> (bool, Option<&str>) {
            match load {
                Load::Loading => (true, None),
                Load::Failed(error) => (false, Some(error)),
                Load::Ready(_) => (false, None),
            }
        }
        let (loading, error) = if let Some((_, state)) = &self.detail {
            status(state)
        } else if let Some(page) = profile {
            status(&page.load)
        } else if self.page == Page::Extensions {
            match self.catalog.state {
                CatalogState::Idle | CatalogState::Loading => (true, None),
                CatalogState::Failed(_) => (false, Some(GENERIC)),
                CatalogState::Ready => (false, None),
            }
        } else {
            status(&self.library)
        };
        json!({"page":self.screen_page(), "query":self.query, "items":items, "total":total,
            "busy":self.busy.is_some() || loading || (self.page == Page::Updates && self.checking_updates),
            "error":error, "detail":self.detail.as_ref().map(|(l,_)| &l.repo_id),
            "profile":profile.map(|page| &page.handle)})
    }

    fn screen_installed(&self) -> impl Iterator<Item = &Installed> {
        let installed = match &self.library {
            Load::Ready(rows) => rows.as_slice(),
            _ => &[],
        };
        installed.iter().filter(|item| self.page != Page::Updates
            || item.attention_key().is_some_and(|key| !self.dismissed_updates.contains(&key)))
    }

    pub(crate) fn screen_action(
        &mut self,
        kind: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.publishing.is_some() {
            if kind == "back" {
                self.close_publish(cx);
            }
            return Ok(());
        }
        match kind {
            "extensions" => self.set_page(Page::Extensions, cx),
            "installed" => self.set_page(Page::Installed, cx),
            "updates" => self.set_page(Page::Updates, cx),
            "madeByYou" => self.set_page(Page::MadeByYou, cx),
            "search" => self.set_query(value, cx),
            "more" => self.more(cx),
            "back" => self.back(cx),
            "open" if self.profile.is_some() => {
                let listing = self.profile.as_mut()
                    .and_then(|page| page.listings().iter().find(|l| l.repo_id == value).cloned());
                if let Some(listing) = listing {
                    self.open_detail(listing, cx);
                }
            }
            "open" if self.page == Page::MadeByYou => {
                if let Some(coordinate) = self.yours.iter().find(|row| row.id == value)
                    .and_then(|row| row.coordinate.clone())
                {
                    self.open_owner(&coordinate, cx);
                }
            }
            "open" => {
                let listing = if self.page == Page::Extensions {
                    self.display_listings().into_iter().find(|l| l.repo_id == value)
                } else {
                    let repo = self.screen_installed().find(|row| row.id == value)
                        .and_then(|row| row.repo.as_ref());
                    self.known_listings().into_iter().find(|l| Some(&l.repo_id) == repo)
                };
                if let Some(listing) = listing {
                    self.open_detail(listing, cx);
                }
            }
            _ => return Err("Unknown Store action".into()),
        }
        Ok(())
    }
}

impl Render for StoreWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        if let Some((_, picture)) = self.me(cx) {
            self.ensure_icons(picture);
        }
        let (kind, loading) = match (&self.detail, self.page) {
            _ if self.profile.is_some() => (
                Skeleton::Profile,
                matches!(self.profile.as_ref().map(|p| &p.load), Some(Load::Loading)),
            ),
            (Some((_, state)), _) => (Skeleton::Detail, matches!(state, Load::Loading)),
            (None, Page::Extensions) => (
                Skeleton::Catalogue,
                matches!(
                    self.catalog.state,
                    CatalogState::Idle | CatalogState::Loading
                ) && self.display_listings().is_empty(),
            ),
            _ => (Skeleton::Library, matches!(self.library, Load::Loading)),
        };
        self.watch_load(loading.then_some(kind), cx);
        self.transitions
            .frame(loading.then_some(kind), &self.tokens, window);
        self.ensure_switches(window, cx);
        self.ensure_publish_fields(window, cx);
        self.frame_kit = Some(Kit::new(
            &self.tokens,
            &self.motion,
            Self::motion,
            window,
            cx,
        ));
        let t = self.tokens.clone();
        let viewport = window.viewport_size();
        self.page_room = (f32::from(viewport.height) - PAGE_CHROME).max(0.);
        let publishing = self.publishing.is_some();
        let content = if publishing {
            self.publish_page(cx)
        } else if let Some((listing, load)) = &self.detail {
            div().children(self.detail_view(listing, load, cx))
        } else if let Some(profile) = &self.profile {
            self.profile_view(profile, cx)
        } else {
            let list = if loading {
                vec![]
            } else {
                self.list(cx)
            };
            let list = self.settling(
                kind,
                loading,
                div().flex().flex_col().gap(px(t.space.xl)).children(list),
                cx,
            );
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.xl))
                .child(self.page_title(loading, cx))
                .child(list)
        };
        let (x, opacity) = self.transitions.page();
        // Every page is one centred column, however wide the window.
        let content = div()
            .flex()
            .justify_center()
            .child(content.w_full().max_w(px(DETAIL_WIDTH)))
            .relative()
            .left(px(x))
            .when(!self.over() && !publishing, |d| d.opacity(opacity));
        // Home's layout: the sidebar on the window's ground, and one inset
        // sheet holding Home's header (the title, the search in the middle,
        // the page's actions; then a quiet count and text actions) over the
        // page.
        let (c, m) = (&t.colors, &t.metrics);
        use crate::project_library::{CARD_LEAST, HEADER, INSET, SEARCH_MAX, SEARCH_ROOM};
        self.ensure_trust_info(window, cx);
        self.open_setup_after_install(window, cx);
        let sheet = (f32::from(window.viewport_size().width) - m.sidebar - m.dock_gap).max(0.);
        let search_width = SEARCH_MAX.min(sheet - SEARCH_ROOM).max(CARD_LEAST);
        let search = match self.search.clone() {
            Some(field) => div()
                .flex()
                .items_center()
                .h(px(m.control))
                .child(field),
            None => self.kit().search(None, Some(SEARCH_KEY)),
        }
        .w(px(search_width))
        .flex_shrink_1()
        .min_w(px(0.));
        let side = || div().flex().flex_1().items_center();
        // A page over another leads back to it; each page names itself.
        let back = (publishing || self.over()).then(|| {
            let page = self.back_title();
            div()
                .id("store-back")
                .debug_selector(|| "store-back".into())
                .flex()
                .min_w(px(0.))
                .items_center()
                .gap(px(t.space.sm))
                .h(px(m.control))
                .role(Role::Button)
                .aria_label(format!("Back to {page}"))
                .text_role(&t, Text::Title)
                .text_color(rgb(c.muted))
                .hover_style(|d| d.text_color(rgb(c.text)))
                .child(
                    self.kit()
                        .symbol("chevron.left", m.symbol_inline, Weight::Semibold, c.muted),
                )
                .child(div().min_w(px(0.)).truncate().child(page))
                .on_click(cx.listener(|v, _, _, cx| {
                    if v.publishing.is_some() {
                        v.close_publish(cx)
                    } else {
                        v.back(cx)
                    }
                }))
        });
        let publish = (self.page != Page::MadeByYou && !publishing).then(|| {
            self.button("store-publish-start", "Publish Extension", true, false)
                .on_click(cx.listener(|v, _, _, cx| v.set_page(Page::MadeByYou, cx)))
        });
        let title_row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.xl))
            .h(px(HEADER))
            .child(side().children(back))
            .children((!publishing).then_some(search))
            .child(side().justify_end().gap(px(t.space.sm)).children(publish));
        let header = div()
            .flex_none()
            .px(px(INSET))
            .pb(px(t.space.md))
            .child(title_row);
        let column = div().flex().flex_col().w_full().min_w(px(0.));
        let toast = self.message_line(cx).map(|toast| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(t.space.xl))
                .flex()
                .justify_center()
                .px(px(INSET))
                .child(toast)
        });
        let [top_slots, bottom_slots] = ["store.top", "store.bottom"]
            .map(|id| crate::builtins::window_slot(self.slot_owner.as_ref(), id, &t, window, cx));
        let slot_row = |slots: Vec<AnyElement>| {
            (!slots.is_empty())
                .then(|| div().flex().flex_none().flex_col().px(px(INSET)).children(slots))
        };
        let top_slots = slot_row(top_slots);
        let bottom_slots = slot_row(bottom_slots);
        let body = div()
            .id("store-body")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(if self.over() {
                &self.detail_scroll
            } else {
                &self.scroll
            })
            .pt(px(t.space.sm))
            .pb(px(t.space.section * 2.))
            .px(px(INSET))
            .child(column.child(content));
        let sheet = div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .mr(px(m.dock_gap))
            .mb(px(m.dock_gap))
            .flex()
            .flex_col()
            .corner(&t, m.panel_radius)
            .bg(rgb(c.panel))
            .elevated(&t, pm_design::Elevation::Panel)
            .overflow_hidden()
            .child(header)
            .children(top_slots)
            .child(body)
            .children(bottom_slots)
            .children(toast);
        let agent = publishing
            .then(|| self.publish_agent_column(f32::from(viewport.width) - m.sidebar, window, cx))
            .flatten();
        div()
            .id("store")
            .size_full()
            .flex()
            .when(!self.embedded, |d| d.bg(rgb(t.colors.window)).pt(px(t.metrics.toolbar)))
            .text_color(rgb(t.colors.text))
            .text_role(&t, Text::Body)
            .font_family(pm_design::TEXT_FONT)
            .children(crate::builtins::screens::render(
                self.slot_owner.as_ref(), "store", || self.screen_state(),
                Some(self.sidebar(cx).into_any_element()), sheet.into_any_element(),
                self.native_content.clone(), window, cx,
            ))
            .children(agent)
            .child(self.kit().settle())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
    }
}
impl StoreWindow {
    /// Home's text action: a symbol and a label in the muted ink, washed
    /// under the pointer; it opens our menu.
    fn text_action(
        &self,
        id: &'static str,
        symbol: &str,
        label: String,
        anchor: Rc<RefCell<Option<Bounds<Pixels>>>>,
    ) -> Stateful<Div> {
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        let kit = self.kit();
        let action = div()
            .id(id)
            .debug_selector(move || id.into())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.sm))
            .h(px(m.control))
            .px(px(t.space.md + t.space.hair))
            .rounded(px(t.radius.md))
            .role(Role::Button)
            .tab_index(0)
            .aria_label(label.clone())
            .text_role(t, Text::Body)
            .text_color(rgb(c.muted))
            .child(kit.symbol(symbol, m.symbol_toolbar, Weight::Regular, c.muted))
            .child(label)
            .child(
                canvas(
                    move |bounds, _, _| *anchor.borrow_mut() = Some(bounds),
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        kit.wash(action, kit::key(id), t.radius.md)
    }
    /// The catalogue's controls row: what kind it shows, and its order as
    /// Home's sort.
    fn catalog_controls(&self, cx: &mut Context<Self>) -> Div {
        let counts = kind_counts(&self.known_listings());
        let kinds: Vec<Option<usize>> = std::iter::once(None)
            .chain((0..KINDS.len()).filter(|&i| counts[i] > 0).map(Some))
            .collect();
        let kind = self.kind_filter.map_or("All Kinds", |i| KINDS[i].1);
        let menu = self
            .text_action(
                "store-kind",
                "line.3.horizontal.decrease",
                kind.to_owned(),
                self.kind_anchor.clone(),
            )
            .on_click(cx.listener(|v, _, window, cx| v.open_kind_menu(window, cx)))
            .into_any_element();
        // As many as read at a glance; more stay in the menu.
        let filter = if (3..=6).contains(&kinds.len()) {
            let this = cx.entity().downgrade();
            Segments {
                id: "store.kinds".into(),
                label: "Kind",
                options: kinds
                    .iter()
                    .map(|kind| kind.map_or("All", |i| KINDS[i].1))
                    .collect(),
                chosen: kinds
                    .iter()
                    .position(|kind| *kind == self.kind_filter)
                    .unwrap_or(0),
                tokens: self.tokens.clone(),
                drawn: menu,
                choose: Rc::new(move |index, _, cx| {
                    if let Some(kind) = kinds.get(index).copied() {
                        let _ = this.update(cx, |v, cx| v.set_kind_filter(kind, cx));
                    }
                }),
            }
            .into_any_element()
        } else {
            menu
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(filter)
            .child(
                self.text_action(
                    "store-sort",
                    "arrow.up.arrow.down",
                    self.sort.label().to_owned(),
                    self.sort_anchor.clone(),
                )
                .on_click(cx.listener(|v, _, window, cx| v.open_sort_menu(window, cx))),
            )
    }
    fn open_kind_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = *self.kind_anchor.borrow() else {
            return;
        };
        let known = self.known_listings();
        let counts = kind_counts(&known);
        let kinds: Vec<Option<usize>> = std::iter::once(None)
            .chain((0..KINDS.len()).filter(|&i| counts[i] > 0).map(Some))
            .collect();
        let options: Vec<Value> = kinds
            .iter()
            .map(|kind| {
                json!({
                    "label": kind.map_or("All Kinds", |i| KINDS[i].1),
                    "checked": *kind == self.kind_filter,
                })
            })
            .collect();
        let this = cx.entity().downgrade();
        crate::v4_native::menu_at(
            window,
            &options,
            crate::v4_native::Place::Below(bounds),
            cx,
            move |index, cx| {
                let Some(kind) = index.and_then(|i| kinds.get(i).copied()) else {
                    return;
                };
                let _ = this.update(cx, |v, cx| v.set_kind_filter(kind, cx));
            },
        );
    }
}
/// A listing's artwork when it has none: two hues fixed by its repository
/// (v1.2.0's `artFor`), as a diagonal ramp.
pub(crate) fn art(seed: &str) -> (u32, u32) {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in seed.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let first = hash % 360;
    let second = (first + 20 + ((hash >> 9) % 60)) % 360;
    let lightness = 45 + ((hash >> 17) % 16);
    (
        pm_design::color::oklch(lightness as f32 / 100., 0.11, first as f32),
        pm_design::color::oklch((lightness + 22) as f32 / 100., 0.08, second as f32),
    )
}

#[cfg(test)]
impl StoreWindow {
    /// Stands the page in a load that has run long, for a capture.
    pub(crate) fn wait_long_for_tests(&mut self) {
        self.waiting = Some(Waiting {
            kind: Skeleton::Catalogue,
            slow: true,
            _timer: Task::ready(()),
        });
    }
    pub(crate) fn catalog_state_for_tests(&self) -> &CatalogState {
        &self.catalog.state
    }
}
/// Where the storefront last seen is kept (the admitted listings as served).
fn shelves_file(profile: &std::path::Path) -> PathBuf {
    profile.join("caches").join("store-shelves.json")
}
/// Content-addressed disk cache path for an admitted Store icon URL.
fn icon_cache_file(profile: &std::path::Path, icon_url: &str) -> Option<PathBuf> {
    let name = icon_url.rsplit('/').next()?;
    let hash = name.strip_suffix(".png")?;
    (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| profile.join("caches").join("store-icons").join(name))
}
/// A cached Store icon, when its bytes pass the admission a fetched icon
/// passes. One cached before that admission existed is not decoded.
fn cached_icon(path: &std::path::Path) -> Option<Vec<u8>> {
    std::fs::read(path)
        .ok()
        .filter(|bytes| pm_services::store::admit_icon(bytes).is_ok())
}
/// Titled shelves of listings, dropping the redundant `new` shelf and empty shelves.
fn shelves_of<'a>(shelves: impl Iterator<Item = (&'a str, &'a str, &'a Vec<Value>)>) -> Vec<Shelf> {
    shelves
        .filter(|(id, _, _)| *id != "new")
        .map(|(id, title, items)| Shelf {
            id: id.to_owned(),
            title: title.to_owned(),
            listings: items.iter().filter_map(Listing::from_value).collect(),
        })
        .filter(|shelf| !shelf.listings.is_empty())
        .collect()
}
fn keep_shelves(profile: &std::path::Path, shelves: &[pm_services::store::Shelf]) {
    let kept: Vec<Value> = shelves
        .iter()
        .map(|shelf| json!({ "id": shelf.id, "title": shelf.title, "items": shelf.items }))
        .collect();
    let file = shelves_file(profile);
    let partial = file.with_extension("json.partial");
    let written = file
        .parent()
        .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        && serde_json::to_vec(&kept).is_ok_and(|bytes| std::fs::write(&partial, bytes).is_ok());
    if written {
        let _ = std::fs::rename(&partial, &file);
    }
}
/// The storefront last seen, if there is one worth drawing.
fn cached_shelves(profile: &std::path::Path) -> Option<Vec<Shelf>> {
    let file = shelves_file(profile);
    // The Store's own page limits keep it far below this.
    if std::fs::metadata(&file).ok()?.len() > 4 << 20 {
        return None;
    }
    let kept: Vec<Value> = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
    let shelves = shelves_of(kept.iter().filter_map(|shelf| {
        Some((
            shelf.get("id").and_then(Value::as_str).unwrap_or_default(),
            shelf.get("title")?.as_str()?,
            shelf.get("items")?.as_array()?,
        ))
    }));
    (!shelves.is_empty()).then_some(shelves)
}

#[cfg(test)]
mod final_polish_tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn a_cached_icon_beyond_the_pixel_bound_is_not_decoded() {
        let png = |edge: u32| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend([edge.to_be_bytes(), edge.to_be_bytes()].concat());
            bytes.extend([1, 0, 0, 0, 0]);
            bytes
        };
        let cache = tempfile::tempdir().unwrap();
        let (kept, refused) = (
            cache.path().join("kept.png"),
            cache.path().join("refused.png"),
        );
        std::fs::write(&kept, png(256)).unwrap();
        std::fs::write(&refused, png(16384)).unwrap();
        assert_eq!(cached_icon(&kept), Some(png(256)));
        assert_eq!(cached_icon(&refused), None);
        assert_eq!(cached_icon(&cache.path().join("absent.png")), None);
    }
    fn listing(repo: &str, name: &str, latest: Option<&str>) -> Listing {
        Listing::from_value(&json!({
            "repoId": repo, "owner": {"handle": "mara"}, "slug": "shot-notes", "name": name,
            "latest": latest.map(|id| json!({"id": id, "version": "1.0.2"})),
        }))
        .unwrap()
    }
    #[::core::prelude::v1::test]
    fn forked_from_names_the_original_not_its_slug() {
        let origin = pm_services::surfaces::store::ForkOrigin {
            repo_id: "orig".into(),
            release_id: "r1".into(),
            handle: "mara".into(),
            slug: "shot-notes".into(),
            version: "1.0.2".into(),
        };
        let known = [listing("orig", "Shot Notes", None)];
        assert_eq!(fork_origin_name(&origin, &known, "My Notes"), "Shot Notes");
        // Not seen here: the fork's own name, never the slug.
        assert_eq!(fork_origin_name(&origin, &[], "Shot Notes"), "Shot Notes");
    }
    #[::core::prelude::v1::test]
    fn an_owner_page_missing_its_live_version_is_a_failed_refresh() {
        let detail = |latest: Option<&str>, releases: Vec<Value>| {
            let mut value = serde_json::to_value(json!({
                "repoId": "r", "owner": {"handle": "mara"}, "slug": "shot-notes", "name": "Shot Notes",
                "latest": latest.map(|id| json!({"id": id, "version": "1.0.3"})),
            }))
            .unwrap();
            value["releases"] = json!(releases);
            Detail::from_value(&value).unwrap()
        };
        let release = json!({"id": "v3", "version": "1.0.3", "publishedAt": "2026-12-21T00:00:00Z"});
        assert!(owner_page::owner_page_incomplete(&detail(Some("v3"), vec![]), false));
        assert!(!owner_page::owner_page_incomplete(&detail(Some("v3"), vec![release]), true));
        // Every version withdrawn: "No live versions" is the truth.
        assert!(!owner_page::owner_page_incomplete(&detail(None, vec![]), false));
        // Just published, yet no version came back.
        assert!(owner_page::owner_page_incomplete(&detail(None, vec![]), true));
    }
}

#[cfg(test)]
mod redesign_tests {
    use super::*;

    /// Counts read as words: one install, never "1 installs".
    #[::core::prelude::v1::test]
    fn one_install_is_singular() {
        assert_eq!(installs_text(0), "0 installs");
        assert_eq!(installs_text(1), "1 install");
        assert_eq!(installs_text(1_200), "1.2k installs");
    }

    /// What an install asks for is said before it installs: full access
    /// by itself, the rest as what it will be able to do.
    #[::core::prelude::v1::test]
    fn the_install_alert_names_what_it_asks_for() {
        let asks = |p: &[&str]| p.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let (title, body, allow, default) =
            consent_words("Home Peek", &asks(&["network", "full-access"]), false);
        assert_eq!(title, "Give Home Peek full access?");
        assert!(body.contains("outside its sandbox"));
        assert_eq!(allow, "Allow and Install");
        assert!(!default, "Return never gives full access");
        let (title, body, allow, default) =
            consent_words("Soft Glow", &asks(&["network", "clipboard"]), false);
        assert_eq!(title, "Install Soft Glow?");
        assert_eq!(body, "It will be able to use the internet and use the clipboard.");
        assert_eq!(allow, "Install");
        assert!(default, "Return installs what stays in its sandbox");
        // An update that asks for full access asks again, as an update.
        let (title, _, allow, default) = consent_words("Home Peek", &asks(&["full-access"]), true);
        assert_eq!(title, "Give Home Peek full access?");
        assert_eq!(allow, "Allow and Update");
        assert!(!default);
    }

    /// A Store whose newer release was pulled can name an older latest: that
    /// is never offered as an update (installing it is refused anyway).
    #[::core::prelude::v1::test]
    fn only_a_newer_release_is_an_update() {
        assert!(is_update(("1.0.0", Some("a")), ("1.1.0", "b")));
        assert!(!is_update(("1.1.0", Some("b")), ("1.0.0", "a")));
        assert!(!is_update(("1.1.0", Some("b")), ("1.1.0", "b")));
        assert!(!is_update(("1.1.0", Some("b")), ("1.1.0", "c")));
        assert!(is_update(("1.10.0", None), ("1.11.0", "c")));
        assert!(!is_update(("1.10.0", None), ("1.9.0", "c")));
        // An install whose version this Mac can't read keeps the Store's word.
        assert!(is_update(("draft", Some("a")), ("1.0.0", "b")));
    }

    #[::core::prelude::v1::test]
    fn store_update_reports_only_new_permissions_and_hosts() {
        let installed = Installed {
            id: "demo".into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            size_bytes: 0,
            api: None,
            repo: None,
            release: None,
            update: None,
            update_facts: UpdateFacts::default(),
            permissions: Some(vec!["network".into()]),
            decided: Some(vec!["network".into()]),
            links: Some(vec!["https://already.example".into()]),
            category: "tools".into(),
            tagline: String::new(),
            broken: false,
            full_access_allowed: false,
            waiting: vec![],
            removed: false,
        };
        let value = json!({
            "repoId": "repo", "owner": {"handle": "maker"}, "slug": "demo",
            "releases": [{
                "id": "next", "version": "1.1.0", "notes": "Adds two connections.",
                "manifest": {"permissions": ["network", "clipboard"], "links": [
                    "https://already.example", "https://new.example"
                ]}
            }]
        });
        let detail = Detail::from_value(&value).unwrap();
        assert_eq!(
            installed.update_facts(&detail.releases[0]),
            UpdateFacts {
                notes: Some("Adds two connections.".into()),
                access: vec![
                    "use the clipboard".into(),
                    "open new.example in your browser".into()
                ],
                asks: vec!["clipboard".into()],
                shown: Some(vec!["network".into(), "clipboard".into()]),
            }
        );
        let pick = Installed {
            repo: Some("repo".into()),
            update: Some(("1.1.0".into(), "next".into())),
            update_facts: installed.update_facts(&detail.releases[0]),
            ..installed.clone()
        }
        .pick()
        .unwrap();
        assert_eq!(pick.approved, ["clipboard"]);
        assert_eq!(pick.declared, Some(vec!["network".into(), "clipboard".into()]));
    }

    /// Final review 2: an update's delta is this Mac's record of the
    /// person's decisions, not the folder's manifest: a permission an edit
    /// or Restore put in the manifest was never decided, so it is asked.
    /// Full access asks with every release that wants it: such an update
    /// is never one Update All takes.
    #[::core::prelude::v1::test]
    fn an_update_asks_by_decisions_not_the_folder_and_full_access_every_release() {
        let installed = Installed {
            id: "demo".into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            size_bytes: 0,
            api: None,
            repo: Some("repo".into()),
            release: Some("one".into()),
            update: None,
            update_facts: UpdateFacts::default(),
            permissions: Some(vec!["clipboard".into(), "full-access".into()]),
            decided: Some(vec![]),
            links: None,
            category: "tools".into(),
            tagline: String::new(),
            broken: false,
            full_access_allowed: true,
            waiting: vec![],
            removed: false,
        };
        let detail = Detail::from_value(&json!({
            "repoId": "repo", "owner": {"handle": "maker"}, "slug": "demo",
            "releases": [{"id": "next", "version": "1.1.0",
                "manifest": {"permissions": ["clipboard", "full-access"]}}]
        }))
        .unwrap();
        let facts = installed.update_facts(&detail.releases[0]);
        assert_eq!(facts.asks, ["clipboard", "full-access"]);
        assert!(!facts.plain(), "Update All never takes it");
        let unknown = Installed { decided: None, ..installed };
        assert!(!unknown.update_facts(&detail.releases[0]).plain());
    }

    #[::core::prelude::v1::test]
    fn store_catalog_counts_only_the_listed_kind() {
        let mut listing = Listing::from_value(&json!({
            "repoId": "one", "slug": "demo", "owner": {"handle": "maker"}, "category": "panels",
        }))
        .unwrap();
        let mut other = listing.clone();
        listing.repo_id = "two".into();
        other.category = "other".into();
        assert_eq!(kind_counts(&[listing, other]), [0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(short_count(2_400), "2.4k");
        assert_eq!(short_count(1_000), "1k");
    }

    #[::core::prelude::v1::test]
    fn store_source_folders_list_folders_then_files() {
        let paths: Vec<String> = [
            "src/b.ts",
            "README.md",
            "src/a/x.glsl",
            "index.ts",
            "Assets/i.png",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            folder_entries(&paths, ""),
            [
                ("Assets", None),
                ("src", None),
                ("index.ts", Some(3)),
                ("README.md", Some(1))
            ]
        );
        assert_eq!(
            folder_entries(&paths, "src"),
            [("a", None), ("b.ts", Some(0))]
        );
        assert_eq!(folder_entries(&paths, "src/a"), [("x.glsl", Some(2))]);
        assert!(folder_entries(&paths, "sr").is_empty());
    }
}

#[cfg(test)]
impl StoreWindow {
    pub(crate) fn store_capture_account(&mut self) {
        self.capture_account = Some("@fixture");
    }
    /// Signed in with a public picture.
    pub(crate) fn store_capture_avatar(&mut self, url: String) {
        self.capture_avatar = Some(url);
    }

    pub(crate) fn store_capture_publish(&mut self, failed: bool, progress: bool) {
        self.page = Page::MadeByYou;
        self.transitions.set_agent_sidebar(false, true);
        self.publishing = Some(PublishPage::fixture(&self.services.profile, failed, progress));
    }

    /// Whether the open listing's files are here, asked for or not.
    pub(crate) fn source_ready(&self) -> bool {
        self.source_release.is_some() && self.source_fetching.is_none()
    }
    /// The release whose files are held.
    pub(crate) fn source_held(&self) -> Option<String> {
        self.source_release.as_ref().map(|(id, _)| id.clone())
    }
    /// `release`'s files are on their way.
    pub(crate) fn source_asked(&mut self, release: &str) {
        self.source_fetching = Some(release.to_owned());
    }
    /// They came, as a listing with none.
    pub(crate) fn source_answered(&mut self, release: &str, cx: &mut Context<Self>) {
        let files = Ok(Arc::new(SourceFiles::new()));
        self.receive(Reply::SourceRelease(release.to_owned(), files), cx);
    }

    /// The failed checks with their findings open.
    pub(crate) fn store_capture_issues(&mut self) {
        if let Some(page) = &mut self.publishing {
            page.expand_issues(true);
        }
    }

    /// The publish fixture's code loads more code at `places` at run time.
    pub(crate) fn store_capture_dynamic_imports(&mut self, places: &[&str]) {
        let prepared = self.publishing.as_mut().and_then(|p| p.prepared.as_mut());
        if let Some(prepared) = prepared.and_then(std::sync::Arc::get_mut) {
            prepared.plan.dynamic_imports = places.iter().map(|p| (*p).to_owned()).collect();
        }
    }

    pub(crate) fn store_capture_publish_agent(
        &mut self,
        view: Entity<crate::v4_view::SurfaceView>,
        cx: &mut Context<Self>,
    ) -> String {
        self.store_capture_publish(true, false);
        self.open_publish_agent(cx);
        self.transitions.set_agent_sidebar(true, true);
        let prompt = self
            .publishing
            .as_ref()
            .and_then(|p| p.agent_prompt.clone())
            .unwrap_or_default();
        if let Some(page) = &mut self.publishing {
            page.test_agent_view = Some(view);
        }
        cx.notify();
        prompt
    }

    pub(crate) fn store_publish_agent_open(&self) -> bool {
        self.publishing.as_ref().is_some_and(|p| p.agent_open)
    }

    pub(crate) fn store_publish_agent_prompt(&self) -> Option<&str> {
        self.publishing
            .as_ref()
            .and_then(|p| p.agent_prompt.as_deref())
    }

    /// The listing's page showing a release's files with one (path, text)
    /// open.
    pub(crate) fn store_capture_source(
        &mut self,
        paths: Vec<String>,
        (path, text): (String, String),
    ) {
        self.source_paths = Some(Load::Ready(paths));
        let code = Code::new(&path, &text);
        self.source_file = Some((path, Load::Ready(code)));
    }

    pub(crate) fn store_capture_owner(&mut self, listing: Listing, cx: &mut Context<Self>) {
        self.page = Page::MadeByYou;
        self.just_published = Some(listing.coordinate());
        self.open_detail(listing, cx);
    }
}

/// Whether the Store's latest release is an update to the installed one:
/// another release, and newer (a pulled release can leave an older latest).
/// An installed version this Mac can't read keeps the Store's word.
fn is_update(installed: (&str, Option<&str>), latest: (&str, &str)) -> bool {
    installed.1 != Some(latest.1)
        && (store_install::release_version(installed.0).is_none()
            || store_install::newer(latest.0, installed.0))
}

/// The detail page's action title: the Store says Get for a first install.
fn action_title(action: DetailAction) -> &'static str {
    if action == DetailAction::Install {
        "Get"
    } else {
        action.label()
    }
}

/// The widest a listing's page grows; wider windows centre it.
const DETAIL_WIDTH: f32 = 960.;
/// What stands over a page's list: the toolbar, the header and the title.
const PAGE_CHROME: f32 = 220.;
/// A table row's symbol, and the larger one in a card's head.
const ROW_SYMBOL: f32 = 16.;
/// The file tree beside the source, and the source's line.
const TREE_WIDTH: f32 = 224.;
const CODE_LINE: f32 = 19.;
const HEAD_SYMBOL: f32 = 20.;
