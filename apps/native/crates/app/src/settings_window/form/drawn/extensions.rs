//! Settings › Panels & Effects: the kinds, and a row for each extension.
use super::*;

/// The mark of the extension whose page is shown.
const HERO: f32 = 32.;

/// A kind's lit tile at a mark's size. Its picture's room for the shadow
/// stands outside the mark's place.
pub(super) fn tile(id: &str, t: &Tokens) -> Option<Div> {
    let (side, room) = (t.settings.app_icon, t.settings.app_icon_gap - t.space.sm);
    let tile = pm_shell::settings_window::tile(id, side, t)?;
    let out = (pm_shell::settings_window::tile_image_size(f64::from(side)).0 as f32 - side) / 2.;
    Some(div().flex_none().size(px(side)).mr(px(room)).child(tile.ml(px(-out)).mt(px(-out))))
}

impl Draw<'_, '_> {
    /// The list's rows are published forty at a time around what is seen;
    /// the room of the others stands before and after them.
    pub(super) fn list(&mut self, node: &Node) -> AnyElement {
        let (of, generation, id) = (self.form.of, self.generation, node.id);
        let rule = self.t.metrics.border;
        let step = metadata(node)["rowHeight"].as_f64().unwrap_or(44.) as f32 + rule;
        let count = node.props.get("count").and_then(Value::as_u64).unwrap_or(0);
        let start = node.props.get("range").and_then(|range| range[0].as_u64()).unwrap_or(0);
        let end = start + node.children.len() as u64;
        let mut list = div()
            .id(("settings-list", id))
            .flex()
            .flex_col()
            .role(Role::List)
            .aria_label(label(node).to_owned())
            .child(div().flex_none().h(px((start as f32 * step - rule).max(0.))));
        for (i, &child) in node.children.iter().enumerate() {
            let inset = px(self.t.settings.row_inset);
            let line = div().flex_none().mx(inset).h(px(rule));
            list = list
                .when(start + i as u64 > 0, |d| d.child(line.bg(rgb(self.t.colors.hairline))))
                .child(self.node(child));
        }
        let (scroll, owner) = (self.form.scroll.clone(), self.cx.weak_entity());
        list.child(div().flex_none().h(px(count.saturating_sub(end) as f32 * step)))
            .on_prepaint(move |info, _, cx| {
                let seen = scroll.bounds();
                let row = |y: Pixels| (f32::from(y - info.bounds.top()) / step).clamp(0., count as f32);
                let (first, last) = (row(seen.top()) as u64, row(seen.bottom()).ceil() as u64);
                if first < last && (first < start || last > end) {
                    let owner = owner.clone();
                    cx.defer(move |cx| {
                        let range = EventDetail { range: Some((first as usize, last as usize)), ..Default::default() };
                        let _ = owner.update(cx, |owner, cx| {
                            if owner.form_node(of, generation, id).is_some() {
                                owner.form_event(of, id, "rangechange", range, cx);
                            }
                        });
                    });
                }
            })
            .into_any_element()
    }

    /// Its mark, its name over what is said of it, and what is done to it.
    /// The name opens its page.
    pub(super) fn extension(&mut self, node: &Node) -> AnyElement {
        let (of, generation, t) = (self.form.of, self.generation, self.t);
        let (s, meta) = (t.settings, metadata(node));
        let hero = meta["extensionHero"] == true;
        let panel = meta["panelPreview"].as_str().filter(|_| !hero);
        let part = |id: &Id| self.surface.node(*id);
        let opens = node.children.iter().filter_map(part).find(|n| layout(n) == "nameButton").map(|n| n.id);
        let mut row = div()
            .id(("settings-extension", node.id))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(s.app_icon_gap))
            .px(px(s.row_inset))
            .py(px(if hero { s.row_inset } else { 0. }))
            .when(!hero, |d| d.h(px(if panel.is_some() { 66. } else { 44. })))
            .child(match panel {
                Some(id) => self.panel_picture(id),
                None => self.badge(meta, hero),
            });
        let Some(opens) = opens else {
            // Its own page: the copy, then its switch.
            for (i, &child) in node.children.iter().enumerate() {
                row = row.child(div().min_w_0().when(i == 0, |d| d.flex_1()).child(self.node(child)));
            }
            return row.into_any_element();
        };
        let line = |words: String| {
            div().w_full().overflow_hidden().whitespace_nowrap().text_fade(px(t.space.lg)).child(words)
        };
        let mut copy = div()
            .id(("settings-extension-name", node.id))
            .flex_1()
            .min_w_0()
            .child(line(label(node).to_owned()))
            .on_click(self.cx.listener(move |owner, _, _, cx| {
                owner.form_control(of, generation, opens, Kind::Push, Value::Null, cx);
            }));
        let mut done = vec![];
        for child in node.children.iter().filter_map(part).filter(|n| n.id != opens) {
            match layout(child) {
                style @ ("secondary" | "error") => {
                    let ink = if style == "error" { t.colors.danger } else { t.colors.muted };
                    let said = line(text(self.surface, child));
                    copy = copy.child(said.text_size(px(t.text_size.sm)).text_color(rgb(ink)));
                }
                _ => done.push(child.id),
            }
        }
        row = row.child(copy);
        for id in done {
            row = row.child(div().flex_none().child(self.node(id)));
        }
        row.role(Role::ListItem).aria_label(label(node).to_owned()).into_any_element()
    }

    /// The letter it goes by, on its kind's colour.
    fn badge(&self, meta: &Value, hero: bool) -> Div {
        let (t, s) = (self.t, self.t.settings);
        let (ground, ink) = pm_design::settings::extension_badge(meta["extensionCategory"].as_str().unwrap_or(""));
        let side = if hero { HERO } else { s.app_icon };
        // The lit tiles' corner; the larger one's goes with its card's.
        let radius = if hero { t.radius.nested(s.group_radius, s.row_inset) } else { side * 6. / 22. };
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .rounded(px(radius))
            .bg(rgb(ground))
            .text_color(rgb(ink))
            .text_size(px(if hero { t.text_size.lg } else { t.text_size.xs }))
            .font_weight(FontWeight(if hero { s.header_weight } else { s.heading_weight }))
            .child(meta["extensionBadge"].as_str().unwrap_or_default().to_owned())
    }

    /// Nothing to list: what there isn't, then why.
    pub(super) fn empty(&mut self, node: &Node) -> AnyElement {
        let t = self.t;
        let mut page = div().flex().flex_col().items_center().text_center().gap(px(t.space.xs)).py(px(t.space.xxl));
        for (i, &child) in node.children.iter().enumerate() {
            page = page.child(div().when(i > 0, |d| d.text_color(rgb(t.colors.muted))).child(self.node(child)));
        }
        page.into_any_element()
    }
}
