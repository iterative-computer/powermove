//! Home's Notices: invites waiting for an answer, then what happened, newest
//! first, in place of the projects.
use super::*;
use crate::collab::{self, avatars::of, notices::{self, Go}};
use pm_cloud_client::wire::Uuid;
use pm_shell::avatar::{self, Avatar};

/// Lines of prose are no longer than this.
const LINE: f32 = 720.;

impl ProjectLibrary {
    /// One line and what can be done about it.
    fn notice_row(
        &self,
        kit: &Kit,
        id: String,
        who: Option<Avatar>,
        (text, fresh): (String, bool),
        when: String,
        action: Option<Stateful<Div>>,
    ) -> Stateful<Div> {
        let t = &kit.t;
        let label = format!("{text} {when}");
        div()
            .id(SharedString::from(id))
            .role(Role::ListItem)
            .aria_label(label)
            .flex()
            .items_center()
            .gap(px(t.space.lg))
            .min_h(px(t.metrics.row + t.space.lg))
            .py(px(t.space.sm))
            // Everybody's stands in one column; what nobody did keeps its place.
            .child(match who {
                Some(who) => avatar::element(&who, t.metrics.control).into_any_element(),
                None => div().flex_none().size(px(t.metrics.control)).into_any_element(),
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(t.space.hair))
                    .child(
                        div()
                            .text_role(t, Text::Body)
                            .text_color(rgb(if fresh { t.colors.text } else { t.colors.secondary }))
                            .child(text),
                    )
                    .child(
                        div()
                            .text_role(t, Text::Caption)
                            .text_color(rgb(t.colors.muted))
                            .child(when),
                    ),
            )
            .children(action.map(|action| div().flex_none().child(action)))
    }
    pub(super) fn notices_body(&self, kit: &Kit, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let t = &kit.t;
        let lists = collab::lists(cx).cloned().unwrap_or_default();
        let known = notices::known(&lists.notices);
        if known.is_empty() && lists.invites.is_empty() {
            return div()
                .id("home-notices-empty")
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .pb(px(t.metrics.toolbar * 2.))
                .child(kit.empty_state(
                    "bell.fill",
                    "No notices",
                    "Invites, and what happens in the workspaces you’re in, are listed here.",
                ))
                .into_any_element();
        }
        let mut rows: Vec<Stateful<Div>> = vec![];
        for invite in &lists.invites {
            let id = invite.id.to_string();
            let review = kit
                .button(format!("invite-{id}"), "Review…", Button::Neutral, None, None)
                .on_click(cx.listener(move |v, _, _, cx| v.review_invite(id.clone(), cx)));
            let when = format!("Invited {}", ago(Some(invite.created_at.0), now));
            let text = (notices::invite(invite), true);
            rows.push(self.notice_row(kit, format!("notice-{}", invite.id), Some(of(invite.from.avatar.as_ref())), text, when, Some(review)));
        }
        for (notice, text) in known {
            let asked = notice.detail.project.as_ref().zip(notice.detail.render.as_ref());
            let asked = asked.and_then(|(project, render)| {
                Some((Uuid::new(project.id.clone())?, render.id.clone()))
            });
            let action = notices::go(&notice.kind, &notice.detail).map(|(label, go)| {
                kit.button(format!("notice-go-{}", notice.id), label, Button::Neutral, None, None)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let command = match go {
                            Go::Macs => "approvedMacs",
                            Go::Account => "settings",
                            Go::Render => return v.review_render(asked.clone(), cx),
                        };
                        (v.sink)(Outbound::Command(command), cx)
                    }))
            });
            let when = ago(Some(notice.created_at.0), now);
            let text = (text, notice.read_at.is_none());
            rows.push(self.notice_row(kit, format!("notice-{}", notice.id), notice.detail.person.as_ref().map(|who| of(who.avatar.as_ref())), text, when, action));
        }
        div()
            .id("home-notices-list")
            .flex_1()
            .overflow_y_scroll()
            .px(px(INSET))
            .pb(px(t.space.xxl))
            .role(Role::List)
            .aria_label("Notices")
            .child(div().flex().flex_col().max_w(px(LINE)).children(rows))
            .into_any_element()
    }
    /// The first open invite, as one quiet line over the projects.
    pub(super) fn invite_line(&self, kit: &Kit, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let t = &kit.t;
        let invite = collab::lists(cx)?.invites.first()?.clone();
        let (text, id) = (notices::invite(&invite), invite.id.to_string());
        Some(
            div()
                .id("home-invite")
                .debug_selector(|| "home-invite".into())
                .flex()
                .min_w(px(0.))
                .gap(px(t.space.sm))
                .text_role(t, Text::Body)
                .role(Role::Button)
                .aria_label(format!("{text} Review…"))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_color(rgb(t.colors.secondary))
                        .child(text),
                )
                .child(div().flex_none().text_color(rgb(t.colors.accent)).child("Review…"))
                .on_click(cx.listener(move |v, _, _, cx| v.review_invite(id.clone(), cx))),
        )
    }
    fn review_render(&mut self, asked: Option<(Uuid, Uuid)>, cx: &mut Context<Self>) {
        let (Some(window), Some((project, render))) = (self.parent(), asked) else {
            return;
        };
        let at = collab::person::At { window, tokens: self.tokens.clone() };
        cx.defer(move |cx| collab::render_sheet::open(&project, &render, at, cx));
    }
    fn review_invite(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(window) = self.parent() else {
            return;
        };
        let (tokens, this) = (self.tokens.clone(), cx.entity().downgrade());
        cx.defer(move |cx| {
            collab::invite_sheet::open(&id, &window, &tokens, cx, move |place, cx| {
                let _ = this.update(cx, |v, cx| v.set_place(place, cx));
            });
        });
    }
}
