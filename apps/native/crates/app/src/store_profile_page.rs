//! A maker's public profile: who they are over the extensions they share,
//! laid out as a listing's page is. Also the trail of pages the Store keeps
//! as one leads to another (a listing, its maker, their other listing), so
//! Back returns to each as it was left.
use super::*;
use pm_services::surfaces::store::{Profile, month_year, shown_link, typed_link};

/// The picture at the head of a profile.
const PICTURE: f32 = 84.;
/// The verified seal beside a name in the page's title.
const TITLE_SEAL: f32 = 17.;
/// The widest a line of a profile reads.
const BIO_WIDTH: f32 = 560.;
/// The Store's own limits (`ProfileName`, `ProfileBio`, `ProfileLink`).
const NAME_MAX: usize = 50;
const BIO_MAX: usize = 160;
const LINK_MAX: usize = 200;

/// The profile on screen.
pub(crate) struct ProfilePage {
    pub handle: String,
    /// What a listing already said about them, drawn until the page answers.
    glimpse: Option<Profile>,
    /// `Ready(None)`: the Store has nobody by that handle.
    pub load: Load<Option<Profile>>,
    /// A new picture is on its way to the Store.
    saving: bool,
}
impl ProfilePage {
    /// The profile as far as it is known.
    pub fn known(&self) -> Option<&Profile> {
        match &self.load {
            Load::Ready(profile) => profile.as_ref(),
            _ => self.glimpse.as_ref(),
        }
    }
    #[cfg(test)]
    pub fn saving(&self) -> bool {
        self.saving
    }
    pub fn title(&self) -> &str {
        self.known().map_or(&self.handle, Profile::title)
    }
}

/// A page another was opened over, as it was left.
pub(super) enum Place {
    Listing(Box<ListingPlace>),
    Profile(Box<ProfilePage>, Point<Pixels>),
}
pub(super) struct ListingPlace {
    page: (Listing, Load<Detail>),
    scroll: Point<Pixels>,
    versions: bool,
    paths: Option<Load<Vec<String>>>,
    file: Option<(String, Load<Code>)>,
    closed: HashSet<String>,
    release: Option<(String, Arc<SourceFiles>)>,
    readme: Option<Code>,
}
impl Place {
    fn title(&self) -> &str {
        match self {
            Self::Listing(place) => &place.page.0.name,
            Self::Profile(page, _) => page.title(),
        }
    }
    /// The place's copies of what the Store said about a listing.
    pub(super) fn listings(&mut self) -> Vec<&mut Listing> {
        match self {
            Self::Listing(place) => open_listing(&mut place.page).collect(),
            Self::Profile(page, _) => page.listings().iter_mut().collect(),
        }
    }
}
impl ProfilePage {
    pub(super) fn listings(&mut self) -> &mut [Listing] {
        match &mut self.load {
            Load::Ready(Some(profile)) => &mut profile.listings,
            _ => &mut [],
        }
    }
}
/// An open listing's two copies: the one it was opened with and its page's.
pub(super) fn open_listing(
    (listing, load): &mut (Listing, Load<Detail>),
) -> impl Iterator<Item = &mut Listing> {
    let page = match load {
        Load::Ready(detail) => Some(&mut detail.listing),
        _ => None,
    };
    std::iter::once(listing).chain(page)
}

/// The first problem with an edited profile: the field it is in and what to
/// say there.
fn profile_problem(name: &str, bio: &str, link: &str) -> Option<(&'static str, String)> {
    let long = |text: &str, most: usize| {
        let over = text.trim().encode_utf16().count().saturating_sub(most);
        (over > 0).then(|| {
            format!(
                "{over} character{} too long.",
                if over == 1 { "" } else { "s" }
            )
        })
    };
    if let Some(problem) = long(name, NAME_MAX) {
        return Some(("name", problem));
    }
    if let Some(problem) = long(bio, BIO_MAX) {
        return Some(("bio", problem));
    }
    let link = typed_link(link);
    let fine = link.is_empty()
        || url::Url::parse(&link).is_ok_and(|url| {
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some_and(|host| {
                    host.split('.').count() > 1 && host.split('.').all(|part| !part.is_empty())
                })
        });
    if !fine {
        return Some(("link", "Enter a web address, like yourname.com.".into()));
    }
    long(&link, LINK_MAX).map(|problem| ("link", problem))
}

impl StoreWindow {
    /// A page is open over the Store's lists.
    pub(super) fn over(&self) -> bool {
        self.detail.is_some() || self.profile.is_some()
    }
    /// Closes whatever is open over the lists, and the way back to it.
    pub(super) fn close_places(&mut self) {
        self.detail = None;
        self.profile = None;
        self.trail.clear();
    }
    /// Where Back leads.
    pub(crate) fn back_title(&self) -> String {
        self.trail
            .last()
            .map_or(self.page.title(), Place::title)
            .to_owned()
    }
    /// Another page opens over this one: Back finds this one as it is now.
    pub(super) fn leave(&mut self) {
        let scroll = self.detail_scroll.offset();
        if let Some(page) = self.profile.take() {
            self.trail.push(Place::Profile(Box::new(page), scroll));
        } else if let Some(page) = self.detail.take() {
            self.trail.push(Place::Listing(Box::new(ListingPlace {
                page,
                scroll,
                versions: self.show_versions,
                paths: self.source_paths.take(),
                file: self.source_file.take(),
                closed: std::mem::take(&mut self.source_closed),
                release: self.source_release.clone(),
                readme: self.readme.clone(),
            })));
        } else {
            self.listing_scroll = self.scroll.offset();
        }
        self.detail_scroll.set_offset(Point::default());
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        if !self.over() {
            return;
        }
        self.detail = None;
        self.profile = None;
        // An answer meant for the page being left finds it gone.
        self.generation += 1;
        self.source_generation += 1;
        self.owner_forks = None;
        self.fork_changes = None;
        self.just_published = None;
        self.message = None;
        self.transitions
            .navigate(-1., self.tokens.accessibility.reduce_motion);
        match self.trail.pop() {
            Some(Place::Profile(page, scroll)) => {
                self.detail_scroll.set_offset(scroll);
                let answered = matches!(page.load, Load::Ready(_));
                self.profile = Some(*page);
                if !answered {
                    self.load_profile();
                }
            }
            Some(Place::Listing(place)) => {
                self.detail_scroll.set_offset(place.scroll);
                self.show_versions = place.versions;
                // Files still on their way when it was left are asked for
                // again from its facts.
                self.source_paths = place.paths.filter(|p| !matches!(p, Load::Loading));
                self.source_file = place.file.filter(|_| self.source_paths.is_some());
                self.source_closed = place.closed;
                if place.release.is_some() {
                    self.source_release = place.release;
                    self.readme = place.readme;
                }
                let answered = matches!(place.page.1, Load::Ready(_));
                self.detail = Some(place.page);
                if answered {
                    self.fetch_source_ahead();
                } else {
                    self.load_detail();
                }
            }
            None => {
                self.scroll.set_offset(self.listing_scroll);
                // Back on a page of this Mac's extensions: read them again,
                // as choosing the page does.
                if self.page != Page::Extensions && self.busy.is_none() {
                    self.load_library();
                }
            }
        }
        cx.notify();
    }

    /// Who is signed in: their handle and picture.
    pub(super) fn me(&self, cx: &App) -> Option<(String, Option<String>)> {
        let me = crate::cloud::publisher(cx);
        #[cfg(test)]
        let me = me.or_else(|| {
            let handle = self.capture_account?.trim_start_matches('@').to_owned();
            Some((handle, self.capture_avatar.clone()))
        });
        me
    }
    pub(super) fn is_me(&self, handle: &str, cx: &App) -> bool {
        self.me(cx).is_some_and(|(mine, _)| mine == handle)
    }

    /// Opens the profile of whoever has `handle`.
    pub fn open_profile(&mut self, handle: &str, cx: &mut Context<Self>) {
        if self.profile.as_ref().is_some_and(|p| p.handle == handle) {
            return;
        }
        // Leaving the Publish page keeps its draft; one being sent stays.
        if let Some(publishing) = &self.publishing {
            if !publishing.phase.closable() {
                return;
            }
            self.close_publish(cx);
        }
        let glimpse = self
            .detail
            .as_ref()
            .map(|(listing, _)| listing.clone())
            .into_iter()
            .chain(self.known_listings())
            .find(|listing| listing.handle == handle)
            .map(|listing| Profile {
                handle: listing.handle,
                verified: listing.verified,
                name: listing.owner_name,
                avatar_url: listing.avatar_url,
                bio: None,
                link: None,
                joined: String::new(),
                listings: vec![],
            });
        self.leave();
        self.just_published = None;
        self.message = None;
        self.transitions
            .navigate(1., self.tokens.accessibility.reduce_motion);
        self.ensure_icons(glimpse.as_ref().and_then(|p| p.avatar_url.clone()));
        self.profile = Some(ProfilePage {
            handle: handle.to_owned(),
            glimpse,
            load: Load::Loading,
            saving: false,
        });
        self.load_profile();
        cx.notify();
    }
    /// Asks the Store for the open profile.
    pub(super) fn load_profile(&mut self) {
        let Some(page) = &mut self.profile else {
            return;
        };
        page.load = Load::Loading;
        let handle = page.handle.clone();
        self.generation += 1;
        let generation = self.generation;
        self.run(move |client| {
            let profile = client.and_then(|mut c| c.publisher(&handle));
            Reply::Profile(
                generation,
                Box::new(match profile {
                    Ok(value) => Profile::from_value(&value)
                        .map(Some)
                        .ok_or_else(|| GENERIC.to_owned()),
                    Err(error) if error.code == ServiceErrorCode::NotFound => Ok(None),
                    Err(error) => Err(load_error(error)),
                }),
            )
        });
    }
    pub(super) fn profile_arrived(&mut self, result: Result<Option<Profile>, String>) {
        let Some(page) = &mut self.profile else {
            return;
        };
        page.load = result.map_or_else(Load::Failed, Load::Ready);
        let pictures: Vec<String> = page
            .known()
            .into_iter()
            .flat_map(|p| {
                p.listings
                    .iter()
                    .filter_map(|l| l.icon_url.clone())
                    .chain(p.avatar_url.clone())
            })
            .collect();
        self.ensure_icons(pictures);
    }

    /// A person's picture in a circle; without one, their initial, or at a
    /// symbol's size the symbol.
    pub(super) fn avatar(&self, title: &str, url: Option<&str>, side: f32, ink_of: u32) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let well = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .rounded_full();
        if url.is_none() && side <= HEAD_SYMBOL {
            return well.child(self.kit().symbol(
                "person.crop.circle.fill",
                side,
                Weight::Regular,
                ink_of,
            ));
        }
        let picture = self.icon_for_url(url);
        let initial = title
            .chars()
            .find(|letter| letter.is_alphanumeric())
            .filter(|_| url.is_none());
        well.bg(rgb(c.fill_strong))
            .children(initial.map(|letter| {
                div()
                    .text_size(px(side * 0.42))
                    .line_height(px(side * 0.42))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(c.secondary))
                    .child(letter.to_uppercase().to_string())
            }))
            .children(picture.map(|image| {
                img(ImageSource::Image(image))
                    .size_full()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
            }))
            // A pale picture keeps its edge on the page.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .border_1()
                    .border_color(ink(c.text, t.translucency.edge)),
            )
    }

    /// `@handle`, leading to its maker's profile.
    pub(super) fn maker_link(
        &self,
        id: impl Into<SharedString>,
        label: String,
        handle: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let handle = handle.to_owned();
        let hover = self.tokens.colors.text;
        let id = id.into();
        let selector = id.clone();
        div()
            .id(id)
            .debug_selector(move || selector.to_string())
            .flex_none()
            .role(Role::Button)
            .aria_label(format!("{handle}’s profile"))
            .hover_style(move |d| d.text_color(rgb(hover)))
            .child(label)
            .on_click(cx.listener(move |v, _, _, cx| {
                // The row under it opens the listing.
                cx.stop_propagation();
                v.open_profile(&handle, cx);
            }))
    }

    /// "Soft Glow by @mara (1.0.2)": the original's page and its maker's.
    pub(super) fn fork_origin(
        &self,
        id: &'static str,
        origin: &pm_services::surfaces::store::ForkOrigin,
        fork_name: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = fork_origin_name(origin, &self.known_listings(), fork_name);
        let coordinate = format!("{}/{}", origin.handle, origin.slug);
        let handle = origin.handle.clone();
        div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(self.tokens.space.xs))
            .child(
                self.link(id, name)
                    .on_click(cx.listener(move |v, _, _, cx| v.open_owner(&coordinate, cx))),
            )
            .child("by")
            .child(
                self.link(format!("{id}-maker"), format!("@{handle}"))
                    .on_click(cx.listener(move |v, _, _, cx| v.open_profile(&handle, cx))),
            )
            .child(format!("({})", origin.version))
    }

    pub(super) fn profile_view(&self, page: &ProfilePage, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        if matches!(page.load, Load::Ready(None)) {
            return self.empty_page(
                "person.crop.circle.fill",
                "This Profile Isn’t Available",
                "The account may have been closed.",
                None,
            );
        }
        let loading = matches!(page.load, Load::Loading);
        let mine = self.is_me(&page.handle, cx);
        let body = match &page.load {
            Load::Ready(Some(profile)) => self.profile_body(profile, mine, page.saving, cx),
            Load::Failed(_) => self.load_failed(false, cx),
            _ => div(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.xl))
            .child(self.profile_head(page, mine, cx))
            .child(self.settling(Skeleton::Profile, loading, body))
            .opacity(self.transitions.page().1)
    }

    /// Their picture beside their name, handle and line, over the hairline
    /// every Store page's title stands on.
    fn profile_head(&self, page: &ProfilePage, mine: bool, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let known = page.known();
        let loading = matches!(page.load, Load::Loading);
        let title: SharedString = page.title().to_owned().into();
        let unseen = known.is_none() && loading;
        let picture = self.avatar(
            // An initial would only give way to the picture on its way.
            if unseen { "" } else { &title },
            known.and_then(|p| p.avatar_url.as_deref()),
            PICTURE,
            c.secondary,
        );
        let picture = if mine && matches!(page.load, Load::Ready(Some(_))) {
            self.own_picture(picture, page.saving, cx).into_any_element()
        } else {
            picture.into_any_element()
        };
        // Nothing seen of them yet: their name may not be their handle.
        let name = if unseen {
            self.skeleton_block(168., t.space.xl, t.radius.xs)
                .my(px(t.space.sm))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.sm))
                .child(
                    div()
                        .id("store-heading")
                        .debug_selector(|| "store-profile-name".into())
                        .role(Role::Heading)
                        .aria_label(title.clone())
                        .min_w(px(0.))
                        .truncate()
                        .text_role(t, Text::Display)
                        .child(title.clone()),
                )
                .children(
                    known
                        .is_some_and(|p| p.verified)
                        .then(|| self.seal("store-profile-verified".into(), TITLE_SEAL)),
                )
                .into_any_element()
        };
        // Under a name of their own, the handle; without one it is the title.
        let handle = (unseen || title != page.handle.as_str()).then(|| {
            div()
                .text_color(rgb(c.muted))
                .child(format!("@{}", page.handle))
        });
        let bio = known.and_then(|p| p.bio.clone()).map(|bio| {
            div()
                .debug_selector(|| "store-profile-bio".into())
                .pt(px(t.space.sm))
                .max_w(px(BIO_WIDTH))
                .child(bio)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.xl))
            .pt(px(t.space.md))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.xl))
                    .child(picture)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(t.space.hair))
                            .text_role(t, Text::Reading)
                            .child(name)
                            .children(handle)
                            .children(bio),
                    ),
            )
            .child(self.kit().separator())
    }

    /// Your own picture changes where it is: a pencil over it under the
    /// pointer, and a click chooses another.
    fn own_picture(&self, picture: Div, saving: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let group = SharedString::from("store-profile-picture");
        div()
            .id(group.clone())
            .debug_selector(|| "store-profile-picture".into())
            .group(group.clone())
            .relative()
            .flex_none()
            .rounded_full()
            .role(Role::Button)
            .tab_index(0)
            .aria_label("Change Picture")
            .when(saving, |d| d.opacity(0.5))
            .child(picture)
            .when(!saving, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(ink(0x000000, 0.45))
                        .opacity(0.)
                        .group_hover_style(group, |s| s.opacity(1.))
                        .child(self.kit().symbol(
                            "pencil",
                            HEAD_SYMBOL,
                            Weight::Regular,
                            0xffffff,
                        )),
                )
                .on_click(cx.listener(|v, _, window, cx| v.picture_menu(window, cx)))
            })
    }

    /// Their counts and page in the controls row, then what they share.
    fn profile_body(
        &self,
        profile: &Profile,
        mine: bool,
        saving: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let count = profile.listings.len();
        let installs = profile.installs();
        let link = profile.link.clone().map(|link| {
            let shown = shown_link(&link).to_owned();
            self.meta_item("link", shown.clone(), "")
                .id("store-profile-link")
                .debug_selector(|| "store-profile-link".into())
                .flex_initial()
                .min_w(px(0.))
                .overflow_hidden()
                .role(Role::Link)
                .aria_label(shown)
                .hover_style(|d| d.opacity(0.75))
                .on_click(move |_, _, _| {
                    crate::platform::open_url(&link);
                })
        });
        let controls = div()
            .flex()
            .items_center()
            .gap(px(t.space.xl))
            .min_h(px(t.metrics.control))
            .when(count > 0, |d| {
                d.child(self.meta_item(
                    "square.grid.2x2",
                    short_count(count as u64),
                    if count == 1 { "extension" } else { "extensions" },
                ))
                .child(self.meta_item(
                    "arrow.down.circle",
                    short_count(installs),
                    if installs == 1 { "install" } else { "installs" },
                ))
            })
            .children(link)
            .children(month_year(&profile.joined).map(|month| {
                div()
                    .flex_none()
                    .text_role(t, Text::Title)
                    .text_color(rgb(c.muted))
                    .child(format!("Joined {month}"))
            }))
            .children(mine.then(|| {
                div().flex().flex_1().justify_end().child(
                    self.button("store-edit-profile", "Edit Profile", !saving, false)
                        .on_click(cx.listener(|v, _, window, cx| v.edit_profile(window, cx))),
                )
            }));
        let shared = if count == 0 {
            self.empty_page(
                "square.grid.2x2",
                "No Extensions Yet",
                if mine {
                    "The ones you publish appear here."
                } else {
                    "The ones they publish appear here."
                },
                None,
            )
        } else {
            let rows = profile
                .listings
                .iter()
                .map(|listing| self.extension_row(listing, Row::Profile, cx))
                .collect();
            self.rows_card(rows)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.xl))
            .child(controls)
            .child(shared)
    }

    fn picture_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has = self
            .profile
            .as_ref()
            .and_then(ProfilePage::known)
            .is_some_and(|p| p.avatar_url.is_some());
        if !has {
            self.choose_picture(window, cx);
            return;
        }
        let handle = window.window_handle();
        let view = cx.entity().downgrade();
        let options = [
            json!({"label": "Choose Picture…"}),
            json!({"label": "Remove Picture"}),
        ];
        crate::v4_native::menu(window, &options, cx, move |index, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |v, cx| match index {
                    Some(0) => v.choose_picture(window, cx),
                    Some(_) => v.save_picture(None, cx),
                    None => {}
                });
            });
        });
    }
    fn choose_picture(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(owner) = pm_shell::appkit::ns_window(window) else {
            return;
        };
        let rx = crate::platform::choose_paths(
            &owner,
            false,
            false,
            &["png", "jpg", "jpeg", "heic"],
            "Choose Picture",
        );
        cx.spawn(async move |this, cx| {
            if let Ok(mut paths) = rx.recv().await
                && let Some(path) = paths.pop()
            {
                let _ = this.update(cx, |v, cx| v.save_picture(Some(path), cx));
            }
        })
        .detach();
    }
    /// Your picture from a file here, or none.
    pub(crate) fn save_picture(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(page) = &mut self.profile else {
            return;
        };
        page.saving = true;
        self.message = None;
        let saved = self.save_profile(move || {
            let png = match path {
                None => Value::Null,
                Some(path) => std::fs::read(path)
                    .map_err(|_| ())
                    .and_then(|bytes| crate::publish::prepare_icon_png(&bytes).map_err(drop))
                    .map(Value::String)
                    .map_err(|()| "That picture can’t be used. Choose another.".to_owned())?,
            };
            Ok(json!({ "avatarPng": png }))
        });
        cx.spawn(async move |this, cx| {
            let saved = saved.recv().await.unwrap_or_else(|_| Err(GENERIC.into()));
            let _ = this.update(cx, |v, cx| {
                if let Some(page) = &mut v.profile {
                    page.saving = false;
                }
                match saved {
                    Ok((_, person)) => v.profile_saved(None, &person, cx),
                    Err(error) => v.message = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    /// Sends what `fields` makes to the Store on a worker: the fields as
    /// sent, and who you are now.
    pub(crate) fn save_profile(
        &self,
        fields: impl FnOnce() -> Result<Value, String> + Send + 'static,
    ) -> async_channel::Receiver<Result<(Value, Value), String>> {
        let (tx, rx) = async_channel::bounded(1);
        let account = self.services.account.clone();
        std::thread::Builder::new()
            .name("pm-store-profile".into())
            .spawn(move || {
                let saved = fields().and_then(|fields| {
                    let person = crate::publish::save_profile(&mut account(), fields.clone())?;
                    Ok((fields, person))
                });
                let _ = tx.send_blocking(saved);
            })
            .ok();
        rx
    }
    /// The Store took the change: every copy of you here says so now.
    pub(crate) fn profile_saved(
        &mut self,
        fields: Option<&Value>,
        person: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = person["handle"].as_str() else {
            return;
        };
        let text = |value: &Value| {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let name = text(&person["name"]);
        let picture = text(&person["avatarUrl"]);
        let shelves = match &mut self.shelves {
            Load::Ready(shelves) => shelves.iter_mut().flat_map(|s| &mut s.listings).collect(),
            _ => vec![],
        };
        for listing in self
            .all_listings
            .iter_mut()
            .chain(shelves)
            .chain(self.detail.iter_mut().flat_map(open_listing))
            .chain(self.trail.iter_mut().flat_map(Place::listings))
            .filter(|listing| listing.handle == handle)
        {
            listing.owner_name = name.clone();
            listing.avatar_url = picture.clone();
        }
        let left = self.trail.iter_mut().filter_map(|place| match place {
            Place::Profile(page, _) => Some(&mut **page),
            Place::Listing(_) => None,
        });
        for page in self.profile.iter_mut().chain(left) {
            if page.handle == handle
                && let Load::Ready(Some(profile)) = &mut page.load
            {
                profile.name = name.clone();
                profile.avatar_url = picture.clone();
                if let Some(fields) = fields {
                    profile.bio = text(&fields["bio"]);
                    profile.link = text(&fields["link"]);
                }
            }
        }
        self.ensure_icons(picture.clone());
        crate::cloud::set_avatar(picture, cx);
        cx.notify();
    }

    fn edit_profile(&mut self, window: &Window, cx: &mut Context<Self>) {
        use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
        let Some(owner) = pm_shell::appkit::ns_window(window) else {
            return;
        };
        let Some(ProfilePage {
            load: Load::Ready(Some(profile)),
            ..
        }) = &self.profile
        else {
            return;
        };
        // Each takes two lines, and so keeps the space for what may be wrong.
        let notes = [
            (
                "name",
                format!("What people call you. Your handle stays @{}.", profile.handle),
            ),
            ("bio", "A line about you or what you make.".to_owned()),
            ("link", "Your site, or wherever people can find you.".to_owned()),
        ];
        let field = |id: &str, label, value: Option<&str>| Field {
            description: notes
                .iter()
                .find(|(name, _)| *name == id)
                .map(|(_, note)| note.clone()),
            ..Field::new(
                id,
                label,
                NativePiece::TextField,
                vec![value.unwrap_or_default().to_owned()],
            )
        };
        let mut surface = Surface::sheet(
            DialogId("store-edit-profile".into()),
            WindowId("store".into()),
            "Edit Profile",
            vec![
                field("name", "Name", profile.name.as_deref()),
                field("bio", "Bio", profile.bio.as_deref()),
                field("link", "Link", profile.link.as_deref().map(shown_typed)),
            ],
            "Save",
        );
        surface.buttons = vec![Button::cancel(false), Button::action("Save")];
        let sheet = crate::sheets::OpenSheet::present(
            crate::sheets::from_surface(&surface, &self.tokens),
            &owner,
            Some("name"),
        );
        let (muted, danger) = (self.tokens.colors.muted, self.tokens.colors.danger);
        let actions = sheet.actions.clone();
        cx.spawn(async move |this, cx| {
            // Each line says what its field is for, or what is wrong with it.
            let say = |problem: Option<&(&'static str, String)>| {
                for (id, note) in &notes {
                    match problem.filter(|(field, _)| field == id) {
                        Some((_, why)) => sheet.describe(id, why, danger),
                        None => sheet.describe(id, note, muted),
                    }
                }
            };
            while let Ok(action) = actions.recv().await {
                let (name, bio, link) = (sheet.text("name"), sheet.text("bio"), sheet.text("link"));
                match action.as_str() {
                    "apply" => {
                        let problem = profile_problem(&name, &bio, &link);
                        say(problem.as_ref());
                        if problem.is_some() {
                            continue;
                        }
                        let fields = json!({
                            "name": name.trim(),
                            "bio": bio.trim(),
                            "link": typed_link(&link),
                        });
                        sheet.enable("apply", false);
                        let Ok(saving) = this.update(cx, |v, _| v.save_profile(|| Ok(fields)))
                        else {
                            break;
                        };
                        match saving.recv().await {
                            Ok(Ok((fields, person))) => {
                                sheet.close();
                                let _ = this.update(cx, |v, cx| {
                                    v.profile_saved(Some(&fields), &person, cx)
                                });
                                break;
                            }
                            // What was typed stays, with why it didn't save.
                            Ok(Err(why)) => say(Some(&("name", why))),
                            Err(_) => say(Some(&("name", GENERIC.into()))),
                        }
                        sheet.enable("apply", true);
                    }
                    "cancel" => {
                        sheet.close();
                        break;
                    }
                    // Typing clears a problem once it is fixed.
                    _ if action.starts_with("changed:") => {
                        // Half an address isn't wrong until it is saved.
                        say(profile_problem(&name, &bio, "").as_ref());
                    }
                    _ => {}
                }
            }
        })
        .detach();
    }
}

/// A saved link as someone would type it.
fn shown_typed(link: &str) -> &str {
    link.strip_prefix("https://").unwrap_or(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn an_edited_profile_says_what_is_wrong_and_where() {
        let field = |name: &str, bio: &str, link: &str| {
            profile_problem(name, bio, link).map(|(field, _)| field)
        };
        assert_eq!(field("", "", ""), None);
        assert_eq!(field(&"a".repeat(50), &"b".repeat(160), "mara.design/work"), None);
        assert_eq!(field(&"a".repeat(51), "", ""), Some("name"));
        assert_eq!(field("Mara", &"b".repeat(161), ""), Some("bio"));
        for link in ["http://mara.design", "mara", "https://me:pw@mara.design", "a b.com", "x."] {
            assert_eq!(field("Mara", "", link), Some("link"), "{link}");
        }
        assert_eq!(
            profile_problem(&"a".repeat(52), "", "").unwrap().1,
            "2 characters too long."
        );
    }
}
