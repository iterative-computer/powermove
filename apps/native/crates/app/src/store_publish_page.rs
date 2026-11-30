use super::*;
use pm_services::surfaces::publishing::{FieldProblem, Plan, SandboxState};
use pm_shell::text::{TextEvent, TextField, TextKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PublishPhase {
    Preparing,
    Editing,
    Freezing,
    Confirming,
    Uploading(Option<(usize, usize)>),
    Publishing,
}

impl PublishPhase {
    pub(super) fn closable(self) -> bool {
        matches!(self, Self::Preparing | Self::Editing)
    }

    fn progress(self) -> Option<String> {
        Some(match self {
            Self::Preparing => "Checking extension…".into(),
            Self::Editing => return None,
            Self::Freezing => "Preparing release…".into(),
            Self::Confirming => "Waiting for confirmation…".into(),
            Self::Uploading(Some((uploaded, total))) => {
                format!("Uploading {uploaded} of {total} files…")
            }
            Self::Uploading(None) => "Uploading…".into(),
            Self::Publishing => "Publishing…".into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Field {
    Name,
    Tagline,
    Version,
    Notes,
    Waiver(String),
}

impl Field {
    fn value<'a>(&self, draft: &'a Draft) -> &'a str {
        match self {
            Self::Name => &draft.name,
            Self::Tagline => &draft.tagline,
            Self::Version => &draft.version,
            Self::Notes => &draft.notes,
            Self::Waiver(key) => draft
                .reasons
                .get(key)
                .map(String::as_str)
                .unwrap_or_default(),
        }
    }

    fn set(&self, draft: &mut Draft, value: String) {
        match self {
            Self::Name => draft.name = value,
            Self::Tagline => draft.tagline = value,
            Self::Version => draft.version = value,
            Self::Notes => draft.notes = value,
            Self::Waiver(key) => {
                draft.reasons.insert(key.clone(), value);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Check {
    Sandbox,
    Access,
    Secrets,
}

impl Check {
    const ALL: [Self; 3] = [Self::Sandbox, Self::Access, Self::Secrets];

    fn title(self) -> &'static str {
        match self {
            Self::Sandbox => "Runs in the sandbox",
            Self::Access => "Access",
            Self::Secrets => "Secrets",
        }
    }

    fn failures(self, plan: &Plan, problems: &[FieldProblem]) -> usize {
        match self {
            Self::Sandbox => usize::from(
                problems
                    .iter()
                    .any(|p| p.problem == Problem::SandboxNotPassed),
            ),
            Self::Access => plan.permission_findings.len(),
            Self::Secrets => {
                plan.blocked_findings.len()
                    + problems
                        .iter()
                        .filter(|p| {
                            matches!(p.problem, Problem::WaiverTooShort | Problem::WaiverTooLong)
                        })
                        .count()
            }
        }
    }
}

pub(super) struct PublishPage {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) draft: Draft,
    pub(super) prepared: Option<Arc<crate::publish::Prepared>>,
    pub(super) icon: Option<Arc<Image>>,
    pub(super) phase: PublishPhase,
    pub(super) problem: Option<String>,
    pub(super) fields: HashMap<Field, Entity<TextField>>,
    pub(super) saved: bool,
    pub(super) agent_open: bool,
    pub(super) agent_prompt: Option<String>,
    #[cfg(test)]
    pub(super) test_agent_view: Option<Entity<crate::v4_view::SurfaceView>>,
    opened_at: std::time::Instant,
    list_preview: bool,
    segments: Option<Entity<NativeControl>>,
    issues_expanded: bool,
}

impl PublishPage {
    pub(super) fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            draft: Draft::default(),
            prepared: None,
            icon: None,
            phase: PublishPhase::Preparing,
            problem: None,
            fields: HashMap::new(),
            saved: false,
            agent_open: false,
            agent_prompt: None,
            #[cfg(test)]
            test_agent_view: None,
            opened_at: std::time::Instant::now(),
            list_preview: false,
            segments: None,
            issues_expanded: false,
        }
    }
}

pub(super) fn publish_fix_prompt(
    name: &str,
    id: &str,
    plan: &Plan,
    problems: &[FieldProblem],
) -> String {
    let mut items = Vec::new();
    if Check::Sandbox.failures(plan, problems) > 0 {
        items.push("Doesn’t run in the sandbox yet — make sure it loads and runs cleanly.".into());
    }
    for finding in &plan.permission_findings {
        let path = finding["path"].as_str().unwrap_or_default();
        let line = finding["line"].as_u64().unwrap_or(0);
        let location = if !path.is_empty() && line > 0 {
            format!(" at {path}:{line}")
        } else if !path.is_empty() {
            format!(" in {path}")
        } else {
            String::new()
        };
        if let Some(needs) = finding["needs"].as_str() {
            items.push(format!(
                "Undeclared {needs} access{location} — declare it in manifest.json or remove the call."
            ));
        } else if let Some(text) = finding["text"].as_str() {
            items.push(format!("{text}{location}"));
        } else {
            items.push(format!(
                "Undeclared access{location} — declare it in manifest.json or remove the call."
            ));
        }
    }
    for finding in &plan.blocked_findings {
        let path = finding["path"].as_str().unwrap_or_default();
        let line = finding["line"].as_u64().unwrap_or(0);
        let location = if !path.is_empty() && line > 0 {
            format!(" at {path}:{line}")
        } else {
            String::new()
        };
        items.push(format!(
            "Possible secret{location} — remove it or replace it with a runtime setting."
        ));
    }
    let noun = if items.len() == 1 { "issue" } else { "issues" };
    let label = name.trim();
    let target = if label.is_empty() {
        format!("my `{id}` extension")
    } else {
        format!("my \"{label}\" extension ({id})")
    };
    if items.is_empty() {
        return format!("Fix the publish check issues in {target}.");
    }
    let list = items
        .into_iter()
        .map(|item| format!("- {item}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("Fix the publish check {noun} in {target}:\n{list}")
}

pub(super) fn decode_icon(png: &str) -> Option<Arc<Image>> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(png).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
}

impl StoreWindow {
    pub(super) fn ensure_publish_fields(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(page) = &mut self.publishing else {
            return;
        };
        if !pm_shell::text::available(window) {
            return;
        }
        if page.segments.is_none() {
            let options = vec![json!("Your page"), json!("In the list")];
            let value = json!(usize::from(page.list_preview));
            let segments = cx.new(|cx| {
                NativeControl::new(
                    ControlSpec {
                        kind: Kind::Segmented,
                        label: "Live preview",
                        identifier: "store.publish.preview",
                        value: &value,
                        options,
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
                    &self.tokens,
                    window,
                    cx,
                )
            });
            cx.subscribe(&segments, |v: &mut Self, _, value: &Value, cx| {
                if let Some(page) = &mut v.publishing {
                    page.list_preview = value.as_u64() == Some(1);
                    cx.notify();
                }
            })
            .detach();
            page.segments = Some(segments);
        }
        let Some(prepared) = &page.prepared else {
            return;
        };
        if !page.fields.is_empty() {
            return;
        }
        let plan = &prepared.plan;
        let mut fields = vec![
            (Field::Version, "Version", TextKind::Form),
            (
                Field::Notes,
                if plan.first_publish {
                    "About"
                } else {
                    "What’s new"
                },
                TextKind::Multiline,
            ),
        ];
        if plan.first_publish {
            fields.extend([
                (Field::Name, "Name", TextKind::Form),
                (Field::Tagline, "Tagline", TextKind::Form),
            ]);
        }
        fields.extend(plan.waivable_findings.iter().map(|finding| {
            (
                Field::Waiver(finding.key()),
                "Why it’s safe",
                TextKind::Form,
            )
        }));
        for (key, label, kind) in fields {
            let field = cx.new(|cx| {
                let mut field = TextField::new(
                    kind,
                    label,
                    key.value(&page.draft),
                    self.tokens.clone(),
                    window,
                    cx,
                );
                field.set_escape_cancels(true);
                if key == Field::Notes {
                    field.set_fill(true);
                }
                if key == Field::Version {
                    field.set_code(pm_design::MONO_FONT);
                }
                field
            });
            let field_key = key.clone();
            cx.subscribe(
                &field,
                move |v: &mut Self, _, event: &TextEvent, cx| match event {
                    TextEvent::Changed(value) | TextEvent::Committed(value) => {
                        if let Some(page) = &mut v.publishing
                            && page.phase == PublishPhase::Editing
                            && field_key.value(&page.draft) != value
                        {
                            field_key.set(&mut page.draft, value.clone());
                            v.persist_publish();
                            cx.notify();
                        }
                    }
                    TextEvent::Cancelled | TextEvent::Key("escape") => {
                        if v.publishing.as_ref().is_some_and(|p| p.agent_open) {
                            v.close_publish_agent(cx);
                        } else {
                            v.close_publish(cx);
                        }
                    }
                    _ => {}
                },
            )
            .detach();
            page.fields.insert(key, field);
        }
    }

    pub(super) fn open_publish_agent(&mut self, cx: &mut Context<Self>) {
        let prompt = {
            let Some(page) = &mut self.publishing else {
                return;
            };
            let name = if page.draft.name.trim().is_empty() {
                page.name.clone()
            } else {
                page.draft.name.clone()
            };
            let prompt = if let Some(prepared) = &page.prepared {
                let problems = page.draft.problems(&prepared.plan);
                publish_fix_prompt(&name, &page.id, &prepared.plan, &problems)
            } else {
                format!("Fix the publish check issues in my \"{name}\" extension.")
            };
            page.agent_open = true;
            page.agent_prompt = Some(prompt.clone());
            prompt
        };
        self.transitions
            .set_agent_sidebar(true, self.tokens.accessibility.reduce_motion);
        if let Some(owner) = self.slot_owner.as_ref().and_then(WeakEntity::upgrade) {
            owner.update(cx, |v, cx| v.open_store_agent_with_prompt(prompt, cx));
        }
        cx.notify();
    }

    pub(super) fn close_publish_agent(&mut self, cx: &mut Context<Self>) {
        let was_open = self
            .publishing
            .as_mut()
            .is_some_and(|page| std::mem::replace(&mut page.agent_open, false));
        self.transitions
            .set_agent_sidebar(false, self.tokens.accessibility.reduce_motion);
        if was_open && self.slot_owner.is_some() {
            self.recheck_publish(cx);
        }
        cx.notify();
    }

    pub(super) fn render_publish_page(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let page = self.publishing.as_ref().expect("Publish page is open");
        let t = &self.tokens;
        let c = &t.colors;
        if page.phase == PublishPhase::Preparing && !t.accessibility.reduce_motion {
            window.request_animation_frame();
        }
        let name = if page.draft.name.trim().is_empty() {
            &page.name
        } else {
            &page.draft.name
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(t.space.md))
            .px(px(t.space.xxl))
            .h(px(t.metrics.toolbar))
            .bg(rgb(c.panel_secondary))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.sm))
                    .child(
                        div()
                            .text_role(t, Text::Label)
                            .truncate()
                            .child(format!("Publish {name}")),
                    )
                    .children(
                        page.saved
                            .then(|| div().text_color(rgb(c.muted)).child("· Draft saved")),
                    ),
            )
            .child(
                div().flex().flex_1().justify_end().child(
                    self.button("store-publish-close", "Close", page.phase.closable(), false)
                        .on_click(cx.listener(|v, _, _, cx| v.close_publish(cx))),
                ),
            );
        let body = if let Some(prepared) = &page.prepared {
            let viewport = window.viewport_size();
            let width = f32::from(viewport.width);
            let top_chrome = t.metrics.toolbar
                + if self.embedded { 0. } else { t.metrics.toolbar }
                + t.metrics.border;
            let body_height = (f32::from(viewport.height) - top_chrome).max(0.);
            let sidebar_progress = self.transitions.agent_sidebar();
            let target_agent_width = (width * 0.34)
                .clamp(360., t.metrics.agent_width)
                .min((width * 0.45).max(320.));
            let agent_width = target_agent_width * sidebar_progress;
            let available = (width - agent_width).max(0.);
            let form_ratio = 0.44 + 0.04 * sidebar_progress;
            let form_width = (available * form_ratio)
                .max(t.settings.sidebar + t.space.section)
                .min((available * 0.56).max(t.settings.sidebar));
            let plan = &prepared.plan;
            let problems = page.draft.problems(plan);
            let editable = page.phase == PublishPhase::Editing;
            let form = div()
                .id("store-publish-form")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .p(px(t.space.xxl))
                .child(self.publish_form(page, plan, &problems, editable, cx));
            let footer = self.publish_checks(page, prepared, &problems, cx);
            let has_agent_sidebar = page.agent_open || agent_width > 0.5;
            let preview_width = (available
                - form_width
                - t.metrics.border
                - if has_agent_sidebar {
                    t.metrics.border
                } else {
                    0.
                })
            .max(0.);
            let agent_sidebar = has_agent_sidebar.then(|| {
                self.publish_agent_sidebar(
                    page,
                    agent_width,
                    target_agent_width,
                    body_height,
                    window,
                    cx,
                )
            });
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(form_width))
                        .child(form)
                        .child(self.kit().separator())
                        .child(footer),
                )
                .child(div().w(px(t.metrics.border)).bg(rgb(c.separator)))
                .child(self.publish_preview(page, prepared, preview_width, cx))
                .children(agent_sidebar)
        } else {
            div().flex_1().flex().items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.md))
                    .child(
                        div()
                            .text_role(t, Text::Heading)
                            .child("Checking extension…"),
                    )
                    .children(Check::ALL.into_iter().map(|check| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.sm))
                            .text_color(rgb(c.muted))
                            .child(self.check_spinner(page))
                            .child(check.title())
                    })),
            )
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_role(t, Text::Body)
            .font_family(pm_design::TEXT_FONT)
            .text_color(rgb(c.text))
            .bg(rgb(c.window))
            .when(!self.embedded, |d| d.pt(px(t.metrics.toolbar)))
            .child(header)
            .child(self.kit().separator())
            .child(body)
            .child(self.kit().settle())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
    }

    fn publish_form(
        &self,
        page: &PublishPage,
        plan: &Plan,
        problems: &[FieldProblem],
        editable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let icon = div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap(px(t.space.xs))
            .child(self.icon_well(&page.id, page.icon.clone(), self.hero_size()))
            .children((plan.first_publish && editable).then(|| {
                self.link("store-draft-icon", "Change")
                    .on_click(cx.listener(|v, _, window, cx| v.choose_publish_icon(window, cx)))
            }));
        let tagline_count = format!("{} / 160", page.draft.tagline.encode_utf16().count());
        let name = self.publish_field(
            page,
            Field::Name,
            "Name",
            None,
            plan.first_publish && editable,
        );
        let tagline = self.publish_field(
            page,
            Field::Tagline,
            "Tagline",
            Some(tagline_count),
            plan.first_publish && editable,
        );
        let kind = if plan.first_publish && editable {
            self.kit()
                .button(
                    "store-publish-kind",
                    kind_label(&page.draft.category).to_owned(),
                    Button::Neutral,
                    None,
                    Some("chevron.down"),
                )
                .w_full()
                .h(px(t.metrics.field))
                .justify_between()
                .on_click(cx.listener(|v, _, window, cx| {
                    let current = v.publishing.as_ref().map(|p| p.draft.category.as_str());
                    let options = CATEGORIES
                        .map(|(key, name)| json!({"label": name, "checked": current == Some(key)}));
                    let this = cx.entity().downgrade();
                    crate::v4_native::menu(window, &options, cx, move |index, cx| {
                        let Some((key, _)) = index.and_then(|i| CATEGORIES.get(i)) else {
                            return;
                        };
                        let _ = this.update(cx, |v, cx| {
                            if let Some(page) = &mut v.publishing
                                && page.phase == PublishPhase::Editing
                            {
                                page.draft.category = (*key).into();
                                v.persist_publish();
                                cx.notify();
                            }
                        });
                    });
                }))
                .into_any_element()
        } else {
            self.readonly_field(kind_label(&page.draft.category), !plan.first_publish)
                .w_full()
                .into_any_element()
        };
        let version = self
            .publish_field(page, Field::Version, "Version", None, editable)
            .w(px(t.metrics.value_column))
            .children(plan.last_version.as_ref().map(|last| {
                div()
                    .text_role(t, Text::Caption)
                    .text_color(rgb(c.muted))
                    .child(format!("Last published {last}"))
            }));
        let notes = if plan.first_publish {
            "About"
        } else {
            "What’s new"
        };
        let form_problems = problems.iter().filter(|problem| {
            !matches!(
                problem.problem,
                Problem::SandboxNotPassed
                    | Problem::PermissionFinding
                    | Problem::BlockedFinding
                    | Problem::WaiverTooShort
                    | Problem::WaiverTooLong
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.xl))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.lg))
                    .child(icon)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(t.space.sm))
                            .child(name)
                            .child(tagline),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.lg))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .flex_1()
                            .gap(px(t.space.xs))
                            .child(
                                div()
                                    .text_role(t, Text::Caption)
                                    .text_color(rgb(c.secondary))
                                    .child("Kind"),
                            )
                            .child(kind),
                    )
                    .child(version),
            )
            .child(self.publish_field(page, Field::Notes, notes, None, editable))
            .children(form_problems.map(|problem| {
                div().text_color(rgb(c.warning)).child(
                    if plan.first_publish && problem.problem == Problem::NotesTooLong {
                        "About can be up to 4,000 characters.".into()
                    } else {
                        problem_text(problem, plan)
                    },
                )
            }))
            .children(
                page.problem
                    .clone()
                    .map(|problem| div().text_color(rgb(c.warning)).child(problem)),
            )
    }

    fn publish_field(
        &self,
        page: &PublishPage,
        key: Field,
        title: &str,
        detail: Option<String>,
        editable: bool,
    ) -> Div {
        let t = &self.tokens;
        let readonly = page
            .prepared
            .as_ref()
            .is_some_and(|p| !p.plan.first_publish)
            && matches!(key, Field::Name | Field::Tagline);
        let control = page
            .fields
            .get(&key)
            .filter(|_| editable)
            .map(|field| field.clone().into_any_element())
            .unwrap_or_else(|| {
                self.readonly_field(key.value(&page.draft), readonly)
                    .when(key == Field::Version, |d| {
                        d.font_family(pm_design::CODE_FONT)
                    })
                    .when(key == Field::Notes, |d| d.h_full().items_start())
                    .into_any_element()
            });
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.xs))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_role(t, Text::Caption)
                    .text_color(rgb(t.colors.secondary))
                    .child(title.to_owned())
                    .children(detail.map(|text| div().text_color(rgb(t.colors.muted)).child(text))),
            )
            .child(
                div()
                    .when(key == Field::Notes, |d| d.h(px(t.metrics.field * 3.)))
                    .child(control),
            )
    }

    fn readonly_field(&self, text: &str, locked: bool) -> Stateful<Div> {
        let t = &self.tokens;
        let icon = self.kit().symbol(
            "info.circle",
            t.metrics.symbol_inline,
            Weight::Medium,
            t.colors.muted,
        );
        div()
            .id(SharedString::from(format!("readonly-{text}")))
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .min_h(px(t.metrics.field))
            .px(px(t.space.sm))
            .py(px(t.space.xs))
            .corner(t, t.radius.md)
            .bg(rgb(t.colors.fill))
            .child(div().flex_1().child(text.to_owned()))
            .when(locked, |d| {
                d.child(icon).tooltip(kit::tooltip(
                    t,
                    "Edit listing details from the published page.",
                ))
            })
    }

    fn publish_checks(
        &self,
        page: &PublishPage,
        prepared: &crate::publish::Prepared,
        problems: &[FieldProblem],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let plan = &prepared.plan;
        let checking = page.phase == PublishPhase::Preparing;
        let mut rows: Vec<AnyElement> = Vec::new();
        if checking {
            rows.extend(
                Check::ALL
                    .into_iter()
                    .map(|check| self.publish_passing_check(check, page, prepared, true)),
            );
        } else {
            let mut failed = Vec::new();
            let mut passing = Vec::new();
            for check in Check::ALL {
                let needs_attention = check.failures(plan, problems) > 0
                    || (check == Check::Secrets && !plan.waivable_findings.is_empty());
                if needs_attention {
                    failed.push(check);
                } else {
                    passing.push(check);
                }
            }
            if !failed.is_empty() {
                rows.push(self.publish_unified_issues(page, prepared, problems, &failed, cx));
            } else {
                rows.extend(
                    passing
                        .into_iter()
                        .map(|check| self.publish_passing_check(check, page, prepared, false)),
                );
            }
        }
        let extra = Check::ALL
            .into_iter()
            .map(|check| check.failures(plan, problems).saturating_sub(1))
            .sum::<usize>();
        let blocked = problems.len() + extra;
        let progress = page.phase.progress();
        let enabled = blocked == 0 && progress.is_none();
        let label = if let Some(progress) = progress {
            progress
        } else if blocked == 1 {
            "Fix 1 thing to publish".into()
        } else if blocked > 1 {
            format!("Fix {blocked} things to publish")
        } else {
            format!("Publish {}", page.draft.version.trim())
        };
        let licence = if blocked > 0 && page.saved {
            "Saved draft"
        } else {
            "Shared under the MIT licence, so anyone can install and fork it. You can edit the listing or take it down later."
        };
        div()
            .flex()
            .flex_none()
            .flex_col()
            .max_h(relative(0.52))
            .px(px(t.space.xxl))
            .py(px(t.space.xl))
            .gap(px(t.space.md))
            .child(
                div()
                    .id("store-publish-checks")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().gap(px(t.space.xs)).children(rows)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.md))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_role(t, Text::Caption)
                            .text_color(rgb(c.muted))
                            .child(licence),
                    )
                    .child(
                        self.button("store-publish-submit", &label, enabled, enabled)
                            .rounded_full()
                            .when(enabled, |d| {
                                d.on_click(cx.listener(|v, _, _, cx| v.submit_publish(cx)))
                            }),
                    ),
            )
    }

    fn check_spinner(&self, page: &PublishPage) -> AnyElement {
        let t = &self.tokens;
        if t.accessibility.reduce_motion {
            self.kit().symbol(
                "arrow.clockwise",
                t.metrics.symbol_inline,
                Weight::Medium,
                t.colors.muted,
            )
        } else {
            pm_shell::welcome_view::spinner(page.opened_at.elapsed().as_secs_f64(), t)
                .into_any_element()
        }
    }

    fn publish_passing_check(
        &self,
        check: Check,
        page: &PublishPage,
        prepared: &crate::publish::Prepared,
        checking: bool,
    ) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let plan = &prepared.plan;
        let full = check == Check::Sandbox && plan.sandbox == SandboxState::FullAccess;
        let (symbol, color) = if full {
            ("exclamationmark", c.warning)
        } else {
            ("checkmark", c.success)
        };
        let title = if full {
            "Needs full access"
        } else {
            check.title()
        };
        let summary = if checking {
            "Checking…".into()
        } else {
            match check {
                Check::Sandbox if full => "This extension declares full access.".into(),
                Check::Sandbox => "This extension ran on this Mac.".into(),
                Check::Access => {
                    let lines = permission_lines(&prepared.permissions());
                    if lines.is_empty() {
                        "No extra permissions declared.".into()
                    } else {
                        format!(
                            "{}.",
                            lines
                                .into_iter()
                                .map(|(line, _)| line)
                                .collect::<Vec<_>>()
                                .join(" · ")
                        )
                    }
                }
                Check::Secrets => {
                    let count = prepared.file_count();
                    let noun = if count == 1 { "file" } else { "files" };
                    format!("Checked {count} {noun} for keys and passwords.")
                }
            }
        };
        let id = format!("store-publish-check-{check:?}");
        div()
            .id(id.clone())
            .debug_selector(move || id.clone())
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .child(
                div()
                    .flex_none()
                    .size(px(t.metrics.symbol_toolbar))
                    .rounded_full()
                    .bg(ink(color, t.ink.tint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if checking {
                        self.check_spinner(page)
                    } else {
                        self.kit()
                            .symbol(symbol, t.metrics.symbol_inline, Weight::Semibold, color)
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(t.metrics.value_column))
                    .text_role(t, Text::Label)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_color(rgb(c.muted))
                    .child(summary),
            )
            .into_any_element()
    }

    fn publish_unified_issues(
        &self,
        page: &PublishPage,
        prepared: &crate::publish::Prepared,
        problems: &[FieldProblem],
        failed: &[Check],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let plan = &prepared.plan;
        let total_failures: usize = failed
            .iter()
            .map(|check| check.failures(plan, problems))
            .sum();
        let has_failure = total_failures > 0;
        let (symbol, color) = if has_failure {
            ("xmark", c.danger)
        } else {
            ("checkmark", c.success)
        };
        let title = if failed.len() > 1 {
            format!("{} checks need a fix", failed.len())
        } else {
            match failed.first().copied() {
                Some(Check::Sandbox) => "Doesn’t run in the sandbox yet".into(),
                Some(Check::Access) => "Undeclared access in manifest.json".into(),
                Some(Check::Secrets) if !plan.blocked_findings.is_empty() => {
                    "Possible secret found".into()
                }
                _ => "Secrets need a short note".into(),
            }
        };
        let expanded = page.issues_expanded || !plan.waivable_findings.is_empty();
        let heading = div()
            .id("store-publish-issues-toggle")
            .debug_selector(|| "store-publish-issues-toggle".into())
            .role(Role::Button)
            .aria_label(title.clone())
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(t.space.sm))
            .child(
                div()
                    .flex_none()
                    .size(px(t.metrics.symbol_toolbar))
                    .rounded_full()
                    .bg(ink(color, t.ink.tint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.kit().symbol(
                        symbol,
                        t.metrics.symbol_inline,
                        Weight::Semibold,
                        color,
                    )),
            )
            .child(div().text_role(t, Text::Label).child(title))
            .child(div().flex_1())
            .child(self.kit().symbol(
                if expanded {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                t.metrics.symbol_inline,
                Weight::Medium,
                c.muted,
            ))
            .on_click(cx.listener(|v, _, _, cx| {
                if let Some(page) = &mut v.publishing {
                    page.issues_expanded = !page.issues_expanded;
                    cx.notify();
                }
            }));

        let mut detail_items: Vec<AnyElement> = Vec::new();
        if failed.contains(&Check::Sandbox) {
            let line = if failed.len() == 1 {
                "Turn this extension on and make sure it runs before you publish it."
            } else {
                "Sandbox — turn this extension on and make sure it runs."
            };
            detail_items.push(
                div()
                    .text_color(rgb(c.secondary))
                    .child(line)
                    .into_any_element(),
            );
        }
        for finding in &plan.permission_findings {
            let path = finding["path"].as_str().unwrap_or_default();
            let line = finding["line"]
                .as_u64()
                .and_then(|line| u32::try_from(line).ok())
                .unwrap_or(0);
            let reason = if let Some(needs) = finding["needs"].as_str() {
                format!(
                    "Access — undeclared {needs} access. Declare it in manifest.json or remove the call."
                )
            } else {
                finding["text"]
                    .as_str()
                    .unwrap_or("Access — undeclared access in manifest.json.")
                    .to_owned()
            };
            detail_items.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.xs))
                    .child(div().text_color(rgb(c.secondary)).child(reason))
                    .children(
                        (!path.is_empty()).then(|| self.finding_code_inset(prepared, path, line)),
                    )
                    .into_any_element(),
            );
        }
        for finding in &plan.blocked_findings {
            let path = finding["path"].as_str().unwrap_or_default();
            let line = finding["line"]
                .as_u64()
                .and_then(|line| u32::try_from(line).ok())
                .unwrap_or(0);
            let reason = finding["text"]
                .as_str()
                .unwrap_or("Secrets — remove possible keys or passwords before publishing.")
                .to_owned();
            detail_items.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.xs))
                    .child(div().text_color(rgb(c.secondary)).child(reason))
                    .children(
                        (!path.is_empty()).then(|| self.finding_code_inset(prepared, path, line)),
                    )
                    .into_any_element(),
            );
        }
        for finding in &plan.waivable_findings {
            detail_items.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.xs))
                    .child(self.finding_code_inset(prepared, &finding.path, finding.line))
                    .child(self.publish_field(
                        page,
                        Field::Waiver(finding.key()),
                        "Why it’s safe",
                        None,
                        page.phase == PublishPhase::Editing,
                    ))
                    .into_any_element(),
            );
        }

        let actions = div()
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .when(expanded, |d| d.pt(px(t.space.xs)))
            .child(
                self.kit()
                    .button(
                        "store-fix-with-agent",
                        "Fix with Agent",
                        Button::Neutral,
                        Some("sparkles"),
                        None,
                    )
                    .debug_selector(|| "store-fix-with-agent".into())
                    .h(px(t.metrics.field))
                    .on_click(cx.listener(|v, _, _, cx| v.open_publish_agent(cx))),
            );

        div()
            .id("store-publish-issues")
            .debug_selector(|| "store-publish-issues".into())
            .flex()
            .flex_col()
            .gap(px(t.space.sm))
            .p(px(t.space.sm))
            .corner(t, t.radius.nested(t.radius.xl, t.space.xs))
            .bg(ink(
                if has_failure { c.danger } else { c.success },
                t.translucency.hover,
            ))
            .child(heading)
            .when(expanded, |d| {
                d.child(
                    div()
                        .id("store-publish-issues-details")
                        .debug_selector(|| "store-publish-issues-details".into())
                        .flex()
                        .flex_col()
                        .gap(px(t.space.xs))
                        .children(detail_items),
                )
            })
            .child(actions)
            .into_any_element()
    }

    fn finding_code_inset(
        &self,
        prepared: &crate::publish::Prepared,
        path: &str,
        line: u32,
    ) -> Div {
        let t = &self.tokens;
        let location = if line > 0 {
            format!("{path}:{line}")
        } else {
            path.to_owned()
        };
        let code = prepared.source_line(path, line).map_or_else(
            || location.clone(),
            |source| format!("{location}  {source}"),
        );
        div()
            .px(px(t.space.sm))
            .py(px(t.space.xs))
            .corner(t, t.radius.nested(t.radius.xl, t.space.sm))
            .bg(rgb(t.colors.window))
            .child(self.version_text(code).truncate())
    }

    fn publish_agent_sidebar(
        &self,
        page: &PublishPage,
        animated_width: f32,
        target_width: f32,
        body_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let rect = pm_shell::layout::Rect {
            x: 0.,
            y: 0.,
            w: target_width,
            h: body_height,
        };
        let panel_body = self
            .slot_owner
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .and_then(|owner| owner.update(cx, |v, cx| v.store_agent_panel(rect, window, cx)));
        #[cfg(test)]
        let panel_body = panel_body.or_else(|| {
            page.test_agent_view.as_ref().map(|view| {
                let inner_h = (body_height - t.metrics.header).max(0.);
                div()
                    .relative()
                    .w_full()
                    .h(px(inner_h))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(view.clone())
                    .into_any_element()
            })
        });
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.xs))
            .h(px(t.metrics.header))
            .px(px(t.space.md))
            .child(self.kit().symbol(
                "sparkles",
                t.metrics.symbol_inline,
                Weight::Medium,
                c.accent_text,
            ))
            .child(div().text_role(t, Text::Label).child("Agent"))
            .child(div().flex_1())
            .child(
                self.kit()
                    .button(
                        "store-agent-sidebar-close",
                        "",
                        Button::Quiet,
                        Some("xmark"),
                        None,
                    )
                    .size(px(t.metrics.control))
                    .p(px(0.))
                    .debug_selector(|| "store-agent-sidebar-close".into())
                    .aria_label("Close Agent")
                    .on_click(cx.listener(|v, _, _, cx| v.close_publish_agent(cx))),
            );
        let body = panel_body.unwrap_or_else(|| {
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(c.muted))
                .child("Starting Agent…")
                .into_any_element()
        });
        div()
            .flex()
            .flex_none()
            .h_full()
            .child(div().w(px(t.metrics.border)).bg(rgb(c.separator)))
            .child(
                div()
                    .id("store-publish-agent-sidebar")
                    .debug_selector(|| "store-publish-agent-sidebar".into())
                    .flex()
                    .flex_none()
                    .w(px(animated_width))
                    .h_full()
                    .overflow_hidden()
                    .bg(rgb(c.panel))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .w(px(target_width))
                            .h_full()
                            .child(header)
                            .child(self.kit().separator())
                            .child(body),
                    ),
            )
            .into_any_element()
    }

    fn publish_preview(
        &self,
        page: &PublishPage,
        prepared: &crate::publish::Prepared,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = &self.tokens;
        let c = &t.colors;
        let draft = &page.draft;
        let card_pad = if page.list_preview {
            t.space.md
        } else {
            t.space.xxl
        };
        let content_width = (width - 2. * (t.space.xxl + card_pad + t.metrics.border)).max(0.);
        let maker = prepared
            .plan
            .coordinate
            .split('/')
            .next()
            .unwrap_or_default();
        let kind = kind_label(&draft.category);
        let name = if draft.name.trim().is_empty() {
            "Extension name"
        } else {
            &draft.name
        };
        let mock_get = self
            .button("store-preview-get", "Get", true, !page.list_preview)
            .rounded_full();
        let preview = if page.list_preview {
            let tile_width = self
                .row_preview_width()
                .min((content_width * 0.35).max(80.));
            self.list_row(
                "store-publish-preview-row",
                self.preview_tile(&page.id, page.icon.clone(), tile_width),
                name,
                &draft.tagline,
                div().child(format!("{kind} · {maker}")),
                div().child("0 installs"),
                mock_get.into_any_element(),
            )
            .into_any_element()
        } else {
            let (trust, symbol, color, passed) = match prepared.plan.sandbox {
                SandboxState::Passed => ("Runs in the sandbox", "checkmark.shield", c.success, true),
                SandboxState::FullAccess => {
                    ("Needs full access", "exclamationmark.shield", c.warning, true)
                }
                _ => (
                    "Sandbox check needs a fix. Nobody sees this page until it passes.",
                    "exclamationmark.shield",
                    c.danger,
                    false,
                ),
            };
            let about = prepared
                .plan
                .first_publish
                .then_some(draft.notes.as_str())
                .filter(|notes| !notes.trim().is_empty() && notes.trim() != draft.tagline.trim());
            let hero_size = self.hero_size().min((content_width * 0.22).max(48.));
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.xl))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.xl))
                        .pb(px(t.space.xs))
                        .child(self.icon_well(&page.id, page.icon.clone(), hero_size))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.))
                                .gap(px(t.space.hair))
                                .child(
                                    div()
                                        .truncate()
                                        .text_role(t, Text::Display)
                                        .child(name.to_owned()),
                                )
                                .when(!draft.tagline.trim().is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_role(t, Text::Reading)
                                            .text_color(rgb(c.secondary))
                                            .child(draft.tagline.clone()),
                                    )
                                })
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(rgb(c.muted))
                                        .child(format!("by {maker} · {kind}")),
                                ),
                        )
                        .child(mock_get),
                )
                .child(self.preview_tile(&page.id, page.icon.clone(), content_width))
                .children(about.map(|notes| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.xs))
                        .child(div().text_role(t, Text::Heading).child("About"))
                        .child(
                            div()
                                .text_role(t, Text::Reading)
                                .text_color(rgb(c.secondary))
                                .child(notes.to_owned()),
                        )
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.sm))
                        .min_w(px(0.))
                        .child(
                            div()
                                .size(px(t.metrics.control))
                                .flex_none()
                                .corner(t, t.radius.md)
                                .bg(ink(color, t.ink.tint))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(self.kit().symbol(
                                    symbol,
                                    t.metrics.symbol_inline,
                                    Weight::Semibold,
                                    color,
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .when(passed, |d| d.text_role(t, Text::Label))
                                .when(!passed, |d| d.text_color(rgb(c.muted)))
                                .child(trust),
                        ),
                )
                .into_any_element()
        };
        let segments = if let Some(segments) = &page.segments {
            segments.clone().into_any_element()
        } else {
            div()
                .flex()
                .children(
                    [("Your page", false), ("In the list", true)].map(|(label, list)| {
                        self.kit()
                            .button(label, label, Button::Quiet, None, None)
                            .when(page.list_preview == list, |d| d.bg(rgb(c.fill_strong)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(page) = &mut v.publishing {
                                    page.list_preview = list;
                                    cx.notify();
                                }
                            }))
                    }),
                )
                .into_any_element()
        };
        div()
            .id("store-publish-preview")
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scroll()
            .p(px(t.space.xxl))
            .bg(rgb(c.viewer))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pb(px(t.space.lg))
                    .child(segments),
            )
            .child(
                div()
                    .p(px(card_pad))
                    .corner(t, t.radius.xl)
                    .overflow_hidden()
                    .bg(rgb(c.window))
                    .border_color(rgb(c.separator))
                    .border(px(t.metrics.border))
                    .child(preview),
            )
    }
}

#[cfg(test)]
impl PublishPage {
    pub(super) fn fixture(profile: &Path, failed: bool, in_list: bool, progress: bool) -> Self {
        let prepared = Arc::new(crate::publish::store_publish_fixture(profile, failed));
        let mut page = Self::new("spectrum".into(), "Spectrum".into());
        page.draft = Draft::for_plan(&prepared.plan);
        page.draft.notes = "Apply it to a layer to spread edges into a spectrum.".into();
        page.prepared = Some(prepared);
        page.saved = true;
        page.list_preview = in_list;
        page.phase = if progress {
            PublishPhase::Publishing
        } else {
            PublishPhase::Editing
        };
        page
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn store_publish_check_count_controls_submission() {
    let root = tempfile::tempdir().unwrap();
    let page = PublishPage::fixture(root.path(), true, false, false);
    let plan = &page.prepared.as_ref().unwrap().plan;
    let problems = page.draft.problems(plan);
    assert!(page.draft.form(plan).is_err());
    assert_eq!(Check::Sandbox.failures(plan, &problems), 1);
    assert_eq!(Check::Access.failures(plan, &problems), 1);
    assert_eq!(Check::Secrets.failures(plan, &problems), 0);
    assert!(PublishPhase::Editing.closable());
    assert!(!PublishPhase::Publishing.closable());
    let prompt = publish_fix_prompt("Spectrum", "spectrum", plan, &problems);
    assert!(prompt.contains("Spectrum"));
    assert!(prompt.contains("sandbox"));
    assert!(prompt.contains("index.ts:1"));
}
