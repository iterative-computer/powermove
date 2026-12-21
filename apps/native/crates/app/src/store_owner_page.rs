use super::*;
use pm_services::surfaces::store::Release;

impl StoreWindow {
    /// The publisher's own page stands in for a listing they made here or
    /// just published.
    pub(super) fn is_owner_page(&self, detail: &Detail) -> bool {
        let coordinate = detail.listing.coordinate();
        self.just_published.as_deref() == Some(coordinate.as_str())
            || self
                .yours
                .iter()
                .any(|item| item.coordinate.as_deref() == Some(coordinate.as_str()))
    }

    pub(super) fn owner_view(&self, detail: &Detail, cx: &mut Context<Self>) -> Option<Div> {
        let listing = &detail.listing;
        let coordinate = listing.coordinate();
        let live_banner = self.just_published.as_deref() == Some(coordinate.as_str());
        let local = self
            .yours
            .iter()
            .find(|item| item.coordinate.as_deref() == Some(coordinate.as_str()));
        if !self.is_owner_page(detail) {
            return None;
        }
        let t = &self.tokens;
        let c = &t.colors;
        let icon = self.icon_for_url(listing.icon_url.as_deref());
        let release = listing
            .latest
            .as_ref()
            .and_then(|latest| detail.releases.iter().find(|r| r.id == latest.0));
        // A live listing whose versions didn't come back (or one just
        // published that has none) is a refresh that failed: the offline
        // state with Try Again, never an empty page.
        if owner_page_incomplete(detail, live_banner) {
            return Some(self.load_failed(cx));
        }
        let status = release.map_or_else(
            || "No live versions".to_owned(),
            |release| {
                let date = relative_date(&release.published_at, today());
                if date.is_empty() {
                    format!("Live for everyone · {}", release.version)
                } else {
                    format!(
                        "Live for everyone · {} · Published {}",
                        release.version,
                        if matches!(date.as_str(), "Today" | "Yesterday") {
                            date.to_lowercase()
                        } else {
                            date
                        }
                    )
                }
            },
        );
        let banner = live_banner.then(|| {
            let url = format!(
                "{}/v1/store/x/{coordinate}",
                pm_compat_runner::store_install::ORIGIN.trim_end_matches('/')
            );
            div()
                .id("store-owner-live")
                .debug_selector(|| "store-owner-live".into())
                .flex()
                .items_center()
                .gap(px(t.space.md))
                .p(px(t.space.md))
                .corner(t, t.radius.lg)
                .bg(ink(c.success, t.ink.tint))
                .child(
                    div()
                        .flex_none()
                        .size(px(t.metrics.symbol_toolbar))
                        .rounded_full()
                        .bg(rgb(c.success))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.kit().symbol(
                            "checkmark",
                            t.metrics.symbol_inline,
                            Weight::Semibold,
                            c.window,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_role(t, Text::Label)
                                .child(format!("{} is live", listing.name)),
                        )
                        .child(
                            div()
                                .text_color(rgb(c.muted))
                                .child("It’s in the list and in search."),
                        ),
                )
                .child(
                    self.button("store-copy-link", "Copy Link", true, false)
                        .rounded_full()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                            v.message = Some("Link copied.".into());
                            cx.notify();
                        })),
                )
        });
        let listing_edit = detail.clone();
        let edit = self
            .button(
                "store-edit-listing",
                "Edit Listing",
                self.busy.is_none(),
                false,
            )
            .rounded_full()
            .on_click(
                cx.listener(move |v, _, window, cx| {
                    v.edit_owner_listing(&listing_edit, window, cx)
                }),
            );
        let update = if let Some(item) = local.filter(|i| i.changed && i.broken.is_none()) {
            let id = item.id.clone();
            self.button(
                "store-owner-update",
                "Publish Update…",
                self.busy.is_none(),
                true,
            )
            .on_click(cx.listener(move |v, _, window, cx| v.publish(id.clone(), window, cx)))
        } else {
            self.button("store-owner-update", "No changes to publish", false, false)
        };
        let menu_listing = listing.clone();
        let menu_local = local.map(|item| item.id.clone());
        let menu_version = release.map(|r| r.version.clone());
        let menu = self
            .kit()
            .icon_button("store-owner-menu", "ellipsis", "Listing actions", false)
            .on_click(cx.listener(move |v, _, window, cx| {
                v.owner_menu(
                    &menu_listing,
                    menu_local.as_deref(),
                    menu_version.as_deref(),
                    window,
                    cx,
                )
            }));
        // A fork's own page names where it started, as its public page does.
        let forked = listing.forked_from.as_ref().map(|origin| {
            let (name, by) = fork_origin_words(origin, &self.known_listings(), &listing.name);
            let coordinate = format!("{}/{}", origin.handle, origin.slug);
            div()
                .id("store-owner-forked-from")
                .debug_selector(|| "store-owner-forked-from".into())
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap(px(t.space.xs))
                .text_color(rgb(c.muted))
                .child("Forked from")
                .child(
                    self.link("store-owner-forked-from-link", name)
                        .on_click(cx.listener(move |v, _, _, cx| v.open_owner(&coordinate, cx))),
                )
                .child(by)
        });
        let head = div()
            .flex()
            .items_center()
            .gap(px(t.space.lg))
            .child(self.icon_well(&listing.slug, icon, self.hero_size()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .truncate()
                            .text_role(t, Text::Display)
                            .child(listing.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.xs))
                            .text_color(rgb(c.muted))
                            .children(release.map(|_| {
                                div().size(px(t.space.sm)).rounded_full().bg(rgb(c.success))
                            }))
                            .child(status),
                    )
                    .children(forked),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.xs))
                    .child(edit)
                    .child(update.rounded_full())
                    .child(menu),
            );
        let stats =
            div()
                .flex()
                .pb(px(t.space.md))
                .child(self.owner_stat("Installs", listing.install_count))
                .children(listing.fork_count.map(|count| {
                    div()
                        .flex()
                        .flex_1()
                        .child(div().w(px(t.metrics.border)).bg(rgb(c.separator)))
                        .child(self.owner_stat("Forks", count).pl(px(t.space.xl)).children(
                            (count > 0).then(|| {
                                let repo = listing.repo_id.clone();
                                self.link(
                                    "store-owner-forks",
                                    if self.owner_forks.is_some() {
                                        "Hide forks"
                                    } else {
                                        "See what they changed"
                                    },
                                )
                                .on_click(cx.listener(
                                    move |v, _, _, cx| v.load_owner_forks(repo.clone(), cx),
                                ))
                            }),
                        ))
                }));
        Some(div().flex().flex_col().gap(px(t.space.xl))
            .children(banner)
            .child(head)
            .child(self.kit().separator())
            .child(stats)
            .children(self.owner_forks_view(cx))
            .child(self.kit().separator())
            .child(div().flex().flex_col().gap(px(t.space.sm))
                .child(div().text_role(t, Text::Heading).child("Versions"))
                .children(detail.releases.iter().map(|release| self.owner_release(listing, release, cx)))
                .child(div().text_role(t, Text::Caption).text_color(rgb(c.muted))
                    .child("Withdrawing a version stops new installs. People who have it keep it."))))
    }

    fn owner_forks_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = &self.tokens;
        let body = match self.owner_forks.as_ref()? {
            Load::Loading => self.status("Looking for public forks…"),
            Load::Failed(error) => self.status(error),
            Load::Ready(forks) if forks.is_empty() => {
                self.status("No public forks are available to compare.")
            }
            Load::Ready(forks) => div()
                .flex()
                .flex_col()
                .gap(px(t.space.sm))
                .children(forks.iter().map(|fork| {
                    let fork = fork.clone();
                    self.link(
                        format!("store-compare-{}", fork.repo_id),
                        format!("{} · {}", fork.name, fork.handle),
                    )
                    .on_click(cx.listener(move |v, _, _, cx| v.compare_fork(&fork, cx)))
                }))
                .children(
                    self.fork_changes
                        .as_ref()
                        .map(|(_, changes)| match changes {
                            Load::Loading => self.status("Comparing files…"),
                            Load::Failed(error) => self.status(error),
                            Load::Ready(files) if files.is_empty() => {
                                self.status("No files changed.")
                            }
                            Load::Ready(files) => {
                                self.kit().card().children(files.iter().enumerate().map(
                                    |(i, file)| {
                                        div()
                                            .when(i > 0, |d| d.child(self.card_separator()))
                                            .child(self.info_row(
                                                &file.path,
                                                div().child(match file.status.as_str() {
                                                    "added" => "Added",
                                                    "removed" => "Removed",
                                                    _ => "Changed",
                                                }),
                                            ))
                                    },
                                ))
                            }
                        }),
                ),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.sm))
                .child(div().text_role(t, Text::Heading).child("Public forks"))
                .child(body),
        )
    }

    fn load_owner_forks(&mut self, repo: String, cx: &mut Context<Self>) {
        self.source_generation += 1;
        self.fork_changes = None;
        if self.owner_forks.take().is_some() {
            cx.notify();
            return;
        }
        self.owner_forks = Some(Load::Loading);
        let generation = self.source_generation;
        self.run(move |client| {
            Reply::OwnerForks(
                generation,
                client
                    .and_then(|mut client| find_public_forks(&mut client, &repo))
                    .map_err(load_error),
            )
        });
        cx.notify();
    }

    fn compare_fork(&mut self, fork: &Listing, cx: &mut Context<Self>) {
        let (Some(origin), Some((release, ..))) = (&fork.forked_from, &fork.latest) else {
            return;
        };
        let (base, release, repo) = (
            origin.release_id.clone(),
            release.clone(),
            fork.repo_id.clone(),
        );
        self.source_generation += 1;
        self.fork_changes = Some((repo.clone(), Load::Loading));
        let generation = self.source_generation;
        self.run(move |client| {
            Reply::ForkChanges(
                generation,
                repo,
                client
                    .and_then(|mut c| c.compare_source(&base, &release))
                    .map_err(load_error),
            )
        });
        cx.notify();
    }

    fn owner_stat(&self, label: &str, count: u64) -> Div {
        let t = &self.tokens;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(t.space.xs))
            .child(
                div()
                    .text_color(rgb(t.colors.muted))
                    .child(label.to_owned()),
            )
            .child(div().text_role(t, Text::Display).child(short_count(count)))
    }

    fn owner_release(&self, listing: &Listing, release: &Release, cx: &mut Context<Self>) -> Div {
        let t = &self.tokens;
        let listing = listing.clone();
        let version = release.version.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.lg))
                    .py(px(t.space.xs))
                    .child(self.version_text(version.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(rgb(t.colors.secondary))
                            .child(release.notes.clone().unwrap_or_default()),
                    )
                    .child(self.version_text(relative_date(&release.published_at, today())))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .justify_end()
                            .w(px(t.metrics.value_column))
                            .child(if release.withdrawn {
                                // Set as the quiet Withdraw button's label is,
                                // so the column's words line up.
                                div()
                                    .debug_selector(|| "store-withdrawn".into())
                                    .flex()
                                    .items_center()
                                    .h(px(t.metrics.control))
                                    .px(px(t.space.md))
                                    .text_role(t, Text::Label)
                                    .text_color(rgb(t.colors.muted))
                                    .child("Withdrawn")
                                    .into_any_element()
                            } else {
                                let enabled = self.busy.is_none();
                                self.kit()
                                    .button(
                                        format!("store-withdraw-{version}"),
                                        "Withdraw",
                                        Button::Quiet,
                                        None,
                                        None,
                                    )
                                    .text_color(rgb(t.colors.muted))
                                    .aria_disabled(!enabled)
                                    .when(enabled, |d| {
                                        d.on_click(cx.listener(move |v, _, window, cx| {
                                            v.confirm_withdraw(&listing, &version, window, cx)
                                        }))
                                    })
                                    .into_any_element()
                            }),
                    ),
            )
            .child(self.kit().separator())
    }

    fn owner_menu(
        &mut self,
        listing: &Listing,
        id: Option<&str>,
        version: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = id.and_then(|id| {
            self.folder(id).or_else(|| {
                Some(self.services.profile.join("extensions").join(id)).filter(|path| path.is_dir())
            })
        });
        let mut options = Vec::new();
        if version.is_some() {
            options.push(json!({"label": "Withdraw Version…"}));
        }
        if folder.is_some() {
            options.push(json!({"label": "Show in Finder"}));
        }
        let version = version.map(str::to_owned);
        let listing = listing.clone();
        let handle = window.window_handle();
        let view = cx.entity().downgrade();
        crate::v4_native::menu(window, &options, cx, move |index, cx| match index {
            Some(0) if version.is_some() => {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = view.update(cx, |v, cx| {
                        v.confirm_withdraw(
                            &listing,
                            version.as_deref().unwrap_or_default(),
                            window,
                            cx,
                        )
                    });
                });
            }
            Some(_) => {
                if let Some(folder) = &folder {
                    crate::platform::reveal(folder);
                }
            }
            None => {}
        });
    }

    fn confirm_withdraw(
        &mut self,
        listing: &Listing,
        version: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        use crate::alert::{Alert, Button};
        if self.busy.is_some() {
            return;
        }
        let Some(owner) = pm_shell::appkit::ns_window(window) else {
            return;
        };
        let rx = Alert::new(
            format!("Withdraw {} {version}?", listing.name),
            "People who have it keep it. Nobody new can install this version.",
            vec![
                Button::new("Cancel", false).default().cancel(),
                Button::new("Withdraw", true).destructive(),
            ],
        )
        .sheet(&owner);
        let listing = listing.clone();
        let version = version.to_owned();
        cx.spawn(async move |this, cx| {
            if rx.recv().await == Ok(Some(true)) {
                let _ = this.update(cx, |v, cx| {
                    let mutation = OwnerMutation::Withdraw(version);
                    v.mutate_listing(listing, mutation, cx);
                });
            }
        })
        .detach();
    }

    fn edit_owner_listing(&mut self, detail: &Detail, window: &Window, cx: &mut Context<Self>) {
        use crate::dialogs::{Button, DialogId, Field, NativePiece, Surface, WindowId};
        if self.busy.is_some() {
            return;
        }
        let Some(owner) = pm_shell::appkit::ns_window(window) else {
            return;
        };
        let listing = detail.listing.clone();
        let value = |id, label, text: &str| {
            Field::new(id, label, NativePiece::TextField, vec![text.into()])
        };
        let mut surface = Surface::sheet(
            DialogId("store-edit-listing".into()),
            WindowId("store".into()),
            "Edit Listing",
            vec![
                value("name", "Name", &listing.name),
                value("tagline", "Tagline", &listing.tagline),
                // Several lines, as the publish form's About.
                Field::new(
                    "about",
                    "About",
                    NativePiece::TextArea,
                    vec![detail.about.clone().unwrap_or_default()],
                ),
            ],
            "Save",
        );
        surface.buttons = vec![Button::cancel(false), Button::action("Save")];
        let sheet = crate::sheets::OpenSheet::present(
            crate::sheets::from_surface(&surface, &self.tokens),
            &owner,
            Some("name"),
        );
        let actions = sheet.actions.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(action) = actions.recv().await {
                match action.as_str() {
                    "apply" => {
                        let name = sheet.text("name");
                        let tagline = sheet.text("tagline");
                        let about = sheet.text("about");
                        let name = name.trim();
                        let fields = if name.is_empty() || name.encode_utf16().count() > 80
                            || tagline.encode_utf16().count() > 160 || about.encode_utf16().count() > 4000
                        {
                            None
                        } else {
                            Some(json!({"name": name, "tagline": tagline.trim(), "about": about.trim()}))
                        };
                        sheet.close();
                        let _ = this.update(cx, |v, cx| {
                            if let Some(fields) = fields {
                                v.mutate_listing(listing, OwnerMutation::Edit(fields), cx);
                            } else {
                                v.message = Some("Enter a name up to 80 characters, a tagline up to 160, and About up to 4,000.".into());
                                cx.notify();
                            }
                        });
                        break;
                    }
                    "cancel" => { sheet.close(); break }
                    _ => {}
                }
            }
        }).detach();
    }

    fn mutate_listing(
        &mut self,
        listing: Listing,
        mutation: OwnerMutation,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || self.publishing.is_some() {
            return;
        }
        self.busy = Some(listing.repo_id.clone());
        self.message = None;
        let origin = self.services.account.clone();
        let generation = self.generation;
        self.run(move |_| {
            let mut account = origin();
            let coordinate = listing.coordinate();
            let result = match mutation {
                OwnerMutation::Edit(fields) => {
                    crate::publish::edit_listing(&mut account, &coordinate, fields)
                        .map(|()| "Listing updated.".to_owned())
                }
                OwnerMutation::Withdraw(version) => {
                    crate::publish::withdraw(&mut account, &coordinate, &version)
                        .map(|()| format!("Version {version} withdrawn."))
                }
            };
            Reply::OwnerChanged(generation, listing, result)
        });
        cx.notify();
    }
}

/// The public catalog carries fork lineage. Hidden or removed forks are
/// counted by the registry, but can't appear in a public comparison.
/// The Store's answer for the owner's page lacks what it must hold: the
/// live version it names, or (just published) any version at all.
pub(super) fn owner_page_incomplete(detail: &Detail, just_published: bool) -> bool {
    match &detail.listing.latest {
        Some(latest) => !detail.releases.iter().any(|r| r.id == latest.0),
        None => just_published && detail.releases.is_empty(),
    }
}

fn find_public_forks(client: &mut Client, origin: &str) -> pm_services::Result<Vec<Listing>> {
    let mut forks = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = None;
    loop {
        let page = client.search(pm_services::store::Search {
            limit: Some(50),
            cursor,
            ..Default::default()
        })?;
        forks.extend(
            page.items
                .iter()
                .filter_map(Listing::from_value)
                .filter(|listing| {
                    listing
                        .forked_from
                        .as_ref()
                        .is_some_and(|fork| fork.repo_id == origin)
                        && listing.latest.is_some()
                }),
        );
        cursor = page.next_cursor.filter(|next| seen.insert(next.clone()));
        if cursor.is_none() {
            return Ok(forks);
        }
    }
}

enum OwnerMutation {
    Edit(Value),
    Withdraw(String),
}
