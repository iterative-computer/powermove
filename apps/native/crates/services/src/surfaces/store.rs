//! S075–S078. Metadata projections and worker search adapter, based on
//! v1.2.0 renderer/store/data.ts and StoreScreen.svelte. No install/trust IO.
use super::{Flight, Ticket};
use crate::{
    Result, ServiceErrorCode,
    store::{Search, SearchPage, StoreClient, StoreTransport},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CatalogState {
    Idle,
    Loading,
    Ready,
    Failed(ServiceErrorCode),
}
#[derive(Debug, Clone, Default)]
pub struct CatalogQuery {
    pub text: Option<String>,
    pub category: Option<String>,
}

#[derive(Debug)]
pub struct SearchWork {
    pub ticket: Ticket,
    search: Search,
    append: bool,
}
impl SearchWork {
    /// Keep the request ticket when a client cannot be created, so failure
    /// leaves Loading and stale failures cannot replace a newer search.
    pub fn fail(self, error: crate::ServiceError) -> SearchReply {
        SearchReply {
            ticket: self.ticket,
            append: self.append,
            result: Err(error),
        }
    }

    /// Submit this method through ServiceWorker, never call it on main.
    pub fn run<T: StoreTransport>(self, client: &mut StoreClient<T>) -> SearchReply {
        let result = client.search(self.search);
        SearchReply {
            ticket: self.ticket,
            append: self.append,
            result,
        }
    }
}
pub struct SearchReply {
    ticket: Ticket,
    append: bool,
    result: Result<SearchPage>,
}

impl SearchReply {
    /// Transport detail is for the local Error Log, never storefront copy.
    pub fn error(&self) -> Option<&crate::ServiceError> {
        self.result.as_ref().err()
    }
}

#[derive(Debug)]
pub struct Catalog {
    pub state: CatalogState,
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
    search: Search,
    flight: Flight,
    seen_cursors: BTreeSet<String>,
}
impl Default for Catalog {
    fn default() -> Self {
        Self {
            state: CatalogState::Idle,
            items: Vec::new(),
            next_cursor: None,
            search: Search::default(),
            flight: Flight::default(),
            seen_cursors: BTreeSet::new(),
        }
    }
}
impl Catalog {
    pub fn search_sorted(&mut self, query: CatalogQuery, sort: Option<&str>) -> Result<SearchWork> {
        if query
            .text
            .as_ref()
            .is_some_and(|s| s.encode_utf16().count() > 120)
        {
            return Err(crate::ServiceError::message(
                ServiceErrorCode::InvalidInput,
                "Store search exceeds 120 characters",
            ));
        }
        let search = Search {
            query: query.text.map(|s| s.trim().into()),
            category: query.category,
            sort: sort.map(str::to_owned),
            ..Search::default()
        };
        self.search = search.clone();
        // S075/README §4: retain results until replacement arrives.
        self.next_cursor = None;
        self.seen_cursors.clear();
        self.state = CatalogState::Loading;
        Ok(SearchWork {
            ticket: self.flight.start(),
            search,
            append: false,
        })
    }
    pub fn more(&mut self) -> Option<SearchWork> {
        if self.flight.current().is_some() {
            return None;
        }
        let cursor = self.next_cursor.clone()?;
        if self.seen_cursors.contains(&cursor) {
            return None;
        }
        let mut search = self.search.clone();
        search.cursor = Some(cursor);
        self.state = CatalogState::Loading;
        Some(SearchWork {
            ticket: self.flight.start(),
            search,
            append: true,
        })
    }
    /// Failed later pages retain the visible items/cursor so Retry is real.
    pub fn receive(&mut self, reply: SearchReply) -> bool {
        if !self.flight.finish(reply.ticket) {
            return false;
        }
        match reply.result {
            Ok(page) => {
                if reply.append {
                    if let Some(cursor) = self.next_cursor.take() {
                        self.seen_cursors.insert(cursor);
                    }
                    self.items.extend(page.items);
                } else {
                    self.items = page.items;
                }
                self.next_cursor = page.next_cursor;
                if self
                    .next_cursor
                    .as_ref()
                    .is_some_and(|c| self.seen_cursors.contains(c))
                {
                    // A looping server cursor is visible as invalid data, never
                    // an apparent successful/complete catalog (N1 honesty).
                    self.state = CatalogState::Failed(ServiceErrorCode::InvalidData);
                } else {
                    self.state = CatalogState::Ready;
                }
            }
            Err(error) => self.state = CatalogState::Failed(error.code),
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compatibility {
    SupportedLegacy,
    NativeV4,
    NewerHostRequired,
    InvalidVersion,
    Unavailable,
}
pub fn compatibility(api: Option<u32>) -> Compatibility {
    match api {
        None => Compatibility::Unavailable,
        Some(1..=3) => Compatibility::SupportedLegacy,
        Some(crate::store::EXTENSION_API) => Compatibility::NativeV4,
        Some(0) => Compatibility::InvalidVersion,
        Some(_) => Compatibility::NewerHostRequired,
    }
}
/// Disclosure order only, never an admission/permission grant.
pub fn ordered_permissions(permissions: &[String]) -> Vec<&str> {
    let order = [
        "full-access",
        "project:write",
        "assets",
        "network",
        "clipboard",
    ];
    let mut result: Vec<_> = order
        .into_iter()
        .filter(|p| permissions.iter().any(|s| s == p))
        .collect();
    for permission in permissions {
        if !result.contains(&permission.as_str()) {
            result.push(permission);
        }
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemGroup {
    Builtin,
    Store,
    Yours,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ready,
    NeedsTrust,
    NeedsSetup,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishKind {
    First,
}
#[derive(Debug)]
pub struct ItemFacts {
    pub group: ItemGroup,
    pub health: Health,
    pub enabled: bool,
    pub fork: bool,
    pub published_repo: Option<String>,
    pub update: bool,
    pub update_modified: bool,
    pub removed: bool,
    pub publish: Option<PublishKind>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailAction {
    Install,
    InstallAndSetUp,
    Installing,
    BuiltIn,
    Trust,
    SetUp,
    Forked,
    Update,
    UpdateModified,
    Publish,
    PublishUpdate,
    Installed,
    TurnOn,
    Open,
    RequiresNewerHost,
}
impl DetailAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install | Self::RequiresNewerHost => "Install",
            Self::InstallAndSetUp => "Install and Set Up",
            Self::Installing => "Installing…",
            Self::BuiltIn => "Built In",
            Self::Trust => "Trust…",
            Self::SetUp => "Set Up…",
            Self::Forked => "Forked",
            Self::Update => "Update",
            Self::UpdateModified => "Update…",
            Self::Publish => "Publish…",
            Self::PublishUpdate => "Publish Update…",
            Self::Installed => "Installed",
            Self::TurnOn => "Turn On",
            Self::Open => "Open",
        }
    }
    pub fn enabled(self) -> bool {
        !matches!(
            self,
            Self::Installing
                | Self::RequiresNewerHost
                | Self::BuiltIn
                | Self::Installed
                | Self::Forked
        )
    }
}
/// S076's single action and exact precedence; authorship never grants trust.
pub fn detail_action(
    item: Option<&ItemFacts>,
    repo_id: Option<&str>,
    declares_values: bool,
    installing: bool,
    api: Option<u32>,
) -> DetailAction {
    if installing {
        return DetailAction::Installing;
    }
    let Some(item) = item else {
        if !matches!(
            compatibility(api),
            Compatibility::SupportedLegacy | Compatibility::NativeV4
        ) {
            return DetailAction::RequiresNewerHost;
        }
        return if declares_values {
            DetailAction::InstallAndSetUp
        } else {
            DetailAction::Install
        };
    };
    if item.group == ItemGroup::Builtin {
        return DetailAction::BuiltIn;
    }
    if item.health == Health::NeedsTrust {
        return DetailAction::Trust;
    }
    if item.health == Health::NeedsSetup {
        return DetailAction::SetUp;
    }
    if item.fork && repo_id.is_some() && repo_id != item.published_repo.as_deref() {
        return DetailAction::Forked;
    }
    if item.update && !item.removed {
        return if item.update_modified {
            DetailAction::UpdateModified
        } else {
            DetailAction::Update
        };
    }
    if item.group == ItemGroup::Yours
        && let Some(kind) = item.publish
    {
        return if kind == PublishKind::First {
            DetailAction::Publish
        } else {
            DetailAction::PublishUpdate
        };
    }
    if item.group == ItemGroup::Store {
        return DetailAction::Installed;
    }
    if !item.enabled {
        return DetailAction::TurnOn;
    }
    DetailAction::Open
}

/// The Store's seven kinds, in sidebar order: (category, plural label).
pub const KINDS: [(&str, &str); 7] = [
    ("effects", "Effects"),
    ("transitions", "Transitions"),
    ("panels", "Panels"),
    ("themes", "Themes"),
    ("commands", "Commands"),
    ("layers", "Layers"),
    ("tools", "Tools"),
];
/// A kind's singular label, as a listing's second line names it.
pub fn kind_label(category: &str) -> &str {
    match category {
        "effects" => "Effect",
        "transitions" => "Transition",
        "panels" => "Panel",
        "themes" => "Theme",
        "commands" => "Commands",
        "layers" => "Layer",
        "tools" => "Tool",
        other => other,
    }
}
/// What an extension declares it uses, as the Store discloses it (v1.2.0
/// `PERMISSION_LABEL`), full access first. `true` marks the one to warn about.
pub fn permission_lines(permissions: &[String]) -> Vec<(&'static str, bool)> {
    ordered_permissions(permissions)
        .into_iter()
        .filter_map(|p| {
            Some(match p {
                "full-access" => ("Needs full access to Powermove", true),
                "project:write" => ("Edits your project", false),
                "assets" => ("Imports files", false),
                "network" => ("Uses the network", false),
                "clipboard" => ("Uses the clipboard", false),
                _ => return None,
            })
        })
        .collect()
}
/// Items as a sentence lists them: "a", "a and b", "a, b and c".
pub fn access_list(items: &[String]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((only, _)) => only.clone(),
        None => String::new(),
    }
}
/// What a permission lets an extension do, to follow "It wants to".
pub fn access_sentence(permission: &str) -> String {
    match permission {
        "full-access" => "use full access to Powermove".to_owned(),
        "project:write" => "edit your project".to_owned(),
        "assets" => "import files".to_owned(),
        "network" => "use the internet".to_owned(),
        "clipboard" => "use the clipboard".to_owned(),
        _ => format!("use the {permission} permission"),
    }
}
/// An extension whose files ask for access (permission names) the person
/// hasn't allowed waits for them: "Waiting for your OK to use the clipboard".
pub fn waiting_text(asks: &[String]) -> String {
    let sentences: Vec<String> = asks.iter().map(|p| access_sentence(p)).collect();
    format!("Waiting for your OK to {}", access_list(&sentences))
}
/// What the extension adds, as a person would say it (v1.2.0 `includesText`).
pub fn includes_text(contributes: &[String]) -> String {
    contributes
        .iter()
        .map(|kind| match kind.as_str() {
            "panels" => "Panels",
            "inspector" => "Inspector",
            "media" => "Media",
            "commands" => "Commands",
            "keybindings" => "Shortcuts",
            "effects" => "Effects",
            "transitions" => "Transitions",
            "layers" => "Layers",
            "themes" => "Themes",
            "palette" => "Command palette",
            "menus" => "Menus",
            "status" => "Status bar",
            "hooks" => "Hooks",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// The calendar day an ISO 8601 time starts with.
fn iso_day(iso: &str) -> Option<(i32, u32, u32)> {
    let mut parts = iso.get(..10)?.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts
        .next()?
        .parse()
        .ok()
        .filter(|m| (1..=12).contains(m))?;
    let day = parts
        .next()?
        .parse()
        .ok()
        .filter(|d| (1..=31).contains(d))?;
    Some((year, month, day))
}
/// `Sep 2026`.
pub fn month_year(iso: &str) -> Option<String> {
    let (year, month, _) = iso_day(iso)?;
    Some(format!("{} {year}", MONTHS[month as usize - 1]))
}
/// "Today", "Yesterday", "3 days ago", then "Sep 19" (and the year once it
/// isn't this one), from an ISO date against `today` (`(year, month, day)`).
pub fn relative_date(iso: &str, today: (i32, u32, u32)) -> String {
    let Some(then) = iso_day(iso) else {
        return String::new();
    };
    let days = civil_days(today) - civil_days(then);
    match days {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => format!("{days} days ago"),
        _ if then.0 == today.0 => format!("{} {}", MONTHS[then.1 as usize - 1], then.2),
        _ => format!("{} {}, {}", MONTHS[then.1 as usize - 1], then.2, then.0),
    }
}
/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's algorithm).
pub fn civil_days((year, month, day): (i32, u32, u32)) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
/// The date `days` after 1970-01-01, the inverse of [`civil_days`].
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + i64::from(month <= 2)) as i32, month, day)
}

/// `285 MB`, `12 KB`, `840 B`: decimal units, as macOS Finder shows sizes.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1000.0 && unit + 1 < UNITS.len() {
        size /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[0])
    } else if size < 10.0 {
        format!("{size:.1} {}", UNITS[unit])
    } else {
        format!("{size:.0} {}", UNITS[unit])
    }
}

/// A storefront card or search result, from a listing the client admitted.
#[derive(Debug, Clone, PartialEq)]
pub struct ForkOrigin {
    pub repo_id: String,
    pub release_id: String,
    pub handle: String,
    pub slug: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    pub repo_id: String,
    pub handle: String,
    pub verified: bool,
    /// Its maker's public name, when they gave one.
    pub owner_name: Option<String>,
    /// Its maker's picture, admitted as `icon_url` is.
    pub avatar_url: Option<String>,
    pub slug: String,
    pub name: String,
    pub tagline: String,
    pub category: String,
    /// Same-origin content-addressed PNG URL admitted by `StoreClient`, if any.
    pub icon_url: Option<String>,
    /// The latest release: (release id, version, apiVersion, published).
    pub latest: Option<(String, String, Option<u32>, String)>,
    /// Archive size in bytes of the latest release, when the Store provides it.
    pub size_bytes: Option<u64>,
    pub permissions: Vec<String>,
    pub install_count: u64,
    pub fork_count: Option<u64>,
    pub licence: Option<String>,
    pub forked_from: Option<ForkOrigin>,
}
impl Listing {
    pub fn from_value(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        let owned = |path: &str| value.pointer(path).and_then(Value::as_str).map(str::to_owned);
        let latest_obj = value.get("latest").filter(|l| !l.is_null());
        let latest = latest_obj.and_then(|l| {
            Some((
                l.get("id")?.as_str()?.to_owned(),
                l.get("version")?.as_str()?.to_owned(),
                l.get("apiVersion")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
                l.get("publishedAt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ))
        });
        let size_bytes = latest_obj.and_then(|l| l.get("sizeBytes").and_then(Value::as_u64));
        Some(Self {
            repo_id: text("repoId")?,
            handle: value.pointer("/owner/handle")?.as_str()?.to_owned(),
            verified: value.pointer("/owner/verified") == Some(&Value::Bool(true)),
            owner_name: owned("/owner/name"),
            avatar_url: owned("/owner/avatarUrl"),
            slug: text("slug")?,
            name: text("name").unwrap_or_default(),
            tagline: text("tagline").unwrap_or_default(),
            category: text("category").unwrap_or_default(),
            icon_url: text("iconUrl"),
            latest,
            size_bytes,
            permissions: strings(value.get("permissions")),
            install_count: value
                .get("installCount")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            fork_count: value.get("forkCount").and_then(Value::as_u64),
            licence: text("licence"),
            forked_from: value.get("forkedFrom").and_then(|origin| {
                let field = |key| origin.get(key).and_then(Value::as_str).map(str::to_owned);
                Some(ForkOrigin {
                    repo_id: field("repoId")?,
                    release_id: field("releaseId")?,
                    handle: field("handle")?,
                    slug: field("slug")?,
                    version: field("version")?,
                })
            }),
        })
    }
    /// `publisher/slug`, the Store coordinate.
    pub fn coordinate(&self) -> String {
        format!("{}/{}", self.handle, self.slug)
    }
}
/// A person's public profile. What they never wrote is `None`: nothing is
/// taken from the account they sign in with.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub handle: String,
    pub verified: bool,
    pub name: Option<String>,
    pub bio: Option<String>,
    /// An `https` page of theirs.
    pub link: Option<String>,
    pub avatar_url: Option<String>,
    /// When they took their handle (ISO 8601).
    pub joined: String,
    /// The extensions they share, most installed first.
    pub listings: Vec<Listing>,
    /// The newest releases of those extensions, newest first.
    pub releases: Vec<Released>,
}
/// One release on a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Released {
    pub repo_id: String,
    pub version: String,
    pub notes: Option<String>,
    pub published_at: String,
}
impl Profile {
    pub fn from_value(value: &Value) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            handle: text("handle")?,
            verified: value.get("verified") == Some(&Value::Bool(true)),
            name: text("name"),
            bio: text("bio"),
            link: text("link").filter(|link| link.starts_with("https://")),
            avatar_url: text("avatarUrl"),
            joined: text("joinedAt").unwrap_or_default(),
            listings: value
                .get("items")?
                .as_array()?
                .iter()
                .filter_map(Listing::from_value)
                .collect(),
            releases: value
                .get("releases")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|release| {
                    let text = |key: &str| Some(release.get(key)?.as_str()?.trim().to_owned());
                    Some(Released {
                        repo_id: text("repoId")?,
                        version: text("version")?,
                        notes: text("notes").filter(|notes| !notes.is_empty()),
                        published_at: text("publishedAt")?,
                    })
                })
                .collect(),
        })
    }
    /// What the page is titled: their name, else their handle.
    pub fn title(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.handle)
    }
    /// How often their extensions were installed, together.
    pub fn installs(&self) -> u64 {
        self.listings.iter().map(|l| l.install_count).sum()
    }
}
/// A page's address as people read it: no scheme, no `www.`, no last slash.
pub fn shown_link(link: &str) -> &str {
    let link = link.strip_prefix("https://").unwrap_or(link);
    let link = link.strip_prefix("www.").unwrap_or(link);
    link.strip_suffix('/').unwrap_or(link)
}
/// The `https` address someone means by what they typed: a bare
/// `name.com` gets its scheme; empty stays empty.
pub fn typed_link(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() || text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    }
}
fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}
/// One entry of a detail page's version list.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub id: String,
    /// The git commit the release is, which its fetched files must come from.
    pub commit: Option<String>,
    pub version: String,
    pub published_at: String,
    pub notes: Option<String>,
    pub withdrawn: bool,
    pub api_version: Option<u32>,
    pub size_bytes: Option<u64>,
    pub file_count: Option<u64>,
    /// None when an older Store response omitted release access metadata.
    pub permissions: Option<Vec<String>>,
    pub link_hosts: Option<Vec<String>>,
}
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SetupValue {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub secret: bool,
    pub hint: Option<String>,
}

/// A detail page: the listing, its about text and every release, newest first
/// as the Store sends them.
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    pub listing: Listing,
    pub about: Option<String>,
    pub contributes: Vec<String>,
    /// Hosts `links` lets it open without asking; only with `network`.
    pub link_hosts: Vec<String>,
    /// The latest release declares values a person sets up.
    pub declares_values: bool,
    pub setup_values: Vec<SetupValue>,
    pub releases: Vec<Release>,
}
impl Detail {
    pub fn from_value(value: &Value) -> Option<Self> {
        let mut listing = Listing::from_value(value)?;
        let releases: Vec<&Value> = value.get("releases")?.as_array()?.iter().collect();
        let latest_id = listing.latest.as_ref().map(|l| l.0.clone());
        let latest = releases
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == latest_id.as_deref())
            .or_else(|| {
                releases
                    .iter()
                    .find(|r| r.get("yankedAt").is_none_or(Value::is_null))
            });
        if listing.size_bytes.is_none() {
            listing.size_bytes = latest.and_then(|r| r.get("sizeBytes").and_then(Value::as_u64));
        }
        let manifest = latest.and_then(|r| r.get("manifest"));
        let about = value
            .get("about")
            .and_then(Value::as_str)
            .or_else(|| manifest?.get("description")?.as_str())
            .map(str::to_owned);
        let link_hosts = if listing.permissions.iter().any(|p| p == "network") {
            strings(manifest.and_then(|m| m.get("links")))
                .into_iter()
                .map(|origin| origin.trim_start_matches("https://").to_owned())
                .collect()
        } else {
            Vec::new()
        };
        Some(Self {
            about,
            contributes: strings(manifest.and_then(|m| m.get("contributes"))),
            link_hosts,
            declares_values: manifest
                .and_then(|m| m.get("vars"))
                .and_then(Value::as_array)
                .is_some_and(|v| !v.is_empty()),
            setup_values: manifest
                .and_then(|m| m.get("vars"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|value| serde_json::from_value(value.clone()).ok())
                .collect(),
            releases: releases
                .iter()
                .filter_map(|r| {
                    Some(Release {
                        id: r.get("id")?.as_str()?.to_owned(),
                        commit: r
                            .get("commitSha")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        version: r.get("version")?.as_str()?.to_owned(),
                        published_at: r
                            .get("publishedAt")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        notes: r.get("notes").and_then(Value::as_str).map(str::to_owned),
                        withdrawn: r.get("yankedAt").is_some_and(|y| !y.is_null()),
                        api_version: r
                            .get("apiVersion")
                            .and_then(Value::as_u64)
                            .and_then(|n| u32::try_from(n).ok()),
                        size_bytes: r.get("sizeBytes").and_then(Value::as_u64),
                        file_count: r.get("fileCount").and_then(Value::as_u64),
                        permissions: r
                            .pointer("/manifest/permissions")
                            .filter(|v| v.is_array())
                            .map(|v| strings(Some(v))),
                        link_hosts: r
                            .pointer("/manifest/links")
                            .filter(|v| v.is_array())
                            .map(|v| strings(Some(v))),
                    })
                })
                .collect(),
            listing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ServiceError,
        store::{Request, Response},
    };
    use serde_json::json;
    struct Transport {
        status: u16,
        body: Value,
    }
    impl StoreTransport for Transport {
        fn send(&mut self, request: Request, _: usize) -> Result<Response> {
            assert_eq!(request.url.host_str(), Some("example.com"));
            Ok(Response {
                status: self.status,
                body: serde_json::to_vec(&self.body).unwrap(),
            })
        }
    }
    fn reply(work: SearchWork, items: Value, cursor: Option<&str>) -> SearchReply {
        let mut client = StoreClient::new(
            "https://example.com",
            Transport {
                status: 200,
                body: json!({"items":items,"nextCursor":cursor}),
            },
        )
        .unwrap();
        work.run(&mut client)
    }
    fn listing(name: &str) -> Value {
        json!({"repoId":"11111111-1111-4111-8111-111111111111","owner":{"handle":"synthetic"},"slug":"synthetic-extension","name":name,"iconUrl":null,"future":1})
    }
    #[test]
    fn stale_search_cannot_publish() {
        let mut c = Catalog::default();
        let old = c.search_sorted(CatalogQuery::default(), None).unwrap();
        let new = c
            .search_sorted(
                CatalogQuery {
                    text: Some("new".into()),
                    ..CatalogQuery::default()
                },
                None,
            )
            .unwrap();
        assert!(!c.receive(reply(old, json!([listing("old")]), None)));
        assert!(c.receive(reply(new, json!([listing("new")]), None)));
        assert_eq!(c.items, vec![listing("new")]);
    }
    #[test]
    fn pagination_failure_retains_items_and_allows_retry() {
        let mut c = Catalog::default();
        let first = c.search_sorted(CatalogQuery::default(), None).unwrap();
        c.receive(reply(first, json!([listing("one")]), Some("page2")));
        let next = c.more().unwrap();
        assert!(c.more().is_none());
        c.receive(SearchReply {
            ticket: next.ticket,
            append: true,
            result: Err(ServiceError::message(ServiceErrorCode::Offline, "offline")),
        });
        assert_eq!(c.items.len(), 1);
        assert_eq!(c.state, CatalogState::Failed(ServiceErrorCode::Offline));
        let next = c.more().unwrap();
        c.receive(reply(next, json!([listing("two")]), None));
        assert_eq!(c.items.len(), 2);
        assert!(c.more().is_none());
    }
    #[test]
    fn looping_cursor_is_an_explicit_error() {
        let mut c = Catalog::default();
        let first = c.search_sorted(CatalogQuery::default(), None).unwrap();
        c.receive(reply(first, json!([]), Some("same")));
        let next = c.more().unwrap();
        c.receive(reply(next, json!([]), Some("same")));
        assert_eq!(c.state, CatalogState::Failed(ServiceErrorCode::InvalidData));
        assert!(c.more().is_none());
    }
    #[test]
    fn real_worker_adapter_maps_transport_failure() {
        let worker = crate::worker::ServiceWorker::start(|| {
            StoreClient::new(
                "https://example.com",
                Transport {
                    status: 503,
                    body: json!({}),
                },
            )
        })
        .unwrap();
        let mut c = Catalog::default();
        let work = c.search_sorted(CatalogQuery::default(), None).unwrap();
        let pending = worker.submit(move |client| Ok(work.run(client))).unwrap();
        let reply = pending
            .wait_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(c.receive(reply));
        assert_eq!(c.state, CatalogState::Failed(ServiceErrorCode::Offline));
    }
    #[test]
    fn all_legacy_versions_and_unknown_permissions_remain_visible() {
        for api in 1..=3 {
            assert_eq!(compatibility(Some(api)), Compatibility::SupportedLegacy);
        }
        assert_eq!(compatibility(Some(4)), Compatibility::NativeV4);
        assert_eq!(compatibility(None), Compatibility::Unavailable);
        let p = vec![
            "network".into(),
            "future".into(),
            "full-access".into(),
            "network".into(),
        ];
        assert_eq!(
            ordered_permissions(&p),
            vec!["full-access", "network", "future"]
        );
    }
    #[test]
    fn search_retains_results_until_replaced_and_limits_utf16_input() {
        let mut c = Catalog::default();
        let first = c.search_sorted(CatalogQuery::default(), None).unwrap();
        c.receive(reply(first, json!([listing("previous")]), None));
        let next = c
            .search_sorted(
                CatalogQuery {
                    text: Some("new".into()),
                    ..CatalogQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(c.items, vec![listing("previous")]);
        assert!(
            c.search_sorted(
                CatalogQuery {
                    text: Some("😀".repeat(61)),
                    ..CatalogQuery::default()
                },
                None,
            )
            .is_err()
        );
        c.receive(reply(next, json!([listing("replacement")]), None));
        assert_eq!(c.items, vec![listing("replacement")]);
    }
    #[test]
    fn detail_action_precedence_matches_spec_and_never_silently_trusts_a_fork() {
        let mut item = ItemFacts {
            group: ItemGroup::Yours,
            health: Health::NeedsTrust,
            enabled: false,
            fork: true,
            published_repo: Some("own".into()),
            update: true,
            update_modified: true,
            removed: false,
            publish: Some(PublishKind::First),
        };
        assert_eq!(
            detail_action(Some(&item), Some("original"), false, false, Some(3)),
            DetailAction::Trust
        );
        item.health = Health::NeedsSetup;
        assert_eq!(
            detail_action(Some(&item), Some("original"), false, false, Some(3)),
            DetailAction::SetUp
        );
        item.health = Health::Ready;
        assert_eq!(
            detail_action(Some(&item), Some("original"), false, false, Some(3)),
            DetailAction::Forked
        );
        item.fork = false;
        assert_eq!(
            detail_action(Some(&item), None, false, false, Some(3)),
            DetailAction::UpdateModified
        );
        item.update = false;
        assert_eq!(
            detail_action(Some(&item), None, false, false, Some(3)),
            DetailAction::Publish
        );
        item.publish = None;
        assert_eq!(
            detail_action(Some(&item), None, false, false, Some(3)),
            DetailAction::TurnOn
        );
        assert_eq!(
            detail_action(None, None, true, false, Some(3)).label(),
            "Install and Set Up"
        );
        assert!(!detail_action(None, None, false, false, Some(5)).enabled());
    }
    #[test]
    fn format_size_and_listing_detail_sizes_parse_cleanly() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(840), "840 B");
        assert_eq!(format_size(1_250), "1.2 KB");
        assert_eq!(format_size(12_252), "12 KB");
        assert_eq!(format_size(1_500_000), "1.5 MB");
        assert_eq!(format_size(14_200_000), "14 MB");

        let with_latest_size = json!({
            "repoId": "11111111-1111-4111-8111-111111111111",
            "owner": { "handle": "zellzoi", "verified": true },
            "slug": "liquid-glass-ios27",
            "name": "Liquid Glass",
            "latest": { "id": "r1", "version": "2.0.1", "apiVersion": 3, "publishedAt": "2026-10-01T00:00:00Z", "sizeBytes": 12252 }
        });
        assert_eq!(
            Listing::from_value(&with_latest_size).unwrap().size_bytes,
            Some(12_252)
        );

        let detail_without_latest_size = json!({
            "repoId": "11111111-1111-4111-8111-111111111111",
            "owner": { "handle": "zellzoi", "verified": true },
            "slug": "liquid-glass-ios27",
            "name": "Liquid Glass",
            "latest": { "id": "r1", "version": "2.0.1", "apiVersion": 3, "publishedAt": "2026-10-01T00:00:00Z" },
            "releases": [
                { "id": "r1", "version": "2.0.1", "apiVersion": 3, "publishedAt": "2026-10-01T00:00:00Z", "sizeBytes": 12252 }
            ]
        });
        let detail = Detail::from_value(&detail_without_latest_size).unwrap();
        assert_eq!(detail.listing.size_bytes, Some(12_252));
        assert_eq!(detail.releases[0].size_bytes, Some(12_252));
    }
}

#[cfg(test)]
mod utility_failure_tests {
    use super::*;
    #[test]
    fn client_failure_finishes_loading_and_a_stale_failure_cannot_replace_new_results() {
        let mut catalog = Catalog::default();
        let old = catalog.search_sorted(CatalogQuery::default(), None).unwrap();
        let current = catalog
            .search_sorted(
                CatalogQuery {
                    text: Some("glow".into()),
                    category: None,
                },
                None,
            )
            .unwrap();
        let error = || crate::ServiceError::message(ServiceErrorCode::Offline, "synthetic offline");
        catalog.receive(old.fail(error()));
        assert_eq!(catalog.state, CatalogState::Loading);
        let failed = current.fail(error());
        assert!(failed.error().is_some());
        catalog.receive(failed);
        assert_eq!(
            catalog.state,
            CatalogState::Failed(ServiceErrorCode::Offline)
        );
    }
}
