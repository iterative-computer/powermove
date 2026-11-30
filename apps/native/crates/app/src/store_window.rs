//! Window ▸ Store (S075–S078): browse the storefront and its seven kinds,
//! search, read an extension's page with its versions and what it uses, and
//! install, update or uninstall. Library lists what the Store installed on
//! this Mac and which of those have updates (the shipped app's "Needs
//! attention"). Every request runs on a worker; installs go through the same
//! verified path the palette used, so a Store extension runs contained as
//! before, and every window rescans when one lands.
use crate::store_motion::{Skeleton, StoreMotion};
use gpui::{prelude::*, *};
use pm_compat_runner::{StoreAuthority, discovery, store_install};
use pm_design::Text;
use pm_design::Tokens;
use pm_services::surfaces::publishing::{Draft, Problem};
use pm_services::{
    ServiceErrorCode,
    store::{InstalledRelease, StoreClient, StoreTransport},
    surfaces::store::{
        Catalog, CatalogQuery, CatalogState, Detail, DetailAction, Health, ItemFacts, ItemGroup,
        KINDS, Listing, detail_action, format_size, includes_text, kind_label, permission_lines,
        relative_date, requires_text,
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
                Arc::new(move || {
                    crate::cloud::Http::new(
                        store_install::origin(),
                        Box::new(crate::cloud::Keychain::for_app(&profile)),
                        profile.clone(),
                    )
                })
            },
            profile,
            source: store_install::source().ok().flatten().map(Arc::new),
        }
    }
}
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
            Self::MadeByYou => "Publish an extension",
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
    pub repo: Option<String>,
    pub release: Option<String>,
    /// (version, release id) of a newer release the Store has.
    pub update: Option<(String, String)>,
    update_facts: UpdateFacts,
    permissions: Option<Vec<String>>,
    links: Option<Vec<String>>,
    category: String,
    tagline: String,
    broken: bool,
    /// The Store no longer lists it.
    pub removed: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UpdateFacts {
    notes: Option<String>,
    access: Vec<String>,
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
        let (Some(before), Some(after)) = (&self.permissions, &release.permissions) else {
            return facts;
        };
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
            let sentence = match permission.as_str() {
                "full-access" => "use full access to Powermove".to_owned(),
                "project:write" => "edit your project".to_owned(),
                "assets" => "import files".to_owned(),
                "network" => "use the internet".to_owned(),
                "clipboard" => "use the clipboard".to_owned(),
                _ => format!("use the {permission} permission"),
            };
            facts.access.push(sentence);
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
}
/// An extension made on this Mac (no Store marker): it can be published.
#[derive(Clone, Debug, PartialEq)]
pub struct Yours {
    pub id: String,
    pub name: String,
    pub version: String,
    pub size_bytes: u64,
    /// The version this Mac last published.
    pub published: Option<String>,
    /// The Store coordinate (`handle/slug`) this Mac last published to.
    pub coordinate: Option<String>,
    /// Why its manifest can't be loaded (PM-505): the card says so instead of
    /// looking like a healthy extension.
    pub broken: Option<String>,
}
enum Reply {
    Shelves(u64, Result<Vec<Shelf>, String>),
    Catalog(pm_services::surfaces::store::SearchReply),
    Detail(u64, Box<Result<Detail, String>>),
    SourcePaths(u64, Result<Vec<String>, String>),
    SourceFile(u64, String, Result<String, String>),
    /// What is installed, what was made here, a note, and whether the Store
    /// was asked about updates (the first, local reply was not).
    /// From load `u64` (an older load's late answer is dropped).
    Library(u64, Vec<Installed>, Vec<Yours>, Option<String>, bool),
    Prepared(Box<Result<crate::publish::Prepared, String>>),
    Frozen(
        Box<(
            crate::publish::Prepared,
            Result<crate::publish::Frozen, String>,
        )>,
    ),
    IconUpdated(Result<String, String>),
    IconLoaded(String, Option<Arc<Image>>),
    Done(String),
}

pub struct StoreWindow {
    pub(crate) slot_owner: Option<WeakEntity<crate::session::Controller>>,
    motion: Motion<u64>,
    transitions: StoreMotion,
    scroll: ScrollHandle,
    listing_scroll: Point<Pixels>,
    extensions_scroll: Point<Pixels>,
    kind_filter: Option<usize>,
    sort: Sort,
    all_listings: Vec<Listing>,
    sort_anchor: Rc<RefCell<Option<Bounds<Pixels>>>>,
    show_versions: bool,
    source_paths: Option<Load<Vec<String>>>,
    source_file: Option<(String, Load<String>)>,
    source_generation: u64,
    frame_kit: Option<Kit>,
    services: Services,
    tokens: Tokens,
    pub page: Page,
    pub query: String,
    search: Option<Entity<NativeControl>>,
    pub focus: FocusHandle,
    pub shelves: Load<Vec<Shelf>>,
    catalog: Catalog,
    pub detail: Option<(Listing, Load<Detail>)>,
    pub library: Load<Vec<Installed>>,
    /// Extensions made on this Mac (Library › Yours).
    pub yours: Vec<Yours>,
    /// The publish being prepared or confirmed, and the sheet asking for it.
    publishing: Option<(crate::publish::Prepared, Option<crate::sheets::OpenSheet>)>,
    owner: Option<objc2::rc::Retained<objc2_app_kit::NSWindow>>,
    /// The extension or repository an install, update or uninstall is running for.
    pub busy: Option<String>,
    pub message: Option<String>,
    /// Shown as a page of the editor window, under its toolbar: the sidebar
    /// keeps no room for window buttons.
    pub embedded: bool,
    generation: u64,
    /// The storefront's own requests: a page opened meanwhile keeps it.
    shelves_generation: u64,
    /// The Library's own loads: a later load's answer wins.
    library_generation: u64,
    checking_updates: bool,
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
            motion: Motion::default(),
            transitions: StoreMotion::default(),
            scroll: ScrollHandle::new(),
            listing_scroll: Point::default(),
            extensions_scroll: Point::default(),
            kind_filter: None,
            sort: Sort::MostInstalled,
            all_listings: Vec::new(),
            sort_anchor: Default::default(),
            show_versions: false,
            source_paths: None,
            source_file: None,
            source_generation: 0,
            frame_kit: None,
            services,
            tokens,
            page: Page::Extensions,
            query: String::new(),
            search: None,
            focus: cx.focus_handle(),
            shelves,
            catalog: Catalog::default(),
            detail: None,
            library: Load::Loading,
            yours: Vec::new(),
            publishing: None,
            owner: None,
            slot_owner: None,
            busy: None,
            message: None,
            embedded: false,
            generation: 0,
            shelves_generation: 0,
            library_generation: 0,
            checking_updates: false,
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
            NativeControl::header_search(
                "Search extensions",
                "store-search",
                &self.query,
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
        self.owner = crate::platform::ns_window(window);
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
                    let cached = cache
                        .as_ref()
                        .and_then(|path| std::fs::read(path).ok())
                        .filter(|bytes| !bytes.is_empty());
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
                    let image = bytes.map(|b| Arc::new(Image::from_bytes(image_format(&b), b)));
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
    pub(crate) fn show_made_library(&mut self, cx: &mut Context<Self>) {
        self.set_page(Page::MadeByYou, cx);
        self.load_library();
    }

    /// What the Store installed here, then which of those it has updates for.
    fn load_library(&mut self) {
        self.checking_updates = true;
        self.library_generation += 1;
        let generation = self.library_generation;
        let profile = self.services.profile.clone();
        let tx = self.tx.clone();
        self.run(move |client| {
            let mut installed = scan(&profile);
            // What is on this Mac shows at once; updates fill in.
            let _ = tx.send_blocking(Reply::Library(
                generation,
                installed.clone(),
                yours(&profile),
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
                .and_then(|c| c.versions(&releases));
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
                            .filter(|l| item.release.as_deref() != Some(l.release_id.as_str()))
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
            Reply::Library(generation, installed, yours(&profile), note, true)
        });
    }
    pub fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == Page::Extensions {
            self.extensions_scroll = if self.detail.is_some() {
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
        self.page = page;
        self.detail = None;
        self.message = None;
        cx.notify();
    }
    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.query == text {
            return;
        }
        if self.page != Page::Extensions || self.detail.is_some() {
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
        self.show_versions = false;
        self.source_paths = None;
        self.source_file = None;
        self.source_generation += 1;
        if self.detail.is_none() {
            self.listing_scroll = self.scroll.offset();
        }
        self.scroll.set_offset(Point::default());
        self.transitions
            .navigate(1., self.tokens.accessibility.reduce_motion);
        self.generation += 1;
        let generation = self.generation;
        let (handle, slug) = (listing.handle.clone(), listing.slug.clone());
        self.detail = Some((listing, Load::Loading));
        self.message = None;
        self.run(move |client| {
            let detail = client
                .and_then(|mut c| c.detail(&handle, &slug))
                .map_err(|error| error.to_string())
                .and_then(|value| Detail::from_value(&value).ok_or_else(|| GENERIC.to_owned()));
            Reply::Detail(generation, Box::new(detail))
        });
        cx.notify();
    }
    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.detail.take().is_some() {
            self.transitions
                .navigate(-1., self.tokens.accessibility.reduce_motion);
            self.scroll.set_offset(self.listing_scroll);
            self.message = None;
            cx.notify();
        }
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
    /// A Store install on this Mac sharing this listing's extension id (`slug`).
    fn installed_same_id(&self, listing: &Listing) -> Option<&Installed> {
        let Load::Ready(items) = &self.library else {
            return None;
        };
        items.iter().find(|i| i.id == listing.slug)
    }
    /// A local extension on this Mac (outside the Store) matching this listing's
    /// extension id or published coordinate.
    fn local_installed(&self, listing: &Listing) -> Option<&Yours> {
        let coordinate = format!("{}/{}", listing.handle, listing.slug);
        self.yours
            .iter()
            .find(|y| y.id == listing.slug || y.coordinate.as_deref() == Some(coordinate.as_str()))
    }
    /// Whether this listing (or an extension sharing its id) is already
    /// installed on this Mac, from the Store or locally.
    fn already_installed(&self, listing: &Listing) -> bool {
        self.installed(listing).is_some()
            || self.installed_same_id(listing).is_some()
            || self.local_installed(listing).is_some()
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
                health: Health::Ready,
                enabled: self.running(&i.id),
                fork: false,
                published_repo: None,
                update: i.update.is_some(),
                update_modified: false,
                removed: i.removed,
                publish: None,
            })
            .or_else(|| {
                (self.installed_same_id(listing).is_some()
                    || self.local_installed(listing).is_some())
                .then(|| ItemFacts {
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
            Some(listing.repo_id),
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
            if self.yours.iter().any(|y| y.id == pick.extension) {
                self.message = Some(
                    "This extension is already installed locally. Delete it in Settings › Extensions before installing from the Store.".into(),
                );
                cx.notify();
                return;
            }
            if matches!(
                &self.library,
                Load::Ready(items) if items.iter().any(|i| i.id == pick.extension)
            ) {
                self.message = Some(format!("{} is already installed.", pick.name));
                cx.notify();
                return;
            }
        }
        self.busy = Some(pick.repo.clone());
        self.message = None;
        let (kernel, profile) = (self.services.kernel.clone(), self.services.profile.clone());
        self.run(move |_| {
            Reply::Done(
                install_pick(&source, kernel.as_ref(), &profile, &pick, updating)
                    .map(|()| {
                        if updating {
                            format!("{} is updated.", pick.name)
                        } else {
                            format!("{} is installed.", pick.name)
                        }
                    })
                    .unwrap_or_else(|error| error),
            )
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
        let Some(ns_window) = crate::platform::ns_window(window) else {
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
                    if let Some(repo) = &repo {
                        // Named only if this app installed it from the Store.
                        pm_telemetry::store_removed(&id);
                        crate::cloud::remember_install(&profile, repo, None);
                    }
                    Reply::Done(format!("{name} is uninstalled."))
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
            _ => None,
        };
        if let Some(error) = failure {
            crate::error_log::shared(cx)
                .borrow_mut()
                .push("Store", error);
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
                        .push("Store", &error.to_string());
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
                let mut detail_icon = None;
                if let Some((_, load)) = &mut self.detail {
                    *load = match *result {
                        Ok(detail) => {
                            detail_icon = detail.listing.icon_url.clone();
                            Load::Ready(detail)
                        }
                        Err(error) => Load::Failed(error),
                    };
                }
                if let Some(url) = detail_icon {
                    self.ensure_icons([url]);
                }
            }
            Reply::SourcePaths(generation, result) if generation == self.source_generation => {
                self.source_paths = Some(result.map_or_else(Load::Failed, Load::Ready));
            }
            Reply::SourceFile(generation, path, result) if generation == self.source_generation => {
                self.source_file = Some((path, result.map_or_else(Load::Failed, Load::Ready)));
            }
            Reply::Library(generation, mut items, yours, note, checked)
                if generation == self.library_generation =>
            {
                // A local listing keeps what the Store last said about each
                // install, until it is asked again.
                if !checked && let Load::Ready(known) = &self.library {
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
                }
                self.library = Load::Ready(items);
                self.yours = yours;
                if note.is_some() && matches!(self.page, Page::Installed | Page::Updates) {
                    self.message = note;
                }
            }
            Reply::Prepared(result) => {
                self.busy = None;
                match *result {
                    Ok(prepared) => match crate::publish::plan_problem(&prepared.plan) {
                        Some(problem) => self.message = Some(problem),
                        None => {
                            let mut draft = Draft::for_plan(&prepared.plan);
                            if prepared.plan.first_publish {
                                draft.icon_png = crate::publish::default_icon_png(&prepared);
                            }
                            self.publishing = Some((prepared, None));
                            self.publish_sheet(draft, None, cx);
                        }
                    },
                    Err(message) => self.message = Some(message),
                }
            }
            Reply::Frozen(boxed) => match *boxed {
                (prepared, Ok(frozen)) => {
                    self.publishing = Some((prepared, None));
                    self.confirm_publish(frozen, cx)
                }
                (_, Err(message)) => {
                    self.busy = None;
                    self.publishing = None;
                    self.message = Some(message);
                }
            },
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
                if self.busy.take().is_some() {
                    self.load_library();
                }
            }
            _ => {}
        }
        cx.notify();
    }
    /// The kind or search page's rows once its request answered.
    #[cfg(test)]
    pub fn rows_for_tests(&self) -> Vec<String> {
        if self.catalog.state != CatalogState::Ready {
            return vec!["(loading)".into()];
        }
        self.catalog_items().into_iter().map(|l| l.slug).collect()
    }
    /// Library › Yours › Publish…: the account and the folder are checked on
    /// a worker, then the publish sheet asks for the version and listing.
    pub fn publish(&mut self, id: String, window: &Window, cx: &mut Context<Self>) {
        self.owner = crate::platform::ns_window(window);
        self.publish_from_owner(id, cx);
    }
    /// Publish… for `id`, its sheet on the window the Store is in.
    fn publish_from_owner(&mut self, id: String, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.publishing.is_some() {
            return;
        }
        self.busy = Some(id.clone());
        self.message = None;
        let (account, profile) = (self.services.account.clone(), self.services.profile.clone());
        let healthy = crate::publish::healthy(self.services.kernel.as_ref(), &id);
        self.run(move |_| {
            let mut http = account();
            Reply::Prepared(Box::new(crate::publish::prepare(
                &mut http, &profile, &id, healthy,
            )))
        });
        cx.notify();
    }
    fn publish_sheet(&mut self, draft: Draft, problem: Option<String>, cx: &mut Context<Self>) {
        use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
        let (Some(owner), Some((prepared, sheet))) = (self.owner.clone(), self.publishing.as_mut())
        else {
            return;
        };
        if let Some(old) = sheet.take() {
            old.close();
        }
        let plan = &prepared.plan;
        let text = |id: &str, label: &str, value: &str| {
            Field::new(id, label, NativePiece::TextField, vec![value.into()])
        };
        let popup = |id: &str, label: &str, options: &[(&str, &str)], value: &str| Field {
            selected: options.iter().position(|(v, _)| *v == value).unwrap_or(0),
            ..Field::new(
                id,
                label,
                NativePiece::PopUpButton,
                options.iter().map(|(_, l)| (*l).into()).collect(),
            )
        };
        let mut fields = vec![
            text("version", "Version", &draft.version),
            text("notes", "Release Notes", &draft.notes),
        ];
        if plan.first_publish {
            fields.push(text("name", "Name", &draft.name));
            fields.push(text("tagline", "Tagline", &draft.tagline));
            fields.push(popup("category", "Kind", &CATEGORIES, &draft.category));
            fields.push(popup(
                "visibility",
                "Visibility",
                &VISIBILITY,
                &draft.visibility,
            ));
        }
        let mut surface = Surface::sheet(
            DialogId("publish".into()),
            WindowId("store".into()),
            &if plan.first_publish {
                format!("Publish {}", plan.coordinate)
            } else {
                format!("Publish an Update to {}", plan.coordinate)
            },
            fields,
            "Publish…",
        );
        surface.line = Some(match &plan.last_version {
            Some(last) => {
                format!("The Store has {last}. People who installed it are offered this version.")
            }
            None => "It appears on the Store under your handle. Everyone can install it.".into(),
        });
        surface.buttons = vec![Button::cancel(false), Button::action("Publish…")];
        surface.warning = problem;
        let open = crate::sheets::OpenSheet::present(
            crate::sheets::from_surface(&surface, &self.tokens),
            &owner,
            Some("version"),
        );
        let actions = open.actions.clone();
        *sheet = Some(open);
        cx.spawn(async move |this, cx| {
            // Buttons only; a field also sends its id when editing ends.
            while let Ok(action) = actions.recv().await {
                if action == "apply" || action == "cancel" {
                    let _ = this.update(cx, |v, cx| v.publish_action(&action, cx));
                }
            }
        })
        .detach();
    }
    fn publish_action(&mut self, action: &str, cx: &mut Context<Self>) {
        let Some((prepared, Some(sheet))) = self.publishing.as_mut() else {
            return;
        };
        if action == "cancel" {
            sheet.close();
            self.publishing = None;
            cx.notify();
            return;
        }
        let plan = &prepared.plan;
        let mut draft = Draft::for_plan(plan);
        draft.version = sheet.text("version");
        draft.notes = sheet.text("notes");
        if plan.first_publish {
            draft.name = sheet.text("name");
            draft.tagline = sheet.text("tagline");
            draft.category = CATEGORIES[sheet
                .popup("category")
                .unwrap_or(0)
                .min(CATEGORIES.len() - 1)]
            .0
            .into();
            draft.visibility = VISIBILITY[sheet.popup("visibility").unwrap_or(0).min(1)]
                .0
                .into();
            draft.icon_png = crate::publish::default_icon_png(prepared);
        }
        crate::publish::draft_reasons(prepared, &mut draft);
        match draft.form(plan) {
            Err(problems) => {
                let text = problem_text(&problems[0], plan);
                self.publish_sheet(draft, Some(text), cx);
            }
            Ok(form) => {
                sheet.close();
                let (Some((prepared, _)), now) = (self.publishing.take(), now_seconds()) else {
                    return;
                };
                self.busy = Some(prepared.plan.local_id.clone());
                self.run(move |_| {
                    let frozen = crate::publish::freeze(&prepared, &form, now);
                    Reply::Frozen(Box::new((prepared, frozen)))
                });
            }
        }
        cx.notify();
    }
    /// v1's confirmation names the frozen snapshot; Publish uploads exactly it.
    fn confirm_publish(&mut self, frozen: crate::publish::Frozen, cx: &mut Context<Self>) {
        use crate::alert::{Alert, Button};
        let Some(owner) = self.owner.clone() else {
            return;
        };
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
            let _ = this.update(cx, |v, cx| v.upload(publish.then_some(frozen), cx));
        })
        .detach();
    }
    /// The confirmed upload (or its cancellation).
    pub fn upload(&mut self, frozen: Option<crate::publish::Frozen>, cx: &mut Context<Self>) {
        let Some((prepared, _)) = self.publishing.take() else {
            return;
        };
        let Some(frozen) = frozen else {
            self.busy = None;
            cx.notify();
            return;
        };
        let (account, profile) = (self.services.account.clone(), self.services.profile.clone());
        self.run(move |_| {
            let mut http = account();
            Reply::Done(
                crate::publish::upload(&mut http, &profile, &prepared, frozen)
                    .unwrap_or_else(|message| message),
            )
        });
        cx.notify();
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
        let Some(owner) = crate::platform::ns_window(window) else {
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
        if matches!(event.keystroke.key.as_str(), "f" | "k") && event.keystroke.modifiers.platform {
            if let Some(field) = &self.search {
                field.read(cx).focus();
            }
            return;
        }
        if event.keystroke.key == "escape" {
            if self.detail.is_none() && self.embedded {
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
const VISIBILITY: [(&str, &str); 2] = [("public", "Public"), ("unlisted", "Unlisted")];
fn install_pick(
    source: &store_install::Source,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    pick: &Pick,
    updating: bool,
) -> Result<(), String> {
    store_install::install_from(
        source,
        kernel,
        profile,
        "native",
        &store_install::Request {
            release: &pick.release,
            repo: &pick.repo,
            extension: &pick.extension,
            version: &pick.version,
        },
    )
    .map_err(refusal)?;
    pm_compat_runner::host::rescan_all();
    pm_telemetry::store_installed(&pick.extension, !updating);
    crate::cloud::remember_install(profile, &pick.repo, Some(&pick.release));
    Ok(())
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
/// An install or uninstall failure as the sentence the Store gave for it.
fn refusal(error: pm_runtime_v8::Error) -> String {
    match error {
        pm_runtime_v8::Error::Host(message) => message,
        _ => "Powermove couldn’t change this extension. Try again.".into(),
    }
}
/// A publish form's first problem, as one sentence.
fn problem_text(
    problem: &pm_services::surfaces::publishing::FieldProblem,
    plan: &pm_services::surfaces::publishing::Plan,
) -> String {
    match problem.problem {
        Problem::VersionRequired => "Enter a version, such as 1.0.0.".into(),
        Problem::VersionInvalid => "Use a version like 1.2.3.".into(),
        Problem::VersionNotHigher => format!(
            "Use a version higher than {}.",
            plan.last_version.as_deref().unwrap_or("the last one")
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

const GENERIC: &str = "Something went wrong. Try again.";
const SIGNING: &str = "Installing from the Store isn't available in this build.";
/// A failed read, as one sentence for the person who asked (v1.2.0 `actionErrorText`).
fn load_error(error: pm_services::ServiceError) -> String {
    match error.code {
        ServiceErrorCode::Offline => "Can’t reach the Store. Check your connection and try again.",
        ServiceErrorCode::NotFound => "This extension isn’t on the Store.",
        _ => GENERIC,
    }
    .into()
}
/// The card summarizes the first issue. Details shows the full diagnostics.
pub(crate) fn broken_status(why: &str) -> &'static str {
    let first = why.lines().next().unwrap_or_default();
    if first.starts_with(r#"invalid "name""#) || first.starts_with(r#"invalid "displayName""#) {
        "Name is missing or invalid. Open Details."
    } else if first.starts_with(r#"invalid "version""#) {
        "Version is missing or invalid. Open Details."
    } else if first.starts_with(r#"invalid "author""#) {
        "Author is invalid. Open Details."
    } else {
        "This extension needs a fix. Open Details."
    }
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
    discovery::scan(&[profile.join("extensions")])
        .into_iter()
        .filter(|found| found.store.is_none())
        .map(|found| {
            let manifest = found.manifest.as_ref().ok();
            let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
            let size_bytes = directory_size(&found.directory);
            Yours {
                name: text(manifest.and_then(|m| m.get("name"))).unwrap_or(found.id.clone()),
                version: text(manifest.and_then(|m| m.get("version"))).unwrap_or_default(),
                size_bytes,
                published: text(provenance[&found.id]["published"].get("version")),
                coordinate: text(provenance[&found.id]["published"].get("coordinate")),
                broken: found.manifest.as_ref().err().cloned(),
                id: found.id,
            }
        })
        .collect()
}
/// The Store installs in this profile's extensions folder.
pub fn scan(profile: &std::path::Path) -> Vec<Installed> {
    discovery::scan(&[profile.join("extensions")])
        .into_iter()
        .filter_map(|found| {
            let marker = found.store.clone()?;
            let manifest = found.manifest.as_ref().ok();
            let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
            let size_bytes = directory_size(&found.directory);
            Some(Installed {
                name: text(manifest.and_then(|m| m.get("name"))).unwrap_or(found.id.clone()),
                version: text(manifest.and_then(|m| m.get("version"))).unwrap_or_default(),
                size_bytes,
                repo: text(marker.get("repoId")),
                release: text(marker.get("releaseId")),
                id: found.id,
                update: None,
                update_facts: UpdateFacts::default(),
                permissions: manifest.map(|m| manifest_strings(m, "permissions")),
                links: manifest.map(|m| manifest_strings(m, "links")),
                category: manifest
                    .map(crate::publish::category)
                    .unwrap_or_default()
                    .into(),
                tagline: text(manifest.and_then(|m| m.get("description"))).unwrap_or_default(),
                broken: manifest.is_none(),
                removed: false,
            })
        })
        .collect()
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
    ) -> Stateful<Div> {
        let id: SharedString = id.into();
        self.kit()
            .button(
                id.clone(),
                label.to_owned(),
                if primary {
                    Button::Primary
                } else {
                    Button::Neutral
                },
                None,
                None,
            )
            .debug_selector(move || id.to_string())
            .when(!enabled, |d| self.kit().disabled(d))
    }
    fn skeleton_block(&self, block: Div, corner: f32) -> Div {
        let t = &self.tokens;
        let base = ink(t.colors.text, t.translucency.hover);
        block
            .relative()
            .overflow_hidden()
            .corner(t, corner)
            .bg(base)
            .when(!t.accessibility.reduce_motion, |block| {
                block.child(
                    div()
                        .absolute()
                        .left(relative(self.transitions.phase() * 1.8 - 0.8))
                        .w(relative(0.8))
                        .h_full()
                        .bg(linear_gradient(
                            90.,
                            linear_color_stop(base.opacity(0.), 0.),
                            linear_color_stop(base.opacity(0.7), 1.),
                        )),
                )
            })
    }

    fn skeleton(&self, kind: Skeleton, window: &Window) -> Div {
        let t = &self.tokens;
        let bar = |width: f32, height| {
            self.skeleton_block(div().w(relative(width)).h(px(height)), t.radius.sm)
        };
        let heading = || bar(0.24, 16.).my(px(t.space.md));
        let mut body = div().w_full().flex().flex_col().gap(px(t.space.md));
        if kind == Skeleton::Detail {
            let (width, across) = self.card_width(window);
            let column = width * across as f32 + t.space.md * (across - 1) as f32;
            let preview_height = (column - t.space.md).max(0.) * 9. / 32.;
            return body
                .child(bar(0.22, 16.))
                .child(bar(0.9, 10.))
                .child(bar(0.72, 10.))
                .child(
                    div()
                        .flex()
                        .gap(px(t.space.md))
                        .pt(px(t.space.md))
                        .children((0..2).map(|_| {
                            self.skeleton_block(div().flex_1().h(px(preview_height)), t.radius.lg)
                        })),
                );
        }

        if kind == Skeleton::Catalogue {
            return body.children((0..4).map(|_| {
                let width = self.row_preview_width();
                div()
                    .flex()
                    .items_center()
                    .p(px(t.space.sm))
                    .gap(px(t.space.lg))
                    .child(
                        self.skeleton_block(
                            div().w(px(width)).h(px(width * 9. / 16.)),
                            t.radius.lg,
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.md))
                            .child(bar(0.36, t.text(Text::Label).size))
                            .child(bar(0.62, t.text(Text::Caption).size)),
                    )
            }));
        }
        let (width, across) = self.card_width(window);
        let card = || {
            div()
                .flex()
                .items_center()
                .flex_none()
                .w(px(width))
                .h(px(CARD_HEIGHT))
                .p(px(CARD_PAD))
                .gap(px(t.space.lg))
                .corner(t, t.radius.lg)
                .bg(rgb(t.colors.panel))
                .child(self.skeleton_block(div().size(px(TILE)), t.radius.md))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.sm))
                        .child(bar(0.42, 12.))
                        .child(bar(0.77, 10.)),
                )
        };
        let rows = |count| {
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.md))
                .children((0..count).map(|_| {
                    div()
                        .flex()
                        .gap(px(t.space.md))
                        .children((0..across).map(|_| card()))
                }))
        };
        if kind != Skeleton::Catalogue {
            body = body.child(heading());
        }
        body = body.child(rows(2));
        if kind != Skeleton::Catalogue {
            body = body.child(heading().mt(px(t.space.lg))).child(rows(1));
        }
        body
    }

    fn settling(
        &self,
        kind: Skeleton,
        loading: bool,
        content: impl IntoElement,
        window: &Window,
    ) -> Div {
        let placeholder = || self.skeleton(kind, window);
        if loading {
            return div().child(
                div()
                    .id("store-loading")
                    .debug_selector(|| "store-skeleton".into())
                    .role(Role::Status)
                    .aria_label("Loading extensions")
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
    fn load_failed(&self, cx: &mut Context<Self>) -> Div {
        self.kit()
            .empty_state(
                "wifi.exclamationmark",
                "Can’t Reach the Store",
                "Check your internet connection and try again.",
            )
            .child(
                self.kit()
                    .button("store-retry", "Try Again", Button::Neutral, None, None)
                    .debug_selector(|| "store-retry".into())
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some((listing, _)) = v.detail.clone() {
                            v.open_detail(listing, cx);
                        } else if v.page == Page::Extensions {
                            v.load_shelves();
                            v.load_catalog();
                        } else {
                            v.load_library();
                        }
                        cx.notify();
                    })),
            )
    }
    /// v1.2.0's card (`st-item`): the art on a tile, then three tiers of
    /// text (the name, one line of what it is, one quiet line of facts) and
    /// one action at the trailing edge. The caller makes the card a target.
    fn frame(
        &self,
        id: &str,
        width: f32,
        face: Face,
        facts: Div,
        action: AnyElement,
    ) -> Stateful<Div> {
        let t = &self.tokens;
        let c = &t.colors;
        let Face {
            seed,
            name,
            line,
            icon,
        } = face;
        let (from, to) = art(seed);
        let tile_radius = t.radius.nested(t.radius.lg, t.space.xs);
        let art_inset = (TILE - ART) / 2.;
        let interaction = SpringConfig::new(14_400., 240., 1.);
        let card = div()
            .id(SharedString::from(id.to_owned()))
            .flex()
            .flex_none()
            .w(px(width))
            .h(px(CARD_HEIGHT))
            .items_center()
            .gap(px(t.space.lg))
            .p(px(CARD_PAD))
            .corner(t, t.radius.lg)
            .bg(rgb(c.panel))
            .hover_style(|style| {
                style.bg(rgb(pm_design::mix(c.panel, c.text, t.translucency.hover)))
            })
            .when(!t.accessibility.reduce_motion, |card| {
                card.transitions(|style| style.bg(interaction).w(interaction).h(interaction))
            });
        let tile = if let Some(image) = icon {
            div()
                .relative()
                .flex_none()
                .size(px(TILE))
                .overflow_hidden()
                .corner(t, tile_radius)
                .bg(rgb(c.floating))
                .child(
                    img(ImageSource::Image(image))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
        } else {
            div()
                .flex_none()
                .size(px(TILE))
                .flex()
                .items_center()
                .justify_center()
                .corner(t, tile_radius)
                .bg(rgb(c.floating))
                .child(
                    div()
                        .size(px(ART))
                        .corner(t, (tile_radius - art_inset).max(t.space.hair))
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(rgb(from), 0.),
                            linear_color_stop(rgb(to), 1.),
                        )),
                )
        };
        card.child(tile)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_role(t, Text::Title)
                            .child(name.to_owned()),
                    )
                    .children(line.map(|(text, ink)| {
                        div()
                            .truncate()
                            .text_role(t, Text::Body)
                            .text_color(rgb(ink))
                            .child(text)
                    }))
                    .child(
                        facts
                            .flex()
                            .items_center()
                            .gap(px(t.space.xs))
                            .min_w(px(0.))
                            .pt(px(t.space.hair))
                            .text_role(t, Text::Body)
                            .text_color(rgb(c.faint)),
                    ),
            )
            .child(action)
    }
    /// How wide a card is and how many share a row: two (one when the
    /// column is narrow), as v1.2.0's grid.
    fn card_width(&self, window: &Window) -> (f32, usize) {
        let t = &self.tokens;
        let column = (f32::from(window.viewport_size().width) - 2. * t.space.xxl)
            .clamp(0., t.metrics.store_column);
        let across = if column < NARROW { 1 } else { 2 };
        let width = ((column - t.space.md * (across - 1) as f32) / across as f32).floor();
        (width, across)
    }
    fn grid(&self, cards: Vec<(String, AnyElement)>, width: f32, across: usize) -> AnyElement {
        let gap = self.tokens.space.md;
        let rows = cards.len().div_ceil(across);
        div()
            .relative()
            .h(px(
                rows as f32 * CARD_HEIGHT + rows.saturating_sub(1) as f32 * gap
            ))
            .children(cards.into_iter().enumerate().map(|(i, (key, card))| {
                div()
                    .id(SharedString::from(key))
                    .absolute()
                    .left(px((i % across) as f32 * (width + gap)))
                    .top(px((i / across) as f32 * (CARD_HEIGHT + gap)))
                    .w(px(width))
                    .h(px(CARD_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!self.tokens.accessibility.reduce_motion, |d| {
                        let layout = SpringConfig::new(420., 31., 1.);
                        d.transitions(|style| style.left(layout).top(layout))
                    })
                    .child(card)
            }))
            .into_any_element()
    }
    fn status(&self, text: &str) -> Div {
        div()
            .px(px(CARD_PAD))
            .pb(px(self.tokens.space.xl))
            .text_color(rgb(self.tokens.colors.secondary))
            .child(text.to_string())
    }
    /// A section's head: its name on the cards' text edge, and one quiet
    /// action at the far edge.
    fn heading(&self, text: &str, trailing: Option<AnyElement>) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            .h(px(t.metrics.row))
            .mb(px(t.space.md))
            .pl(px(CARD_PAD))
            .child(
                div()
                    .id(SharedString::from(format!("store-head-{text}")))
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .role(Role::Heading)
                    .text_role(t, Text::Heading)
                    .child(text.to_string()),
            )
            .children(trailing)
    }
    /// v1.2.0's empty section: a card saying what goes here, and the one
    /// thing to do about it at its trailing edge.
    fn empty_card(&self, title: &str, body: &str, action: Option<AnyElement>) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .items_center()
            .gap(px(t.space.xl))
            .p(px(CARD_PAD))
            .corner(t, t.radius.lg)
            .bg(rgb(t.colors.panel))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.hair))
                    .child(div().text_role(t, Text::Title).child(title.to_owned()))
                    .child(
                        div()
                            .max_w(px(t.metrics.sheet_width))
                            .text_color(rgb(t.colors.muted))
                            .child(body.to_owned()),
                    ),
            )
            .children(action)
    }
    /// A quiet text action at a section head's far edge.
    fn head_action(&self, id: &str, label: &str, trail: Option<&str>) -> Stateful<Div> {
        let id = id.to_owned();
        self.kit()
            .button(id.clone(), label.to_owned(), Button::Quiet, None, trail)
            .debug_selector(move || id.clone())
    }
    /// A section: its head, then what it holds, then the room before the next.
    fn section(&self, head: Div, body: impl IntoElement) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .pb(px(self.tokens.space.section))
            .child(head)
            .child(body)
            .into_any_element()
    }
    fn list(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.page {
            Page::Extensions => vec![self.extensions(window, cx).into_any_element()],
            Page::Installed => self.installed_rows(cx),
            Page::Updates => self.updates_rows(cx),
            Page::MadeByYou => self.made_rows(window, cx),
        }
    }

    fn known_listings(&self) -> Vec<Listing> {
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
        if self.catalog.state == CatalogState::Ready {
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

    fn extensions(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let known = self.known_listings();
        let items = self.display_listings();
        let counts = kind_counts(&known);
        let chip = |filter: Option<usize>, label: &str, count| {
            let id = filter.map_or_else(
                || "store-filter-all".to_owned(),
                |i| format!("store-filter-{}", KINDS[i].0),
            );
            let selector = id.clone();
            self.kit()
                .button(id, format!("{label}  {count}"), Button::Quiet, None, None)
                .debug_selector(move || selector.clone())
                .rounded_full()
                .when(self.kind_filter == filter, |d| {
                    d.bg(rgb(t.colors.fill_strong))
                })
                .on_click(cx.listener(move |v, _, _, cx| v.set_kind_filter(filter, cx)))
        };
        let anchor = self.sort_anchor.clone();
        let sort = self
            .kit()
            .button(
                "store-sort",
                format!("Sort: {}", self.sort.label()),
                Button::Quiet,
                None,
                Some("chevron.down"),
            )
            .child(
                canvas(
                    move |bounds, _, _| *anchor.borrow_mut() = Some(bounds),
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .on_click(cx.listener(|v, _, window, cx| v.open_sort_menu(window, cx)));
        let mut body = div().flex().flex_col().gap(px(t.space.md)).child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.xs))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .flex_1()
                        .gap(px(t.space.xs))
                        .child(chip(None, "All", known.len()))
                        .children(counts.into_iter().enumerate().filter_map(|(i, count)| {
                            (count > 0).then(|| chip(Some(i), KINDS[i].1, count))
                        })),
                )
                .child(sort),
        );
        body = body.children(
            items
                .iter()
                .map(|listing| self.catalog_row(listing, window, cx)),
        );
        match self.catalog.state {
            CatalogState::Failed(_) if items.is_empty() => body = body.child(self.load_failed(cx)),
            CatalogState::Ready if items.is_empty() => {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.sm))
                        .child(self.status("No extensions found."))
                        .children((self.kind_filter.is_some() || !self.query.is_empty()).then(
                            || {
                                self.button("store-show-all", "Show all", true, false)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.kind_filter = None;
                                        v.query.clear();
                                        if let Some(field) = &v.search {
                                            field.read(cx).clear_search();
                                        }
                                        v.refresh_catalog(cx);
                                    }))
                            },
                        )),
                );
            }
            _ => {}
        }
        if self.catalog.next_cursor.is_some() && self.catalog.state != CatalogState::Loading {
            body = body.child(
                div().flex().justify_center().child(
                    self.button("store-more", "Show More", true, false)
                        .on_click(cx.listener(|v, _, _, cx| v.more(cx))),
                ),
            );
        }
        body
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

    fn hero_size(&self) -> f32 {
        self.tokens.metrics.control * 3.
    }

    fn icon_well(&self, seed: &str, icon: Option<Arc<Image>>, side: f32) -> Div {
        let t = &self.tokens;
        let (from, to) = art(seed);
        div()
            .flex_none()
            .size(px(side))
            .corner(t, t.radius.xl)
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

    fn preview_tile(&self, seed: &str, icon: Option<Arc<Image>>, width: f32) -> Div {
        let t = &self.tokens;
        let (from, to) = art(seed);
        let height = width * 9. / 16.;
        let icon_size = (height / 2.).min(self.hero_size());
        let radius = t.radius.lg;
        div()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .flex()
            .items_center()
            .justify_center()
            .corner(t, radius)
            .bg(linear_gradient(
                135.,
                linear_color_stop(rgb(pm_design::mix(from, t.colors.viewer, 0.60)), 0.),
                linear_color_stop(rgb(pm_design::mix(to, t.colors.viewer, 0.60)), 1.),
            ))
            .child(
                div()
                    .size(px(icon_size))
                    .corner(t, t.radius.nested(radius, t.space.xs))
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
                    })),
            )
    }

    fn row_preview_width(&self) -> f32 {
        self.tokens.metrics.control * 5.
    }

    fn catalog_row(
        &self,
        listing: &Listing,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let id = format!("store-list-{}", listing.repo_id);
        let action_id = format!("{id}-action");
        let item = listing.clone();
        let slug = item.slug.clone();
        let featured = matches!(&self.shelves, Load::Ready(shelves) if shelves.iter().any(|s| {
            s.id == "featured" && s.listings.iter().any(|l| l.repo_id == listing.repo_id)
        }));
        let action = self.listing_action(listing, false);
        let label = match action {
            DetailAction::Install => "Get",
            DetailAction::Installing if self.installed(listing).is_some() => "Updating…",
            _ => action.label(),
        };
        let action = if action == DetailAction::Installed {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.xs))
                .text_color(rgb(c.muted))
                .child(self.kit().symbol(
                    "checkmark",
                    t.metrics.symbol_inline,
                    Weight::Semibold,
                    c.success,
                ))
                .child("Installed")
                .into_any_element()
        } else {
            let item = item.clone();
            self.button(
                action_id,
                label,
                self.busy.is_none() && action.enabled(),
                false,
            )
            .rounded_full()
            .when(
                action == DetailAction::Install && self.busy.is_none(),
                |d| {
                    d.group_hover_style(id.clone(), |style| {
                        style.bg(rgb(c.accent)).text_color(rgb(c.selected_text))
                    })
                },
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                cx.stop_propagation();
                if v.busy.is_some() || !action.enabled() {
                    return;
                }
                match action {
                    DetailAction::Install => {
                        if let Some(pick) = listing_pick(&item)
                            .filter(|_| v.services.source.is_some() && item.permissions.is_empty())
                        {
                            v.install(pick, cx);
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
        self.list_row(
            &id,
            self.preview_tile(
                &listing.repo_id,
                self.icon_for_url(listing.icon_url.as_deref()),
                self.row_preview_width(),
            ),
            &listing.name,
            &listing.tagline,
            div()
                .flex()
                .items_center()
                .gap(px(t.space.xs))
                .child(format!(
                    "{} · {}",
                    kind_label(&listing.category),
                    listing.handle
                ))
                .when(listing.verified, |d| {
                    d.child(
                        div()
                            .id(format!("{id}-verified"))
                            .role(Role::Image)
                            .aria_label("Verified")
                            .child(pm_shell::symbol::symbol(
                                "checkmark.seal.fill",
                                t.metrics.symbol_inline,
                                Weight::Semibold,
                                c.verified,
                                window,
                            )),
                    )
                }),
            featured,
            div().child(format!("{} installs", short_count(listing.install_count))),
            action,
        )
        .role(Role::Button)
        .aria_label(listing.name.clone())
        .cursor_pointer()
        .debug_selector(move || format!("store-row-{slug}"))
        .on_click(cx.listener(move |v, _, _, cx| v.open_detail(item.clone(), cx)))
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn list_row(
        &self,
        id: &str,
        tile: Div,
        name: &str,
        tagline: &str,
        meta: Div,
        featured: bool,
        count: Div,
        action: AnyElement,
    ) -> Stateful<Div> {
        let t = &self.tokens;
        let c = &t.colors;
        div()
            .id(id.to_owned())
            .group(id.to_owned())
            .flex()
            .items_center()
            .gap(px(t.space.lg))
            .p(px(t.space.sm))
            .corner(t, t.radius.lg)
            .hover_style(|d| d.bg(rgb(c.fill)))
            .child(tile)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(t.space.hair))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.sm))
                            .child(
                                div()
                                    .truncate()
                                    .text_role(t, Text::Heading)
                                    .child(name.to_owned()),
                            )
                            .when(featured, |d| {
                                d.child(
                                    div()
                                        .rounded_full()
                                        .px(px(t.space.xs))
                                        .bg(rgb(c.accent_wash))
                                        .text_role(t, Text::Caption)
                                        .text_color(rgb(c.accent_text))
                                        .child("PICK"),
                                )
                            }),
                    )
                    .when(!tagline.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .text_color(rgb(c.secondary))
                                .child(tagline.to_owned()),
                        )
                    })
                    .child(
                        meta.text_role(t, Text::Caption)
                            .text_color(rgb(c.muted))
                            .truncate(),
                    ),
            )
            .child(
                count
                    .flex_none()
                    .w(px(t.metrics.control * 3.))
                    .text_right()
                    .text_role(t, Text::Caption)
                    .text_color(rgb(c.muted)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .w(px(t.metrics.control * 4.))
                    .justify_end()
                    .child(action),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let installed = match &self.library {
            Load::Ready(items) => items.as_slice(),
            _ => &[],
        };
        let updates = self.waiting_updates().count();
        let nav =
            |page, id: &'static str, label: &'static str, symbol: &str, count: Option<usize>| {
                let active = self.page == page;
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(Role::Button)
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .gap(px(t.space.sm))
                    .px(px(t.space.sm))
                    .h(px(t.settings.sidebar_row))
                    .corner(t, t.radius.md)
                    .cursor_pointer()
                    .text_color(rgb(if active { c.text } else { c.secondary }))
                    .when(active, |d| d.bg(rgb(c.fill_strong)))
                    .hover_style(|d| d.bg(rgb(c.fill_strong)))
                    .child(self.kit().symbol(
                        symbol,
                        t.metrics.symbol_inline,
                        Weight::Medium,
                        c.muted,
                    ))
                    .child(div().flex_1().child(label))
                    .children(count.map(|n| {
                        let badge = page == Page::Updates;
                        div()
                            .text_role(t, Text::Caption)
                            .text_color(rgb(if badge { c.selected_text } else { c.muted }))
                            .when(badge, |d| {
                                d.bg(rgb(c.accent)).rounded_full().px(px(t.space.xs))
                            })
                            .child(n.to_string())
                    }))
                    .on_click(cx.listener(move |v, _, _, cx| v.set_page(page, cx)))
            };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(t.settings.sidebar))
            .p(px(t.settings.sidebar_inset))
            .gap(px(t.space.xs))
            .bg(rgb(c.panel_secondary))
            .child(div().mb(px(t.space.md)).children(self.search.clone()))
            .child(nav(
                Page::Extensions,
                "store-extensions",
                "Extensions",
                "sparkle",
                None,
            ))
            .child(
                div()
                    .px(px(t.space.sm))
                    .mt(px(t.space.md))
                    .text_role(t, Text::Caption)
                    .text_color(rgb(c.muted))
                    .child("YOUR LIBRARY"),
            )
            .child(nav(
                Page::Installed,
                "store-library",
                "Installed",
                "square.grid.2x2",
                Some(installed.len()),
            ))
            .child(nav(
                Page::Updates,
                "store-updates",
                "Updates",
                "arrow.clockwise",
                (updates > 0).then_some(updates),
            ))
            .child(nav(
                Page::MadeByYou,
                "store-made-by-you",
                "Made by you",
                "pencil",
                Some(self.yours.len()),
            ))
            .child(div().flex_1())
            .child(
                self.button("store-publish-start", "Publish an Extension", true, false)
                    .on_click(cx.listener(|v, _, _, cx| v.show_made_library(cx))),
            )
            .children(crate::cloud::store_identity(cx).map(|handle| {
                let initial = handle
                    .trim_start_matches('@')
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                let published = self
                    .yours
                    .iter()
                    .filter(|item| item.published.is_some())
                    .count();
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.sm))
                    .p(px(t.space.sm))
                    .child(
                        div()
                            .size(px(t.settings.avatar))
                            .rounded_full()
                            .bg(rgb(c.fill_strong))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(initial),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(handle))
                            .child(
                                div()
                                    .text_role(t, Text::Caption)
                                    .text_color(rgb(c.muted))
                                    .child(format!("{published} published")),
                            ),
                    )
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
        }
        if self.folder(&menu.id).is_some() {
            rows.push(("Show in Finder".to_owned(), CardAct::ShowInFinder));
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
                        let on = v.running(&flip);
                        v.turn(&flip, !on, cx);
                    }))
                    .into_any_element()
            }
        };
        let open = self.card_menu.as_ref().is_some_and(|m| m.id == id);
        let anchors = self.card_anchors.clone();
        let at = id.clone();
        let selector = format!("store-more-{id}");
        let more = kit
            .icon_button(
                format!("store-more-{id}"),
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
            }));
        div()
            .flex()
            .items_center()
            .gap(px(self.tokens.space.xs))
            .child(corner)
            .child(more)
            .into_any_element()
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
            CardAct::ShowInFinder => {
                if let Some(folder) = self.folder(&menu.id) {
                    crate::platform::reveal(&folder);
                }
            }
            CardAct::Uninstall => self.confirm_uninstall(menu.id, menu.name, menu.repo, window, cx),
        }
    }
    fn installed_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Load::Ready(items) = &self.library else {
            return vec![];
        };
        let t = &self.tokens;
        let (attention, installed): (Vec<_>, Vec<_>) = items
            .iter()
            .partition(|item| item.removed || item.broken || self.needs_trust(&item.id));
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
                        None,
                        cx,
                    );
                    let problem = if item.broken {
                        Some("Can’t load")
                    } else if self.needs_trust(&item.id) {
                        Some("Needs trust")
                    } else if item.removed {
                        Some("No longer on the Store")
                    } else {
                        None
                    };
                    self.list_row(
                        &row_id,
                        self.preview_tile(
                            item.repo.as_deref().unwrap_or(&item.id),
                            self.shelf_icon_by_repo(item.repo.as_deref()),
                            self.row_preview_width(),
                        ),
                        &item.name,
                        listing
                            .as_ref()
                            .map_or(item.tagline.as_str(), |listing| listing.tagline.as_str()),
                        div()
                            .child(problem.unwrap_or(kind_label(&item.category)).to_owned())
                            .when(problem.is_some(), |d| d.text_color(rgb(t.colors.warning))),
                        false,
                        self.version_text(item.version.clone()),
                        action,
                    )
                    .debug_selector(move || row_id.clone())
                    .when_some(listing, |row, listing| {
                        row.cursor_pointer().on_click(
                            cx.listener(move |v, _, _, cx| v.open_detail(listing.clone(), cx)),
                        )
                    })
                    .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        let mut sections = Vec::new();
        if !attention.is_empty() {
            sections.push(self.section(
                self.heading("Needs attention", None),
                div().children(rows(&attention, cx)),
            ));
        }
        if !installed.is_empty() {
            sections.extend(rows(&installed, cx));
        }
        if sections.is_empty() {
            sections.push(
                self.empty_card(
                    "Nothing installed yet",
                    "Extensions you get from the Store appear here.",
                    Some(
                        self.button("store-discover", "Browse Extensions", true, false)
                            .on_click(cx.listener(|v, _, _, cx| v.set_page(Page::Extensions, cx)))
                            .into_any_element(),
                    ),
                )
                .into_any_element(),
            );
        }
        sections
    }

    fn needs_trust(&self, id: &str) -> bool {
        self.services
            .kernel
            .state()
            .extensions
            .get(id)
            .and_then(|entry| entry.source.pointer("/hostRecord/health/state"))
            .and_then(Value::as_str)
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
            .filter(|item| item.update_facts.access.is_empty() && item.pick().is_some())
            .count();
        div()
            .flex()
            .items_center()
            .gap(px(self.tokens.space.sm))
            .children((plain > 1).then(|| {
                self.button("store-update-all", "Update All", enabled, false)
                    .rounded_full()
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
                .rounded_full()
                .on_click(cx.listener(|v, _, _, cx| {
                    if v.busy.is_none() && !v.checking_updates {
                        v.message = None;
                        v.load_library();
                        cx.notify();
                    }
                })),
            )
    }

    fn updates_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let items: Vec<_> = self.waiting_updates().collect();
        if items.is_empty() {
            return vec![
                self.status(if self.checking_updates {
                    "Checking for updates…"
                } else {
                    "Everything is up to date."
                })
                .into_any_element(),
            ];
        }
        let t = &self.tokens;
        let count = items.len();
        let rows = div()
            .flex()
            .flex_col()
            .gap(px(t.space.md))
            .children(items.into_iter().map(|item| self.update_card(item, cx)));
        vec![self.section(
            self.heading(&format!("Waiting for you · {count}"), None),
            rows,
        )]
    }

    fn update_card(&self, item: &Installed, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let seed = item.repo.as_deref().unwrap_or(&item.id);
        let Some(key) = item.attention_key() else {
            return div();
        };
        let dismiss = |label: &str| {
            let key = key.clone();
            self.button(format!("store-dismiss-{}", item.id), label, true, false)
                .rounded_full()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.dismissed_updates.insert(key.clone());
                    cx.notify();
                }))
        };
        let mut summary = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(t.space.xs));
        let mut actions = div()
            .flex()
            .flex_none()
            .flex_col()
            .items_end()
            .gap(px(t.space.xs));
        let title = div()
            .flex()
            .items_baseline()
            .gap(px(t.space.sm))
            .child(div().text_role(t, Text::Heading).child(item.name.clone()));
        if item.removed {
            summary = summary.child(title)
                .child(div().text_role(t, Text::Caption).text_color(rgb(c.muted)).child("No longer on the Store"))
                .child(div().text_color(rgb(c.secondary)).child(
                    "Its maker took it off the store. It keeps working in your projects but won’t get updates."));
            let (id, name, repo) = (item.id.clone(), item.name.clone(), item.repo.clone());
            actions = actions
                .flex_row()
                .items_center()
                .child(dismiss("Keep"))
                .child(
                    self.link(format!("store-remove-{}", item.id), "Remove")
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if v.busy.is_none() {
                                v.confirm_uninstall(
                                    id.clone(),
                                    name.clone(),
                                    repo.clone(),
                                    window,
                                    cx,
                                );
                            }
                        })),
                );
        } else if let Some(pick) = item.pick() {
            let added = !item.update_facts.access.is_empty();
            summary = summary.child(
                title.child(self.version_text(format!("{} → {}", item.version, pick.version))),
            );
            if added {
                summary = summary.child(div().child(format!(
                    "This update asks for something new. It wants to {}.",
                    item.update_facts.access.join(", ")
                )));
            }
            if let Some(notes) = &item.update_facts.notes {
                summary = summary.child(div().text_color(rgb(c.secondary)).child(notes.clone()));
            }
            let busy = self.busy.as_deref() == Some(pick.repo.as_str());
            let enabled = self.busy.is_none() && self.services.source.is_some();
            actions = actions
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
                        added,
                    )
                    .rounded_full()
                    .on_click(cx.listener(move |v, _, _, cx| v.install(pick.clone(), cx))),
                )
                .children(added.then(|| dismiss(&format!("Stay on {}", item.version))));
        }
        div()
            .flex()
            .items_start()
            .gap(px(t.space.lg))
            .p(px(t.space.lg))
            .corner(t, t.radius.lg)
            .bg(rgb(c.panel_secondary))
            .child(self.icon_well(
                seed,
                self.shelf_icon_by_repo(item.repo.as_deref()),
                t.metrics.control * 1.5,
            ))
            .child(summary)
            .child(actions)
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
            .filter(|item| item.update_facts.access.is_empty())
            .filter_map(Installed::pick)
            .collect();
        if picks.is_empty() {
            return;
        }
        self.busy = Some("updates".into());
        self.message = Some("Updating extensions…".into());
        let (kernel, profile) = (self.services.kernel.clone(), self.services.profile.clone());
        self.run(move |_| {
            let mut failures = Vec::new();
            for pick in &picks {
                if let Err(error) = install_pick(&source, kernel.as_ref(), &profile, pick, true) {
                    failures.push(format!("{} — {error}", pick.name));
                }
            }
            Reply::Done(if failures.is_empty() {
                format!("Updated {} extensions.", picks.len())
            } else {
                failures.join("\n")
            })
        });
        cx.notify();
    }

    fn made_rows(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (width, across) = self.card_width(window);
        let c = &self.tokens.colors;
        // Made on this Mac: published from here (v1.2.0's Library › Made by You).
        let made = if self.yours.is_empty() {
            self.empty_card(
                "Nothing Made Yet",
                "Extensions you make on this Mac show up here.",
                None,
            )
            .into_any_element()
        } else {
            let cards = self
                .yours
                .clone()
                .into_iter()
                .map(|item| {
                    let key = format!("layout-yours-{}", item.id);
                    if let Some(why) = &item.broken {
                        return (key, self.broken_card(&item, why, width, cx));
                    }
                    let (status, label) = match &item.published {
                        Some(published) if *published == item.version => {
                            (format!("Published {published}"), "Publish Update…")
                        }
                        Some(published) => (
                            format!("Published {published} · changed since"),
                            "Publish Update…",
                        ),
                        None => ("Not on the Store".to_owned(), "Publish…"),
                    };
                    let id = item.id.clone();
                    let busy = self.busy.as_deref() == Some(id.as_str());
                    let publish = {
                        let id = id.clone();
                        self.button(
                            format!("store-publish-{id}"),
                            if busy { "Publishing…" } else { label },
                            self.busy.is_none() && self.publishing.is_none(),
                            false,
                        )
                        .on_click(
                            cx.listener(move |v, _, window, cx| v.publish(id.clone(), window, cx)),
                        )
                        .into_any_element()
                    };
                    // v1.2.0: Publish… holds the corner while there is
                    // something to publish (On and Off are then in its
                    // menu); published as it is, the corner is its switch.
                    let unchanged = item.published.as_deref() == Some(item.version.as_str());
                    let corner = self.card_corner(
                        CardMenu {
                            id: id.clone(),
                            name: item.name.clone(),
                            repo: None,
                            yours: true,
                            published: item.published.is_some(),
                            coordinate: item.coordinate.clone(),
                            switch_in_menu: !unchanged,
                        },
                        (!unchanged).then_some(publish),
                        cx,
                    );
                    let status_text = if item.size_bytes > 0 {
                        format!("{status} · {}", format_size(item.size_bytes))
                    } else {
                        status
                    };
                    let card = self
                        .frame(
                            &format!("store-yours-{id}"),
                            width,
                            Face {
                                seed: &format!("local:{id}"),
                                name: &item.name,
                                line: Some((format!("Version {}", item.version), c.muted)),
                                icon: self.shelf_icon_by_coordinate(item.coordinate.as_deref()),
                            },
                            div().child(div().truncate().child(status_text)),
                            corner,
                        )
                        .into_any_element();
                    (key, card)
                })
                .collect();
            self.grid(cards, width, across)
        };
        vec![self.section(self.heading("Made by you", None), made)]
    }
    /// A made-here extension whose manifest can't be loaded: the card says
    /// why, and offers no Publish and no switch until it is fixed (its "…"
    /// still shows it in Finder).
    fn broken_card(
        &self,
        item: &Yours,
        why: &str,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &self.tokens.colors;
        let id = item.id.clone();
        let issues = why
            .lines()
            .map(|line| format!("• {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let details = self
            .button(format!("store-issues-{id}"), "Details…", true, false)
            .aria_label(format!("Manifest issues for {}", item.name))
            .on_click(cx.listener(move |_, _, window, _| {
                if let Some(owner) = crate::platform::ns_window(window) {
                    let _ = crate::alert::Alert::new(
                        "Manifest issues",
                        &issues,
                        vec![crate::alert::Button::new("OK", ()).default()],
                    )
                    .notice()
                    .sheet(&owner);
                }
            }));
        let corner = self.card_corner(
            CardMenu {
                id: id.clone(),
                name: item.name.clone(),
                repo: None,
                yours: true,
                published: false,
                coordinate: None,
                switch_in_menu: false,
            },
            Some(details.into_any_element()),
            cx,
        );
        self.frame(
            &format!("store-yours-{id}"),
            width,
            Face {
                seed: &format!("local:{id}"),
                name: &item.name,
                line: Some(("Needs attention".to_owned(), c.warning)),
                icon: None,
            },
            div()
                .text_color(rgb(c.warning))
                .child(div().truncate().child(broken_status(why))),
            corner,
        )
        .into_any_element()
    }
    /// An extension's page (S076): its head (art, name, what it does, who
    /// made it, and the action at the trailing edge), then About and a card
    /// of facts and one of versions, each under a small label as v1.2.0's.
    fn detail_view(
        &self,
        listing: &Listing,
        load: &Load<Detail>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let listing = match load {
            Load::Ready(detail) => &detail.listing,
            _ => listing,
        };
        let t = &self.tokens;
        let (c, m) = (&t.colors, &t.metrics);
        let shown = self.transitions.page().1;
        let back = div()
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .mb(px(t.space.xl))
            .opacity(shown)
            .child(
                self.kit()
                    .icon_button("store-back", "chevron.left", "Back", false)
                    .debug_selector(|| "store-back".into())
                    .on_click(cx.listener(|v, _, _, cx| v.back(cx))),
            )
            .child(
                div()
                    .text_role(t, Text::Label)
                    .text_color(rgb(c.muted))
                    .child(format!("{} / {}", self.page.title(), listing.name)),
            );
        let icon = self.icon_for_url(listing.icon_url.as_deref());
        let hero = self.icon_well(&listing.repo_id, icon.clone(), self.hero_size());
        let seal = listing.verified.then(|| {
            div()
                .id("store-detail-verified")
                .flex_none()
                .role(Role::Image)
                .aria_label("Verified")
                .child(pm_shell::symbol::symbol(
                    "checkmark.seal.fill",
                    m.symbol_inline,
                    Weight::Semibold,
                    c.verified,
                    window,
                ))
        });
        let copy = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(t.space.hair))
            .opacity(shown)
            .child(
                div()
                    .text_role(t, Text::Display)
                    .child(listing.name.clone()),
            )
            .when(!listing.tagline.is_empty(), |d| {
                d.child(
                    div()
                        .text_role(t, Text::Reading)
                        .text_color(rgb(c.secondary))
                        .child(listing.tagline.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.xs))
                    .text_color(rgb(c.muted))
                    .child(format!("by {}", listing.handle))
                    .children(seal)
                    .child(format!(
                        "· {} · {} installs",
                        kind_label(&listing.category),
                        short_count(listing.install_count)
                    ))
                    .children(
                        listing
                            .fork_count
                            .map(|n| format!("· {} forks", short_count(n))),
                    ),
            );
        let mut head = div()
            .flex()
            .items_center()
            .gap(px(t.space.xl))
            .pb(px(t.space.xxl))
            .child(hero)
            .child(copy);
        let detail = match load {
            Load::Loading => {
                return vec![
                    back.into_any_element(),
                    head.child(self.skeleton_block(
                        div().w(px(t.metrics.value_column)).h(px(m.control)),
                        m.control_radius,
                    ))
                    .into_any_element(),
                    self.settling(Skeleton::Detail, true, div(), window)
                        .opacity(shown)
                        .into_any_element(),
                ];
            }
            Load::Failed(_) => {
                return vec![
                    back.into_any_element(),
                    head.into_any_element(),
                    self.settling(Skeleton::Detail, false, self.load_failed(cx), window)
                        .opacity(shown)
                        .into_any_element(),
                ];
            }
            Load::Ready(detail) => detail,
        };
        // The one action, then Uninstall for an install.
        let action = self.action(detail);
        let installed = self
            .installed(listing)
            .or_else(|| self.installed_same_id(listing))
            .cloned();
        let local = self.local_installed(listing).cloned();
        let can_act = match action {
            DetailAction::Install | DetailAction::InstallAndSetUp | DetailAction::Update => {
                self.services.source.is_some() && self.busy.is_none()
            }
            DetailAction::TurnOn => self.busy.is_none(),
            _ => false,
        };
        let primary = matches!(
            action,
            DetailAction::Install | DetailAction::InstallAndSetUp | DetailAction::Update
        );
        // (extension, version, release) the page offers.
        let offer = match action {
            DetailAction::Update => installed
                .as_ref()
                .and_then(|i| Some((i.id.clone(), i.update.clone()?))),
            _ => listing
                .latest
                .as_ref()
                .map(|l| (listing.slug.clone(), (l.1.clone(), l.0.clone()))),
        };
        let label = if action == DetailAction::Install {
            "Get"
        } else {
            action.label()
        };
        let mut button = self
            .button("store-action", label, can_act, primary)
            .rounded_full();
        if action == DetailAction::TurnOn && can_act {
            let id = installed
                .as_ref()
                .map(|item| item.id.clone())
                .unwrap_or_else(|| listing.slug.clone());
            button = button.on_click(cx.listener(move |v, _, _, cx| v.turn(&id, true, cx)));
        } else if primary
            && can_act
            && let Some((extension, (version, release))) = offer
        {
            let pick = Pick {
                release,
                repo: listing.repo_id.clone(),
                extension,
                version,
                name: listing.name.clone(),
            };
            let item = installed.clone();
            button = button.on_click(cx.listener(move |v, _, _, cx| {
                if action == DetailAction::Update {
                    if let Some(item) = &item {
                        v.set_page(Page::Updates, cx);
                        v.message = Some(format!("Review the update for {}.", item.name));
                    }
                } else {
                    v.install(pick.clone(), cx);
                }
            }));
        }
        let mut actions = div()
            .flex()
            .flex_none()
            .flex_col()
            .items_end()
            .gap(px(t.space.md))
            .child(button);
        if let Some(item) = &installed {
            let (id, name, repo) = (item.id.clone(), item.name.clone(), item.repo.clone());
            actions = actions.child(
                self.button("store-uninstall", "Uninstall…", self.busy.is_none(), false)
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.confirm_uninstall(id.clone(), name.clone(), repo.clone(), window, cx)
                    })),
            );
        }
        head = head.child(actions.opacity(self.transitions.fade() * shown));
        let mut out = Vec::new();
        out.extend(self.message_line(cx).map(IntoElement::into_any_element));
        if primary && self.services.source.is_none() {
            out.push(
                self.status(SIGNING)
                    .debug_selector(|| "store-signing".into())
                    .into_any_element(),
            );
        }
        let latest = listing.latest.as_ref().and_then(|latest| {
            detail
                .releases
                .iter()
                .find(|release| release.id == latest.0)
        });
        let whats_new = latest.map(|release| {
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.sm))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_role(t, Text::Heading).child("What's new"))
                        .child(self.version_text(format!(
                            "{} · {}",
                            release.version,
                            relative_date(&release.published_at, today())
                        ))),
                )
                .children(
                    release
                        .notes
                        .clone()
                        .filter(|notes| !notes.trim().is_empty())
                        .map(|notes| div().text_color(rgb(c.secondary)).child(notes)),
                )
                .child(
                    self.link(
                        "store-version-history",
                        if self.show_versions {
                            "Hide version history"
                        } else {
                            "Version history"
                        },
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.show_versions = !v.show_versions;
                        cx.notify();
                    })),
                )
                .when(self.show_versions, |d| {
                    d.child(self.version_rows(detail, cx))
                })
        });
        let mut details = div().flex().flex_col().child(
            div()
                .text_role(t, Text::Heading)
                .mb(px(t.space.xs))
                .child("Details"),
        );
        if !detail.contributes.is_empty() {
            details = details
                .child(self.detail_fact("Adds", div().child(includes_text(&detail.contributes))));
        }
        details = details.child(self.detail_fact(
            "Works with",
            div().child(requires_text(
                listing.latest.as_ref().and_then(|latest| latest.2),
            )),
        ));
        if let Some(licence) = &listing.licence {
            details = details.child(self.detail_fact("Licence", div().child(licence.clone())));
        }
        if let Some(release) = latest.filter(|r| r.file_count.is_some_and(|n| n > 0)) {
            let id = release.id.clone();
            let label = if self.source_paths.is_some() {
                "Hide source".into()
            } else {
                format!("Read {} files", release.file_count.unwrap_or_default())
            };
            details = details.child(
                self.detail_fact(
                    "Source",
                    self.link("store-source-toggle", label)
                        .on_click(cx.listener(move |v, _, _, cx| v.toggle_source(&id, cx))),
                ),
            );
        }
        if let Some(origin) = &listing.forked_from {
            details = details.child(self.detail_fact("Forked from", div().child(origin.clone())));
        }
        let sidebar_width = t.metrics.value_column * 2.;
        let width =
            (f32::from(window.viewport_size().width) - t.settings.sidebar - 2. * t.space.xxl)
                .clamp(0., t.metrics.store_column);
        let stack = width < sidebar_width * 2. + t.space.xxl;
        let preview_width = if stack {
            width
        } else {
            width - sidebar_width - t.space.xxl
        };
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(t.space.xl))
            .child(self.preview_tile(&listing.repo_id, icon, preview_width))
            .children(
                detail
                    .about
                    .as_ref()
                    .filter(|about| {
                        !about.trim().is_empty() && about.trim() != listing.tagline.trim()
                    })
                    .map(|about| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.xs))
                            .child(div().text_role(t, Text::Heading).child("About"))
                            .child(
                                div()
                                    .text_role(t, Text::Reading)
                                    .text_color(rgb(c.secondary))
                                    .child(about.clone()),
                            )
                    }),
            );
        let right = div()
            .flex()
            .flex_col()
            .gap(px(t.space.xl))
            .when(!stack, |d| d.flex_none().w(px(sidebar_width)))
            .child(self.trust_line(detail))
            .children(whats_new)
            .child(details);
        out.push(
            div()
                .flex()
                .gap(px(t.space.xxl))
                .when(stack, |d| d.flex_col())
                .child(left)
                .child(right)
                .into_any_element(),
        );
        out.extend(
            self.source_view(listing, latest, cx)
                .map(IntoElement::into_any_element),
        );
        vec![
            back.into_any_element(),
            head.into_any_element(),
            self.settling(
                Skeleton::Detail,
                false,
                div().flex().flex_col().gap(px(t.space.xl)).children(out),
                window,
            )
            .opacity(shown)
            .into_any_element(),
        ]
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
            .cursor_pointer()
            .text_role(&self.tokens, Text::Label)
            .text_color(rgb(self.tokens.colors.verified))
            .hover_style(|d| d.underline())
            .child(label)
    }

    fn version_text(&self, version: String) -> Div {
        div()
            .text_role(&self.tokens, Text::Caption)
            .font_family(pm_design::MONO_FONT)
            .text_color(rgb(self.tokens.colors.muted))
            .child(version)
    }

    fn detail_fact(&self, label: &str, value: impl IntoElement) -> Div {
        let t = &self.tokens;
        div().flex().flex_col().child(self.kit().separator()).child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.lg))
                .py(px(t.space.sm))
                .child(
                    div()
                        .flex_1()
                        .text_color(rgb(t.colors.muted))
                        .child(label.to_owned()),
                )
                .child(div().text_right().child(value)),
        )
    }

    fn trust_line(&self, detail: &Detail) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let permissions = permission_lines(&detail.listing.permissions);
        let full = permissions.iter().any(|(_, warn)| *warn);
        let ink_color = if full { c.warning } else { c.success };
        let mut lines: Vec<_> = permissions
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
        let tip = lines.join("\n");
        div()
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .child(
                div()
                    .size(px(t.metrics.control))
                    .flex_none()
                    .corner(t, t.radius.md)
                    .bg(ink(ink_color, t.ink.tint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.kit().symbol(
                        if full {
                            "exclamationmark.shield"
                        } else {
                            "checkmark.shield"
                        },
                        t.metrics.symbol_inline,
                        Weight::Semibold,
                        ink_color,
                    )),
            )
            .child(div().text_role(t, Text::Label).child(if full {
                "Needs full access"
            } else {
                "Runs in the sandbox"
            }))
            .child(
                self.kit()
                    .icon_button(
                        "store-trust-info",
                        "info.circle",
                        "Extension permissions",
                        false,
                    )
                    .debug_selector(|| "store-trust-info".into())
                    .tooltip(kit::tooltip(t, tip)),
            )
    }

    fn version_rows(&self, detail: &Detail, _cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .flex_col()
            .children(detail.releases.iter().map(|release| {
                let id = release.version.clone();
                div()
                    .debug_selector(move || format!("store-version-{id}"))
                    .flex()
                    .flex_col()
                    .py(px(t.space.sm))
                    .child(self.kit().separator())
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(t.space.sm))
                            .pt(px(t.space.xs))
                            .child(self.version_text(release.version.clone()))
                            .child(self.version_text(relative_date(&release.published_at, today())))
                            .when(release.withdrawn, |d| {
                                d.child(div().text_color(rgb(t.colors.warning)).child("Withdrawn"))
                            }),
                    )
                    .children(
                        release
                            .notes
                            .clone()
                            .map(|notes| div().text_color(rgb(t.colors.secondary)).child(notes)),
                    )
            }))
    }

    fn toggle_source(&mut self, release: &str, cx: &mut Context<Self>) {
        self.source_generation += 1;
        let generation = self.source_generation;
        self.source_file = None;
        if self.source_paths.take().is_none() {
            let release = release.to_owned();
            self.source_paths = Some(Load::Loading);
            self.run(move |client| {
                Reply::SourcePaths(
                    generation,
                    client
                        .and_then(|mut c| c.source_paths(&release))
                        .map_err(load_error),
                )
            });
        }
        cx.notify();
    }

    fn read_source(
        &mut self,
        listing: &Listing,
        version: &str,
        path: String,
        cx: &mut Context<Self>,
    ) {
        self.source_generation += 1;
        let generation = self.source_generation;
        let (handle, slug, version) = (
            listing.handle.clone(),
            listing.slug.clone(),
            version.to_owned(),
        );
        self.source_file = Some((path.clone(), Load::Loading));
        self.run(move |client| {
            let result = client
                .and_then(|mut c| c.source_text(&handle, &slug, &version, &path))
                .map_err(|_| "Powermove couldn't preview this file as text.".into());
            Reply::SourceFile(generation, path, result)
        });
        cx.notify();
    }

    fn source_view(
        &self,
        listing: &Listing,
        latest: Option<&pm_services::surfaces::store::Release>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let paths = self.source_paths.as_ref()?;
        let version = &latest?.version;
        let t = &self.tokens;
        let files =
            match paths {
                Load::Loading => self.status("Loading source…"),
                Load::Failed(error) => self.status(error),
                Load::Ready(paths) => div().flex().flex_wrap().gap(px(t.space.md)).children(
                    paths.iter().enumerate().map(|(i, path)| {
                        let (listing, version, path) =
                            (listing.clone(), version.clone(), path.clone());
                        self.link(format!("store-file-{i}"), path.clone())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.read_source(&listing, &version, path.clone(), cx)
                            }))
                    }),
                ),
            };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.md))
                .child(div().text_role(t, Text::Heading).child("Source"))
                .child(files)
                .children(self.source_file.as_ref().map(|(path, text)| {
                    let contents = match text {
                        Load::Loading => "Loading…",
                        Load::Failed(error) => error,
                        Load::Ready(text) => text,
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.xs))
                        .p(px(t.space.md))
                        .corner(t, t.radius.lg)
                        .bg(rgb(t.colors.viewer))
                        .child(self.version_text(path.clone()))
                        .child(
                            div()
                                .font_family(pm_design::MONO_FONT)
                                .child(contents.to_owned()),
                        )
                })),
        )
    }
    fn message_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let message = self.message.as_deref()?;
        let sign_in = message == crate::publish::SIGN_IN;
        let (message, offer_sign_in) = if sign_in {
            publish_sign_in_message(crate::cloud::sign_in_available(cx), self.owner.is_some())
        } else {
            (message, false)
        };
        let line = self
            .status(message)
            .debug_selector(|| "store-message".into());
        // The same account sheet is available from Settings and the Store.
        if offer_sign_in {
            let owner = self.owner.clone();
            let sign_in = self
                .button("store-sign-in", "Sign In…", true, true)
                .debug_selector(|| "store-sign-in".into())
                .on_click(cx.listener(move |_, _, _, cx| {
                    if let Some(owner) = owner.clone() {
                        crate::cloud::open_sign_in(owner, cx)
                    }
                }));
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(self.tokens.space.xs))
                    .child(line)
                    .child(sign_in),
            );
        }
        Some(line)
    }
}

impl Render for StoreWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.frame(window);
        let (kind, loading) = match (&self.detail, self.page) {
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
        self.transitions
            .frame(loading.then_some(kind), &self.tokens, window);
        self.ensure_switches(window, cx);
        self.frame_kit = Some(Kit::new(
            &self.tokens,
            &self.motion,
            Self::motion,
            window,
            cx,
        ));
        let t = self.tokens.clone();
        let content = if let Some((listing, load)) = &self.detail {
            div().children(self.detail_view(listing, load, window, cx))
        } else {
            let list = if loading {
                vec![]
            } else {
                self.list(window, cx)
            };
            self.settling(kind, loading, div().children(list), window)
        };
        let (x, opacity) = self.transitions.page();
        let content = content
            .relative()
            .left(px(x))
            .when(self.detail.is_none(), |d| d.opacity(opacity));
        // v1.2.0's Store column: a readable width centred however wide the
        // window grows. A list page says what happened under its header; a
        // detail page says it under its action (`detail_view`).
        let mut column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .max_w(px(t.metrics.store_column));
        if self.detail.is_none() {
            column = column
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .mb(px(t.space.xl))
                        .child(
                            div()
                                .id("store-heading")
                                .role(Role::Heading)
                                .text_role(&t, Text::Display)
                                .child(self.page.title()),
                        )
                        .children((self.page == Page::Updates).then(|| self.updates_actions(cx))),
                )
                .children(self.message_line(cx));
        }
        let [top_slots, bottom_slots] = ["store.top", "store.bottom"]
            .map(|id| crate::builtins::window_slot(self.slot_owner.as_ref(), id, &t, window, cx));
        let slot_row = |slots: Vec<AnyElement>| {
            (!slots.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .px(px(t.space.xxl))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_w(px(t.metrics.store_column))
                            .children(slots),
                    )
            })
        };
        let top_slots = slot_row(top_slots);
        let bottom_slots = slot_row(bottom_slots);
        let body = div()
            .id("store-body")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            // v1.2.0's page starts 48 pt down.
            .pt(px(t.space.section + t.space.xl))
            .pb(px(t.space.section * 2.))
            .px(px(t.space.xxl))
            .child(div().flex().justify_center().child(column.child(content)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(t.colors.window))
            .text_color(rgb(t.colors.text))
            .text_role(&t, Text::Body)
            .font_family(pm_design::TEXT_FONT)
            .when(!self.embedded, |d| d.pt(px(t.metrics.toolbar)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .children(top_slots)
                            .child(body)
                            .children(bottom_slots),
                    ),
            )
            .child(self.kit().settle())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
    }
}
/// A card's art seed, name, the line under it (text and ink), and optional icon.
struct Face<'a> {
    seed: &'a str,
    name: &'a str,
    line: Option<(String, u32)>,
    icon: Option<Arc<Image>>,
}
/// v1.2.0's search field: 280 pt, narrower in a narrow window.
const SEARCH: f32 = 280.;
const SEARCH_ROOM: f32 = 320.;
const SEARCH_LEAST: f32 = 160.;
/// v1.2.0's card: 14 pt around a 44 pt tile holding 30 pt of art; one card
/// to a row below 640 pt of column.
const CARD_PAD: f32 = 14.;
const CARD_HEIGHT: f32 = 84.;
const TILE: f32 = 44.;
const ART: f32 = 30.;
const NARROW: f32 = 640.;
/// An extension page's art, and the key column of its facts.
const FACT_KEY: f32 = 120.;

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
fn image_format(bytes: &[u8]) -> ImageFormat {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else {
        ImageFormat::Png
    }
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
mod redesign_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn store_update_reports_only_new_permissions_and_hosts() {
        let installed = Installed {
            id: "demo".into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            size_bytes: 0,
            repo: None,
            release: None,
            update: None,
            update_facts: UpdateFacts::default(),
            permissions: Some(vec!["network".into()]),
            links: Some(vec!["https://already.example".into()]),
            category: "tools".into(),
            tagline: String::new(),
            broken: false,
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
            }
        );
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
}
