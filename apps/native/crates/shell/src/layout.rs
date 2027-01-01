//! Workspace geometry. The bottom dock may span the right column too.
use pm_design::{Tokens, workspace::*};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
/// `area` less `holes`, as horizontal bands of rectangles.
pub fn outside(area: Rect, holes: &[Rect]) -> Vec<Rect> {
    let mut edges = vec![area.y, area.y + area.h];
    for h in holes {
        edges.extend([h.y, h.y + h.h]);
    }
    edges.retain(|y| *y >= area.y && *y <= area.y + area.h);
    edges.sort_by(f32::total_cmp);
    edges.dedup();
    let mut out = vec![];
    for band in edges.windows(2) {
        let (top, bottom) = (band[0], band[1]);
        if bottom <= top {
            continue;
        }
        let mut cuts: Vec<(f32, f32)> = holes
            .iter()
            .filter(|h| h.y <= top && h.y + h.h >= bottom)
            .map(|h| (h.x.max(area.x), (h.x + h.w).min(area.x + area.w)))
            .filter(|(a, b)| b > a)
            .collect();
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut x = area.x;
        for (a, b) in cuts.into_iter().chain([(area.x + area.w, area.x + area.w)]) {
            if a > x {
                out.push(Rect {
                    x,
                    y: top,
                    w: a - x,
                    h: bottom - top,
                });
            }
            x = x.max(b);
        }
    }
    out
}
impl Rect {
    pub fn intersection(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self {
            x,
            y,
            w: ((self.x + self.w).min(other.x + other.w) - x).max(0.),
            h: ((self.y + self.h).min(other.y + other.h) - y).max(0.),
        }
    }
    /// Its first or second half, `gap` apart: left and right when `across`,
    /// else top and bottom.
    pub fn half(self, second: bool, across: bool, gap: f32) -> Self {
        let (w, h) = (((self.w - gap) / 2.).max(0.), ((self.h - gap) / 2.).max(0.));
        let from = if second { 1. } else { 0. };
        if across {
            Self { x: self.x + from * (self.w - w), w, ..self }
        } else {
            Self { y: self.y + from * (self.h - h), h, ..self }
        }
    }
    /// What is left of it, `gap` clear of `other`: the largest part on one
    /// side of that.
    pub fn beside(self, other: Self, gap: f32) -> Self {
        let over = self.intersection(other);
        if over.w <= 0. || over.h <= 0. {
            return self;
        }
        let (right, bottom) = (self.x + self.w, self.y + self.h);
        let (x, y) = (other.x + other.w + gap, other.y + other.h + gap);
        [
            Self { h: other.y - gap - self.y, ..self },
            Self { y, h: bottom - y, ..self },
            Self { w: other.x - gap - self.x, ..self },
            Self { x, w: right - x, ..self },
        ]
        .into_iter()
        .filter(|r| r.w > 0. && r.h > 0.)
        .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
        .unwrap_or(self)
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub tabs: Vec<String>,
    pub active: usize,
    pub size: Option<f32>,
    /// Folded to its header (a double-click on the header, as in the
    /// original app); remembered with the workspace.
    #[serde(default)]
    pub collapsed: bool,
}
impl Group {
    pub fn active(&self) -> &str {
        &self.tabs[self.active.min(self.tabs.len() - 1)]
    }
}
/// A tab with a longer title gives way down to this, and no further: then
/// the strip scrolls.
pub const MIN_TAB_WIDTH: f32 = 72.;

/// Widths in tab order. The caller reserves space for gaps and header tools.
pub struct TabTrack {
    pub widths: Vec<f32>,
    pub scroll: f32,
}

impl TabTrack {
    /// Shares `available` between tabs of these natural widths: each its own
    /// width while they all fit, else the longest give way first, all to the
    /// same width. Which tab shows makes no difference, so showing another
    /// never moves a tab.
    pub fn new(available: f32, natural: &[f32]) -> Self {
        let floor: f32 = natural.iter().map(|w| w.min(MIN_TAB_WIDTH)).sum();
        let available = available.max(0.);
        let mut widths = natural.to_vec();
        let mut shortest: Vec<_> = (0..widths.len()).collect();
        shortest.sort_by(|&a, &b| widths[a].total_cmp(&widths[b]));
        let mut left = available;
        for (index, &i) in shortest.iter().enumerate() {
            let share = left / (widths.len() - index) as f32;
            widths[i] = widths[i].min(share.max(MIN_TAB_WIDTH));
            left -= widths[i];
        }
        Self {
            widths,
            scroll: (floor - available).max(0.),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dock {
    pub id: String,
    pub size: Option<f32>,
    pub groups: Vec<Group>,
    #[serde(default)]
    pub collapsed: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    /// Fluid height bases keyed by the first panel in each group.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub flex_bases: BTreeMap<String, f32>,
    pub version: u32,
    pub workspace: String,
    pub docks: Vec<Dock>,
    /// When true, the `"bottom"` dock spans the full window width (`bounds.w`),
    /// running under `"right"` too (After Effects timeline geometry), while
    /// `"right"` stops above `"bottom"` just like `"left"` and `"center"`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub full_width_bottom: bool,
    /// Docks whose groups lay out horizontally side-by-side instead of
    /// stacking vertically (e.g. `"bottom"` for `Timeline | Mixer` or
    /// `"center"` for `Viewer | Scopes`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub horizontal_docks: Vec<String>,
    /// Nested horizontal split bands inside vertical docks: maps a group's
    /// first panel id -> band key. Consecutive groups in the same vertical
    /// dock with the same band key share one horizontal row (e.g. After
    /// Effects' `Info | Audio` side-by-side in the right dock).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub row_groups: BTreeMap<String, String>,
    /// Relative widths for manually resized panels sharing a row.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub row_widths: BTreeMap<String, f32>,
    /// Where each closed panel sat in a workspace someone made, so showing it
    /// again puts it back there (a pane hidden and shown from a toolbar toggle
    /// returns to its place). Built-in workspaces send panels to their home.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub closed: BTreeMap<String, ClosedPlace>,
}
/// A closed panel's place: its dock, its stack (or the slot it filled alone)
/// and the sizes it had.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClosedPlace {
    pub dock: String,
    pub dock_size: Option<f32>,
    pub group: usize,
    /// Its tab slot, when it shared a stack; none when it was the stack.
    pub tab: Option<usize>,
    pub size: Option<f32>,
}
fn is_false(b: &bool) -> bool {
    !*b
}
impl Default for Layout {
    fn default() -> Self {
        Self {
            flex_bases: BTreeMap::new(),
            version: 1,
            workspace: crate::workspace::FALLBACK.into(),
            docks: Vec::new(),
            full_width_bottom: false,
            horizontal_docks: Vec::new(),
            row_groups: BTreeMap::new(),
            row_widths: BTreeMap::new(),
            closed: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Placement {
    pub dock: usize,
    pub group: usize,
    pub rect: Rect,
}
#[derive(Clone, Debug)]
pub struct Divider {
    pub dock: usize,
    pub group: Option<usize>,
    pub horizontal: bool,
    pub rect: Rect,
}
#[derive(Clone, Debug, Default)]
pub struct Geometry {
    pub side_docks: std::collections::BTreeMap<usize, Rect>,
    pub panels: Vec<Placement>,
    pub dividers: Vec<Divider>,
    /// The tabs (or the lone title) each header shows, as drawn: per
    /// `(dock, group)`, `(tab index, left, right)` in window points. The
    /// shell fills it as it draws the headers; a drop over a header lands
    /// at the tab the pointer is on. Empty, the header is shared evenly.
    pub tabs: std::collections::HashMap<(usize, usize), Vec<(usize, f32, f32)>>,
}
impl Geometry {
    pub(crate) fn next_group(&self, dock: usize, group: usize) -> Option<usize> {
        self.panels
            .iter()
            .filter(|p| p.dock == dock && p.group > group)
            .map(|p| p.group)
            .min()
    }

    /// Window-space header geometry, shared by painting and docking hit tests.
    pub fn header_rect(&self, p: &Placement, t: &Tokens) -> Rect {
        let mut header = Rect {
            h: t.metrics.header.min(p.rect.h),
            ..p.rect
        };
        // Tiny/folded bodies retain their natural header placement.
        if p.rect.h < 2. * header.h {
            return header;
        }
        if let Some(viewport) = self.side_docks.get(&p.dock) {
            let end = self
                .panels
                .iter()
                .filter(|next| next.dock == p.dock && next.group > p.group)
                .min_by_key(|next| next.group)
                .map_or(p.rect.y + p.rect.h, |next| next.rect.y);
            header.y = p.rect.y.max(viewport.y).min(end - header.h);
        }
        header
    }

    /// Bubble-only wheel routing: inner scroll views have first refusal. The
    /// dock's divider grab extends past its viewport into the edge gutter.
    pub fn wheel_dock(&self, x: f32, y: f32, reach: f32) -> Option<usize> {
        self.side_docks
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(di, _)| *di)
            .or_else(|| {
                self.dividers.iter().find_map(|d| {
                    if d.horizontal || d.group.is_some() {
                        return None;
                    }
                    let viewport = self.side_docks.get(&d.dock)?;
                    let hit = Rect {
                        x: d.rect.x - reach,
                        w: d.rect.w + 2. * reach,
                        y: viewport.y,
                        h: viewport.h,
                    };
                    hit.contains(x, y).then_some(d.dock)
                })
            })
    }
}

fn dock_for(id: &str, g: Group) -> Dock {
    dock(id, Some(DEFAULT_RIGHT), vec![g])
}
fn group(ids: &[&str], size: Option<f32>) -> Group {
    Group {

        tabs: ids.iter().map(|s| s.to_string()).collect(),
        active: 0,
        size,
        collapsed: false,
    }
}
fn dock(id: &str, size: Option<f32>, groups: Vec<Group>) -> Dock {
    Dock {
        id: id.into(),
        size,
        groups,
        collapsed: false,
    }
}
impl Layout {
    /// Whether `id` is a workspace Powermove ships, with its own preset layout.
    pub fn has_preset(id: &str) -> bool {
        id == "powermove" || crate::workspace::preset(id).is_some()
    }
    /// A built-in workspace's layout (the design one for any other id).
    pub fn preset(id: &str) -> Self {
        crate::workspace::layout(
            &crate::workspace::preset(id)
                .or_else(|| crate::workspace::preset(crate::workspace::FALLBACK))
                .unwrap_or_default(),
        )
    }

    /// Exports the complete layout tree as JSON, preserving all docks,
    /// groups (`tabs`, `active`, `size`, `collapsed`), `flex_bases`,
    /// `full_width_bottom`, and `workspace`.
    pub fn to_full_spec(&self) -> serde_json::Value {
        let docks: Vec<serde_json::Value> = self
            .docks
            .iter()
            .map(|d| {
                let groups: Vec<serde_json::Value> = d
                    .groups
                    .iter()
                    .map(|g| {
                        let mut obj = serde_json::json!({
                            "tabs": g.tabs,
                            "active": g.active,
                            "size": g.size,
                            "collapsed": g.collapsed,
                        });
                        if let Some(first) = g.tabs.first()
                            && let Some(rg) = self.row_groups.get(first)
                        {
                            obj["rowGroup"] = serde_json::json!(rg);
                        }
                        obj
                    })
                    .collect();
                let mut dock_json = serde_json::json!({
                    "id": d.id,
                    "size": d.size,
                    "collapsed": d.collapsed,
                    "groups": groups,
                });
                if self.horizontal_docks.iter().any(|h| h == &d.id) {
                    dock_json["direction"] = serde_json::json!("horizontal");
                }
                dock_json
            })
            .collect();
        let mut spec = serde_json::json!({
            "version": self.version,
            "workspace": self.workspace,
            "full_width_bottom": self.full_width_bottom,
            "flex_bases": self.flex_bases,
            "docks": docks,
        });
        if !self.horizontal_docks.is_empty() {
            spec["horizontalDocks"] = serde_json::json!(self.horizontal_docks);
        }
        if !self.row_groups.is_empty() {
            spec["rowGroups"] = serde_json::json!(self.row_groups);
        }
        if !self.row_widths.is_empty() {
            spec["rowWidths"] = serde_json::json!(self.row_widths);
        }
        spec
    }

    /// Atomically applies a full or partial layout spec JSON onto `self`.
    /// Accepts both `groups` and v1 `panels` dock formats, as well as both
    /// `full_width_bottom` and `fullWidthBottom` / `bottom_spans_right`.
    pub fn apply_full_spec(&mut self, spec: &serde_json::Value) -> Result<(), String> {
        let obj = spec
            .as_object()
            .ok_or_else(|| "Layout spec must be a JSON object".to_owned())?;
        let mut next = self.clone();
        if let Some(version) = obj.get("version") {
            let v = version
                .as_u64()
                .ok_or_else(|| "Layout version must be an integer".to_owned())?;
            if v != 1 {
                return Err(format!("Unsupported shell layout version: {v}"));
            }
            next.version = 1;
        }
        if let Some(ws) = obj.get("workspace") {
            if let Some(s) = ws.as_str() {
                if !s.trim().is_empty() {
                    next.workspace = s.trim().to_owned();
                }
            } else if let Some(s) = ws.get("id").and_then(serde_json::Value::as_str)
                && !s.trim().is_empty()
            {
                next.workspace = s.trim().to_owned();
            } else {
                return Err("Layout must be a string or { id }".to_owned());
            }
        }
        if let Some(fwb) = obj
            .get("full_width_bottom")
            .or_else(|| obj.get("fullWidthBottom"))
            .or_else(|| obj.get("bottom_spans_right"))
        {
            next.full_width_bottom = fwb
                .as_bool()
                .ok_or_else(|| "full_width_bottom must be a boolean".to_owned())?;
        }
        if let Some(bases) = obj.get("flex_bases").or_else(|| obj.get("flexBases")) {
            let map = bases
                .as_object()
                .ok_or_else(|| "flex_bases must be an object".to_owned())?;
            let mut next_bases = BTreeMap::new();
            for (k, v) in map {
                let n = v
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.)
                    .ok_or_else(|| format!("Invalid flex_bases value for {k}"))?;
                next_bases.insert(k.clone(), n as f32);
            }
            next.flex_bases = next_bases;
        }
        if let Some(hd) = obj
            .get("horizontalDocks")
            .or_else(|| obj.get("horizontal_docks"))
            .and_then(serde_json::Value::as_array)
        {
            next.horizontal_docks = hd
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                .collect();
        }
        if let Some(rg) = obj
            .get("rowGroups")
            .or_else(|| obj.get("row_groups"))
            .and_then(serde_json::Value::as_object)
        {
            next.row_groups = rg
                .iter()
                .filter_map(|(k, v)| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| (k.clone(), s.to_owned()))
                })
                .collect();
        }
        if let Some(widths) = obj.get("rowWidths") {
            next.row_widths = serde_json::from_value(widths.clone()).map_err(|e| e.to_string())?;
            if next.row_widths.values().any(|w| !w.is_finite() || *w <= 0.) {
                return Err("Row widths must be positive".into());
            }
        }
        if let Some(docks_val) = obj.get("docks") {
            let arr = docks_val
                .as_array()
                .ok_or_else(|| "docks must be an array".to_owned())?;
            let mut parsed_docks = Vec::with_capacity(arr.len());
            for dock_val in arr {
                let dock_obj = dock_val
                    .as_object()
                    .ok_or_else(|| "Each dock must be an object".to_owned())?;
                let id = dock_obj
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Dock missing id".to_owned())?
                    .to_owned();
                if let Some(dir) = dock_obj.get("direction").and_then(serde_json::Value::as_str) {
                    if dir.eq_ignore_ascii_case("horizontal") {
                        if !next.horizontal_docks.iter().any(|h| h == &id) {
                            next.horizontal_docks.push(id.clone());
                        }
                    } else if dir.eq_ignore_ascii_case("vertical") {
                        next.horizontal_docks.retain(|h| h != &id);
                    }
                }
                let size = match dock_obj.get("size") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(v) => {
                        let n = v
                            .as_f64()
                            .filter(|n| n.is_finite() && *n >= 0.)
                            .ok_or_else(|| format!("Invalid size for dock {id}"))?;
                        Some(n as f32)
                    }
                };
                let collapsed = dock_obj
                    .get("collapsed")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let groups = if let Some(groups_val) = dock_obj.get("groups") {
                    let g_arr = groups_val
                        .as_array()
                        .ok_or_else(|| format!("groups in dock {id} must be an array"))?;
                    let mut parsed_groups = Vec::with_capacity(g_arr.len());
                    for g_val in g_arr {
                        let g_obj = g_val
                            .as_object()
                            .ok_or_else(|| format!("Group in dock {id} must be an object"))?;
                        let tabs_arr = g_obj
                            .get("tabs")
                            .and_then(serde_json::Value::as_array)
                            .ok_or_else(|| format!("Group in dock {id} missing tabs"))?;
                        let mut tabs = Vec::with_capacity(tabs_arr.len());
                        for t_val in tabs_arr {
                            let tab_id = t_val
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| format!("Invalid tab id in dock {id}"))?;
                            if tab_id.eq_ignore_ascii_case("settings") {
                                return Err("settings panel is protected and cannot be docked".into());
                            }
                            tabs.push(tab_id.to_owned());
                        }
                        if tabs.is_empty() {
                            return Err(format!("Group in dock {id} cannot have empty tabs"));
                        }
                        if tabs.iter().any(|t| t == VIEWER) && tabs.len() > 1 {
                            return Err("Viewer cannot share a tab group".into());
                        }
                        let active = g_obj
                            .get("active")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0) as usize;
                        if active >= tabs.len() {
                            return Err(format!("Active tab index {active} out of range in dock {id}"));
                        }
                        let g_size = match g_obj.get("size") {
                            None | Some(serde_json::Value::Null) => None,
                            Some(v) => {
                                let n = v
                                    .as_f64()
                                    .filter(|n| n.is_finite() && *n > 0.)
                                    .ok_or_else(|| format!("Invalid group size in dock {id}"))?;
                                Some(n as f32)
                            }
                        };
                        let g_collapsed = g_obj
                            .get("collapsed")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false)
                            && !tabs.iter().any(|t| t == VIEWER);
                        if let Some(first) = tabs.first()
                            && let Some(rg) = g_obj
                                .get("rowGroup")
                                .or_else(|| g_obj.get("row_group"))
                                .and_then(serde_json::Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        {
                            next.row_groups.insert(first.clone(), rg.to_owned());
                        }
                        parsed_groups.push(Group {
                            tabs,
                            active,
                            size: g_size,
                            collapsed: g_collapsed,
                        });
                    }
                    parsed_groups
                } else if let Some(panels_val) = dock_obj.get("panels") {
                    let p_arr = panels_val
                        .as_array()
                        .ok_or_else(|| format!("panels in dock {id} must be an array"))?;
                    let mut parsed_groups: Vec<Group> = Vec::new();
                    for p_val in p_arr {
                        let (pid, p_obj) = match p_val {
                            serde_json::Value::String(s) => (s.trim(), None),
                            serde_json::Value::Object(o) => (
                                o.get("id")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or("")
                                    .trim(),
                                Some(o),
                            ),
                            _ => continue,
                        };
                        if pid.is_empty() {
                            continue;
                        }
                        if pid.eq_ignore_ascii_case("settings") {
                            return Err("settings panel is protected and cannot be docked".into());
                        }
                        let flag =
                            |k: &str| p_obj.is_some_and(|o| o.get(k) == Some(&serde_json::Value::Bool(true)));
                        let p_size = if flag("flex") {
                            None
                        } else {
                            p_obj
                                .and_then(|o| o.get("size"))
                                .and_then(serde_json::Value::as_f64)
                                .filter(|n| n.is_finite() && *n > 0.)
                                .map(|n| n as f32)
                        };
                        match parsed_groups.last_mut() {
                            Some(g) if flag("tabbed") && stacks(pid) && g.tabs.iter().all(|t| stacks(t)) => {
                                g.tabs.push(pid.to_owned());
                                if flag("active") {
                                    g.active = g.tabs.len() - 1;
                                    g.collapsed = flag("collapsed") && pid != VIEWER;
                                }
                            }
                            _ => parsed_groups.push(Group {
                                tabs: vec![pid.to_owned()],
                                active: 0,
                                size: p_size,
                                collapsed: flag("collapsed") && pid != VIEWER,
                            }),
                        }
                    }
                    parsed_groups
                } else {
                    Vec::new()
                };
                if collapsed && groups.iter().any(|g| g.tabs.iter().any(|t| t == VIEWER)) {
                    return Err("The viewer's dock cannot be collapsed".into());
                }
                parsed_docks.push(Dock {
                    id,
                    size,
                    groups,
                    collapsed,
                });
            }
            next.docks = parsed_docks;
        }
        next.validate().map_err(|e| e.to_string())?;
        *self = next;
        Ok(())
    }

    /// Tabs `panel` into `target`'s stack (at optional tab `index`) and activates it.
    /// If `panel` is not yet in the layout, opens it in `target`'s stack.
    pub fn tab_with(
        &mut self,
        panel: &str,
        target: &str,
        index: Option<usize>,
    ) -> Result<(), String> {
        if panel.eq_ignore_ascii_case("settings") || target.eq_ignore_ascii_case("settings") {
            return Err("settings panel is protected".into());
        }
        if !stacks(panel) || !stacks(target) {
            return Err("Viewer cannot join a tab stack".into());
        }
        let (td, tg, _) = self
            .find(target)
            .ok_or_else(|| format!("Unknown target panel: {target}"))?;
        let idx = index.unwrap_or(usize::MAX);
        if self.find(panel).is_some() {
            self.move_panel_to(
                panel,
                DropTarget::Tab {
                    dock: td,
                    group: tg,
                    index: idx,
                },
            )
            .map_err(|e| e.to_string())
        } else {
            let mut next = self.clone();
            let g = &mut next.docks[td].groups[tg];
            let at = idx.min(g.tabs.len());
            g.tabs.insert(at, panel.to_owned());
            g.active = at;
            g.collapsed = false;
            next.docks[td].collapsed = false;
            next.commit(self).map_err(|e| e.to_string())
        }
    }

    /// Sets `dock_id`'s size (`None` = flexible). Atomic: validates before committing.
    pub fn set_dock_size(&mut self, dock_id: &str, size: Option<f32>) -> Result<(), String> {
        if let Some(s) = size
            && !(s.is_finite() && s > 0.)
        {
            return Err("Dock size must be finite and positive".into());
        }
        let mut next = self.clone();
        let d = next
            .docks
            .iter_mut()
            .find(|d| d.id == dock_id)
            .ok_or_else(|| format!("Unknown dock: {dock_id}"))?;
        d.size = size;
        next.validate().map_err(|e| e.to_string())?;
        *self = next;
        Ok(())
    }

    /// Sets every group's height/size inside `dock_id` (`None` = flexible).
    pub fn set_group_sizes(
        &mut self,
        dock_id: &str,
        sizes: &[Option<f32>],
    ) -> Result<(), String> {
        for s in sizes.iter().flatten() {
            if !(s.is_finite() && *s > 0.) {
                return Err("Group size must be finite and positive".into());
            }
        }
        let mut next = self.clone();
        let d = next
            .docks
            .iter_mut()
            .find(|d| d.id == dock_id)
            .ok_or_else(|| format!("Unknown dock: {dock_id}"))?;
        if d.groups.len() != sizes.len() {
            return Err(format!(
                "Dock {dock_id} has {} groups, got {} sizes",
                d.groups.len(),
                sizes.len()
            ));
        }
        for (g, &size) in d.groups.iter_mut().zip(sizes) {
            g.size = size;
            if size.is_some()
                && let Some(first) = g.tabs.first()
            {
                next.flex_bases.remove(first);
            }
        }
        next.validate().map_err(|e| e.to_string())?;
        *self = next;
        Ok(())
    }

    /// Collapses or expands a panel's group (or an entire dock if `panel` matches
    /// a dock id). Viewer cannot be collapsed.
    pub fn set_panel_collapsed(&mut self, panel: &str, collapsed: bool) -> Result<(), String> {
        if let Some((di, gi, _)) = self.find(panel) {
            if collapsed && self.docks[di].groups[gi].tabs.iter().any(|t| t == VIEWER) {
                return Err("The viewer cannot be collapsed".into());
            }
            self.docks[di].groups[gi].collapsed = collapsed;
            if !collapsed {
                self.docks[di].collapsed = false;
            }
            return Ok(());
        }
        self.set_dock_collapsed(panel, collapsed)
    }

    /// Collapses or expands a dock by `dock_id`. The viewer's dock cannot collapse.
    pub fn set_dock_collapsed(&mut self, dock_id: &str, collapsed: bool) -> Result<(), String> {
        let di = self
            .docks
            .iter()
            .position(|d| d.id == dock_id)
            .ok_or_else(|| format!("Unknown panel or dock: {dock_id}"))?;
        if collapsed
            && self.docks[di]
                .groups
                .iter()
                .any(|g| g.tabs.iter().any(|t| t == VIEWER))
        {
            return Err("The viewer's dock cannot be collapsed".into());
        }
        self.docks[di].collapsed = collapsed;
        Ok(())
    }

    /// Activates `panel` within its tab group and expands its dock/group.
    pub fn set_active_tab(&mut self, panel: &str) -> Result<(), String> {
        let (di, gi, ti) = self
            .find(panel)
            .ok_or_else(|| format!("Unknown panel: {panel}"))?;
        self.docks[di].groups[gi].active = ti;
        self.docks[di].groups[gi].collapsed = false;
        self.docks[di].collapsed = false;
        Ok(())
    }
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.flex_bases.values().all(|n| n.is_finite() && *n >= 0.),
            "Invalid fluid panel basis"
        );
        anyhow::ensure!(self.version == 1, "Unsupported shell layout version");
        let mut ids = BTreeSet::new();
        let mut docks = BTreeSet::new();
        for d in &self.docks {
            anyhow::ensure!(docks.insert(&d.id), "Duplicate dock");
            anyhow::ensure!(
                d.size.is_none_or(|n| n.is_finite() && n >= 0.),
                "Invalid dock size"
            );
            for g in &d.groups {
                anyhow::ensure!(
                    !g.tabs.is_empty() && g.active < g.tabs.len(),
                    "Invalid tab group"
                );
                anyhow::ensure!(
                    g.size.is_none_or(|n| n.is_finite() && n > 0.),
                    "Invalid panel size"
                );

                for id in &g.tabs {
                    anyhow::ensure!(
                        !id.is_empty() && ids.insert(id),
                        "Duplicate or empty panel id"
                    );
                }
            }
        }
        anyhow::ensure!(
            ids.iter().any(|id| *id == VIEWER),
            "Viewer must remain in layout"
        );
        Ok(())
    }
    /// Display a panel at workspace size without changing the saved docking layout.
    pub fn geometry_with_maximized(
        &self,
        bounds: Rect,
        t: &Tokens,
        panel: Option<&str>,
    ) -> Geometry {
        if let Some(panel) = panel {
            for (dock, d) in self.docks.iter().enumerate().filter(|(_, d)| !d.collapsed) {
                if let Some(group) = d
                    .groups
                    .iter()
                    .position(|g| g.tabs.iter().any(|id| id == panel))
                {
                    return Geometry {
                        panels: vec![Placement {
                            dock,
                            group,
                            rect: bounds,
                        }],
                        ..Geometry::default()
                    };
                }
            }
        }
        self.geometry(bounds, t)
    }

    /// Bounded docking geometry used to plan moves and previews. Content-aware
    /// side scrolling is measured separately by `geometry_with_panel_heights`.
    pub fn geometry(&self, bounds: Rect, t: &Tokens) -> Geometry {
        self.geometry_impl(bounds, t, None)
    }

    /// Forgets the heights the side columns' splitters were dragged to, so
    /// [`even_side_heights`] starts out even. True if there were any.
    pub fn even_out_sides(&mut self) -> bool {
        let before = self.flex_bases.len();
        for dock in self.docks.iter().filter(|d| matches!(d.id.as_str(), "left" | "right")) {
            for group in &dock.groups {
                self.flex_bases.remove(&group.tabs[0]);
            }
        }
        self.flex_bases.len() != before
    }

    /// Natural panel heights are transient measurements, never saved layout sizes.
    pub fn geometry_with_panel_heights(
        &self,
        bounds: Rect,
        t: &Tokens,
        natural: &BTreeMap<String, f32>,
    ) -> Geometry {
        self.geometry_impl(bounds, t, Some(natural))
    }

    /// Hide unavailable standalone stacks without changing saved group indices.
    pub(crate) fn visible_geometry(
        &self,
        bounds: Rect,
        t: &Tokens,
        natural: &BTreeMap<String, f32>,
        unavailable: &std::collections::BTreeSet<String>,
        maximized: Option<&str>,
    ) -> Geometry {
        let measure = |layout: &Self| {
            if maximized.is_some() {
                layout.geometry_with_maximized(bounds, t, maximized)
            } else {
                layout.geometry_with_panel_heights(bounds, t, natural)
            }
        };
        if unavailable.is_empty() {
            return measure(self);
        }
        let mut visible = self.clone();
        let groups: Vec<Vec<usize>> = visible
            .docks
            .iter_mut()
            .map(|dock| {
                let mut index = 0;
                let mut kept = vec![];
                dock.groups.retain(|group| {
                    let show = group.tabs.iter().any(|id| !unavailable.contains(id));
                    if show {
                        kept.push(index);
                    }
                    index += 1;
                    show
                });
                kept
            })
            .collect();
        let mut geometry = measure(&visible);
        for p in &mut geometry.panels {
            p.group = groups[p.dock][p.group];
        }
        for d in &mut geometry.dividers {
            d.group = d.group.map(|i| groups[d.dock][i]);
        }
        geometry
    }

    fn upper_least(&self, t: &Tokens) -> f32 {
        let base = t.metrics.band_room.max(t.metrics.min_panel);
        // A full-width timeline also shares height with the right column.
        self.docks.iter().filter(|d| !is_band(&d.id) && !d.collapsed
            && (d.id != "right" || self.full_width_bottom))
            .map(|d| self.height_floor(d, t)).fold(base, f32::max)
    }

    fn height_floor(&self, d: &Dock, t: &Tokens) -> f32 {
        let mut total = 0.;
        let mut previous = None;
        let mut row: f32 = 0.;
        let across = self.horizontal_docks.contains(&d.id);
        for g in &d.groups {
            let band = g.tabs.first().and_then(|key| self.row_groups.get(key));
            if !across && row > 0. && (band.is_none() || band != previous) {
                total += row + t.metrics.dock_gap;
                row = 0.;
            }
            row = row.max(group_least(g, t));
            previous = band;
        }
        total + row
    }

    fn geometry_impl(
        &self,
        bounds: Rect,
        t: &Tokens,
        natural: Option<&BTreeMap<String, f32>>,
    ) -> Geometry {
        let mut out = Geometry::default();
        let gap = t.metrics.dock_gap;
        let shown = |d: &&Dock| !d.collapsed && !d.groups.is_empty();
        let right = self
            .docks
            .iter()
            .enumerate()
            .find(|(_, d)| d.id == "right" && shown(d));
        let bottom = self
            .docks
            .iter()
            .enumerate()
            .find(|(_, d)| d.id == "bottom" && shown(d));
        // A dock dropped at the window's top edge: across the timeline's
        // row, above the columns (the bottom dock's mirror).
        let top = self
            .docks
            .iter()
            .enumerate()
            .find(|(_, d)| d.id == "top" && shown(d));
        // v1's arrangement: every other dock is a column, in authored order;
        // the fluid one (center, else the viewer's) takes the width left over.
        let columns: Vec<usize> = (0..self.docks.len())
            .filter(|&i| {
                let d = &self.docks[i];
                shown(&d) && !is_band(&d.id) && d.id != "right"
            })
            .collect();
        let fluid = self.fluid(&columns);
        let width = |d: &Dock| {
            d.size.unwrap_or(if d.id == "right" {
                DEFAULT_RIGHT
            } else {
                DEFAULT_LEFT
            })
        };
        let fixed: Vec<usize> = columns
            .iter()
            .copied()
            .filter(|&i| Some(i) != fluid)
            .collect();
        let gaps = (columns.len().saturating_sub(1) + usize::from(right.is_some())) as f32 * gap;
        let available = (bounds.w - t.metrics.min_center - gaps).max(0.);
        let requested = fixed.iter().map(|&i| width(&self.docks[i])).sum::<f32>()
            + right.map_or(0., |(_, d)| width(d));
        let factor = if requested > available {
            available / requested
        } else {
            1.
        };
        let rw = right.map_or(0., |(_, d)| width(d) * factor);
        let rg = if right.is_some() { gap } else { 0. };
        let bh = bottom.map_or(0., |(_, d)| {
            folded_band(d, t)
                .unwrap_or(d.size.unwrap_or_else(|| if t.aqua() && self.workspace == "design" {
                    // The reference workspace reserves 406 of its 945 dock points for tracks.
                    (bounds.h * (406. / 945.)).round()
                } else { DEFAULT_TIMELINE }).max(self.height_floor(d, t)))
                .min((bounds.h - self.upper_least(t) - gap).max(0.))
        });
        let bg = if bottom.is_some() { gap } else { 0. };
        let th = top.map_or(0., |(_, d)| {
            folded_band(d, t)
                .unwrap_or(d.size.unwrap_or(DEFAULT_TOP).max(self.height_floor(d, t)))
                .min((bounds.h - bh - bg - self.upper_least(t) - gap).max(0.))
        });
        let tg = if top.is_some() { gap } else { 0. };
        let upper = bounds.h - bh - bg;
        let columns_y = bounds.y + th + tg;
        let columns_h = (upper - th - tg).max(0.);
        let row = (bounds.w - rw - rg).max(0.);
        let fixed_w: f32 = fixed.iter().map(|&i| width(&self.docks[i]) * factor).sum();
        let gaps_w = columns.len().saturating_sub(1) as f32 * gap;
        let fluid_w = (row - fixed_w - gaps_w).max(0.);
        let mut rects = std::collections::HashMap::new();
        let mut x = bounds.x;
        for &i in &columns {
            let w = if Some(i) == fluid {
                fluid_w
            } else {
                width(&self.docks[i]) * factor
            };
            rects.insert(
                i,
                Rect {
                    x,
                    y: columns_y,
                    w,
                    h: columns_h,
                },
            );
            x += w + gap;
        }
        let (right_y, right_h) = if self.full_width_bottom && bottom.is_some() {
            (bounds.y, upper)
        } else {
            (bounds.y, bounds.h)
        };
        if let Some((i, _)) = right {
            rects.insert(
                i,
                Rect {
                    x: bounds.x + bounds.w - rw,
                    y: right_y,
                    w: rw,
                    h: right_h,
                },
            );
        }
        let bottom_w = if self.full_width_bottom {
            bounds.w
        } else {
            row
        };
        if let Some((i, _)) = bottom {
            rects.insert(
                i,
                Rect {
                    x: bounds.x,
                    y: bounds.y + upper + bg,
                    w: bottom_w,
                    h: bh,
                },
            );
        }
        if let Some((i, _)) = top {
            rects.insert(
                i,
                Rect {
                    x: bounds.x,
                    y: bounds.y,
                    w: row,
                    h: th,
                },
            );
        }
        for (di, d) in self
            .docks
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.collapsed && !d.groups.is_empty())
        {
            let rect = rects[&di];
            let n = d.groups.len();
            if self.horizontal_docks.iter().any(|h| h == &d.id) && n > 1 {
                // Horizontal split dock: groups sit side-by-side across `rect.w`.
                let space = (rect.w - gap * (n - 1) as f32).max(0.);
                let widths = group_heights(&d.groups, space, t);
                let mut gx = rect.x;
                for (gi, _) in d.groups.iter().enumerate() {
                    let gw = widths[gi];
                    out.panels.push(Placement {
                        dock: di,
                        group: gi,
                        rect: Rect {
                            x: gx,
                            y: rect.y,
                            w: gw,
                            h: rect.h,
                        },
                    });
                    gx += gw;
                    if gi + 1 < n {
                        out.dividers.push(Divider {
                            dock: di,
                            group: Some(gi),
                            horizontal: false,
                            rect: Rect {
                                x: gx,
                                y: rect.y,
                                w: gap,
                                h: rect.h,
                            },
                        });
                        gx += gap;
                    }
                }
            } else {
                // Group consecutive groups sharing the same `row_groups` band into
                // side-by-side horizontal rows inside this vertical dock.
                let mut bands: Vec<Vec<usize>> = Vec::new();
                for (gi, g) in d.groups.iter().enumerate() {
                    let key = g.tabs.first().and_then(|first| self.row_groups.get(first));
                    let join = key.is_some()
                        && bands.last().is_some_and(|band| {
                            band.first()
                                .and_then(|&first_gi| d.groups[first_gi].tabs.first())
                                .and_then(|first| self.row_groups.get(first))
                                == key
                        });
                    if join {
                        bands.last_mut().unwrap().push(gi);
                    } else {
                        bands.push(vec![gi]);
                    }
                }
                let has_nested_rows = bands.iter().any(|b| b.len() > 1);
                if has_nested_rows {
                    let rep_groups: Vec<Group> = bands
                        .iter()
                        .map(|band| d.groups[band[0]].clone())
                        .collect();
                    let band_count = bands.len();
                    let space = (rect.h - gap * (band_count - 1) as f32).max(0.);
                    let band_heights = group_heights(&rep_groups, space, t);
                    let mut y = rect.y;
                    for (bi, band) in bands.iter().enumerate() {
                        let bh = band_heights[bi];
                        let cols = band.len();
                        let col_space = (rect.w - gap * (cols - 1) as f32).max(0.);
                        let weight = |gi: usize| self.row_widths.get(&d.groups[gi].tabs[0])
                            .copied().filter(|w| w.is_finite() && *w > 0.).unwrap_or(1.);
                        let total: f32 = band.iter().map(|&gi| weight(gi)).sum();
                        let mut gx = rect.x;
                        for (ci, &gi) in band.iter().enumerate() {
                            let col_w = col_space * (weight(gi) / total);
                            out.panels.push(Placement {
                                dock: di,
                                group: gi,
                                rect: Rect {
                                    x: gx,
                                    y,
                                    w: col_w,
                                    h: bh,
                                },
                            });
                            gx += col_w;
                            if ci + 1 < cols {
                                out.dividers.push(Divider {
                                    dock: di,
                                    group: Some(gi),
                                    horizontal: false,
                                    rect: Rect {
                                        x: gx,
                                        y,
                                        w: gap,
                                        h: bh,
                                    },
                                });
                                gx += gap;
                            }
                        }
                        y += bh;
                        if bi + 1 < band_count {
                            out.dividers.push(Divider {
                                dock: di,
                                group: Some(*band.last().unwrap()),
                                horizontal: true,
                                rect: Rect {
                                    x: rect.x,
                                    y,
                                    w: rect.w,
                                    h: gap,
                                },
                            });
                            y += gap;
                        }
                    }
                } else {
                    let space = (rect.h - gap * (n - 1) as f32).max(0.);
                    let heights = if natural.is_some() && matches!(d.id.as_str(), "left" | "right") {
                        out.side_docks.insert(di, rect);
                        if t.even_side_panels {
                            even_side_heights(&d.groups, rect.h, t, natural.unwrap(), &self.flex_bases)
                        } else {
                            side_group_heights(
                            &d.groups,
                            rect.h,
                            bounds.h + t.metrics.toolbar + t.metrics.status + t.metrics.dock_gap,
                            t,
                            natural.unwrap(),
                            &self.flex_bases,
                            )
                        }
                    } else {
                        group_heights(&d.groups, space, t)
                    };
                    let mut y = rect.y;
                    for (gi, _) in d.groups.iter().enumerate() {
                        let h = heights[gi];
                        out.panels.push(Placement {
                            dock: di,
                            group: gi,
                            rect: Rect {
                                x: rect.x,
                                y,
                                w: rect.w,
                                h,
                            },
                        });
                        y += h;
                        if gi + 1 < n {
                            out.dividers.push(Divider {
                                dock: di,
                                group: Some(gi),
                                horizontal: true,
                                rect: Rect {
                                    x: rect.x,
                                    y,
                                    w: rect.w,
                                    h: gap,
                                },
                            });
                            y += gap;
                        }
                    }
                }
            }
            // Columns before the fluid one resize from their trailing edge,
            // later ones (and the right dock) from their leading edge.
            let divider = match d.id.as_str() {
                "bottom" => Some((
                    true,
                    Rect {
                        x: rect.x,
                        y: rect.y - gap,
                        w: rect.w,
                        h: gap,
                    },
                )),
                "top" => Some((
                    true,
                    Rect {
                        x: rect.x,
                        y: rect.y + rect.h,
                        w: rect.w,
                        h: gap,
                    },
                )),
                _ if Some(di) == fluid => None,
                _ if self.trailing(di) => Some((
                    false,
                    Rect {
                        x: rect.x - gap,
                        y: rect.y,
                        w: gap,
                        h: rect.h,
                    },
                )),
                _ => Some((
                    false,
                    Rect {
                        x: rect.x + rect.w,
                        y: rect.y,
                        w: gap,
                        h: rect.h,
                    },
                )),
            };
            if let Some((horizontal, rect)) = divider {
                out.dividers.push(Divider {
                    dock: di,
                    group: None,
                    horizontal,
                    rect,
                });
            }
        }
        out
    }
    /// The column that takes the width the others leave: `center`, else the
    /// viewer's or the timeline's dock, else the first column (v1's rule).
    fn fluid(&self, columns: &[usize]) -> Option<usize> {
        let has = |i: &usize, id: &str| {
            self.docks[*i]
                .groups
                .iter()
                .any(|g| g.tabs.iter().any(|t| t == id))
        };
        columns
            .iter()
            .find(|&&i| self.docks[i].id == "center")
            .or_else(|| {
                columns
                    .iter()
                    .find(|i| has(i, VIEWER) || has(i, "timeline"))
            })
            .or(columns.first())
            .copied()
    }
    /// A dock that sits after the fluid column (or is the right dock): it
    /// grows when its leading edge moves left.
    fn trailing(&self, dock: usize) -> bool {
        if self.docks[dock].id == "right" {
            return true;
        }
        let columns: Vec<usize> = (0..self.docks.len())
            .filter(|&i| {
                let d = &self.docks[i];
                !d.collapsed && !d.groups.is_empty() && d.id != "right" && !is_band(&d.id)
            })
            .collect();
        self.fluid(&columns).is_some_and(|f| dock > f)
    }
    /// Moves `divider` by `delta` points from this layout as laid out in
    /// `bounds`: the panels on either side take their present sizes (none
    /// jumps), the one growing takes only what its neighbour can give (it
    /// keeps `min_panel`; the fluid column keeps `min_center`; the timeline
    /// its least height), so nothing overlaps or scales the other docks, and
    /// dragging back to where it began gives the layout it began with.
    pub fn resize(&mut self, divider: &Divider, delta: f32, bounds: Rect, t: &Tokens) {
        self.resize_impl(divider, delta, bounds, t, None);
    }

    pub fn resize_with_panel_heights(
        &mut self,
        divider: &Divider,
        delta: f32,
        bounds: Rect,
        t: &Tokens,
        natural: &BTreeMap<String, f32>,
    ) {
        self.resize_impl(divider, delta, bounds, t, Some(natural));
    }

    fn resize_impl(
        &mut self,
        divider: &Divider,
        delta: f32,
        bounds: Rect,
        t: &Tokens,
        natural: Option<&BTreeMap<String, f32>>,
    ) {
        let geometry = self.geometry_impl(bounds, t, natural);
        self.resize_from_geometry(divider, delta, bounds, t, &geometry, natural);
    }

    pub(crate) fn resize_from_geometry(
        &mut self,
        divider: &Divider,
        delta: f32,
        bounds: Rect,
        t: &Tokens,
        geometry: &Geometry,
        natural: Option<&BTreeMap<String, f32>>,
    ) {
        if !self.placed_in(geometry, divider.dock) {
            return;
        }
        let height = |dock: usize, group: usize| {
            geometry
                .panels
                .iter()
                .find(|p| (p.dock, p.group) == (dock, group))
                .map(|p| p.rect.h)
        };
        if let Some(i) = divider.group {
            let Some(j) = geometry.next_group(divider.dock, i) else {
                return;
            };
            if height(divider.dock, i).is_none() || height(divider.dock, j).is_none() {
                return;
            }
            let dock = &self.docks[divider.dock];
            if !divider.horizontal && !self.horizontal_docks.contains(&dock.id) {
                // Size this pair in its row. Preserve its combined share, so
                // a third neighbour and the rows above and below stay put.
                let width = |group| geometry.panels.iter()
                    .find(|p| p.dock == divider.dock && p.group == group).map(|p| p.rect.w);
                let (Some(left), Some(right)) = (width(i), width(j)) else { return };
                let sum = left + right;
                if sum <= 0. { return; }
                let least = t.metrics.value_column.min(sum / 2.);
                let fraction = (left + delta).clamp(least, sum - least) / sum;
                let a = &dock.groups[i].tabs[0];
                let b = &dock.groups[j].tabs[0];
                let weight = |key: &String| self.row_widths.get(key).copied().unwrap_or(1.);
                let total = weight(a) + weight(b);
                self.row_widths.insert(a.clone(), total * fraction);
                self.row_widths.insert(b.clone(), total * (1. - fraction));
                return;
            }
            // When two panels sit beside one another, a horizontal rule
            // resizes their entire row. Freeze other rows at their displayed
            // heights and leave one row flexible for a window resize.
            let panels: Vec<_> = geometry.panels.iter()
                .filter(|p| p.dock == divider.dock).collect();
            if divider.horizontal && panels.windows(2).any(|p| p[0].rect.y == p[1].rect.y) {
                let row = |index| panels.iter().find(|p| p.group == index).unwrap().rect;
                let (above, below) = (row(i), row(j));
                let floor = |r: Rect| panels.iter().filter(|p| p.rect.y == r.y)
                    .map(|p| group_least(&dock.groups[p.group], t)).fold(0., f32::max).min(r.h);
                let change = delta.clamp(floor(above) - above.h, below.h - floor(below));
                if change == 0. { return; }
                let groups = &mut self.docks[divider.dock].groups;
                for p in panels {
                    groups[p.group].size = if p.rect.y == above.y {
                        None
                    } else if p.rect.y == below.y {
                        Some(below.h - change)
                    } else {
                        Some(p.rect.h)
                    };
                }
                return;
            }
            let side = natural.is_some()
                && matches!(self.docks[divider.dock].id.as_str(), "left" | "right");
            let groups = &self.docks[divider.dock].groups;
            let least = |g: &Group| {
                if side {
                    let measured = natural.and_then(|n| n.get(g.active()).copied());
                    side_group_resize_floor(g, t, measured)
                } else {
                    group_least(g, t)
                }
            };
            // The column's shown groups, top to bottom, at their shown heights.
            let shown: Vec<usize> = (0..groups.len())
                .filter(|&g| height(divider.dock, g).is_some())
                .collect();
            let mut heights: BTreeMap<usize, f32> = shown
                .iter()
                .map(|&g| (g, height(divider.dock, g).unwrap_or(0.)))
                .collect();
            // Dragging pushes: the neighbour gives until it reaches its
            // floor, then the next panel beyond it gives, and so on to the
            // column's end. Collapsed panels are passed over, not squeezed.
            // The panel on the near side of the splitter takes all of it.
            let (givers, taker): (Vec<usize>, usize) = if delta >= 0. {
                (shown.iter().copied().filter(|&g| g >= j).collect(), i)
            } else {
                (shown.iter().rev().copied().filter(|&g| g <= i).collect(), j)
            };
            let mut need = delta.abs();
            let mut taken = 0.;
            for g in givers {
                if need <= 0. {
                    break;
                }
                let group = &groups[g];
                if group.collapsed {
                    continue;
                }
                let h = heights[&g];
                let give = (h - least(group)).max(0.).min(need);
                if give > 0. {
                    heights.insert(g, h - give);
                    need -= give;
                    taken += give;
                }
            }
            *heights.get_mut(&taker).unwrap() += taken;
            let changed: Vec<usize> = shown
                .iter()
                .copied()
                .filter(|g| heights[g] != height(divider.dock, *g).unwrap_or(0.))
                .collect();
            let d = &mut self.docks[divider.dock];
            if side && t.even_side_panels {
                // Every open stack's share, as it now shows.
                for (index, group) in d.groups.iter_mut().enumerate() {
                    if let Some(h) = heights.get(&index).filter(|_| !group.collapsed) {
                        group.size = None;
                        self.flex_bases.insert(group.tabs[0].clone(), *h);
                    }
                }
                return;
            }
            if side {
                // Freeze every open fluid group's displayed share before
                // changing the column, so spare space is not redistributed.
                for (index, group) in d.groups.iter().enumerate() {
                    if !group.collapsed
                        && group.size.is_none()
                        && (!is_properties(group.active())
                            || index == i
                            || index == j
                            || changed.contains(&index))
                        && let Some(displayed) = height(divider.dock, index)
                    {
                        self.flex_bases.insert(group.tabs[0].clone(), displayed);
                    }
                }
                // A side stack can exceed its viewport. Record the requested
                // heights; never turn a fixed panel into a fluid filler, or
                // it would shrink as soon as this splitter moves.
                for index in changed {
                    let height = heights[&index];
                    let group = &mut d.groups[index];
                    if group.size.is_none() {
                        self.flex_bases.insert(group.tabs[0].clone(), height);
                    } else {
                        group.size = Some(height);
                    }
                }
                return;
            }
            // Every group at the height it shows; the first that was flexible
            // stays so (it takes exactly that height, and a window resize).
            let flexible = d
                .groups
                .iter()
                .enumerate()
                .find(|(g, group)| group.size.is_none() && height(divider.dock, *g).is_some())
                .map(|(g, _)| g)
                .or_else(|| {
                    geometry.panels.iter().filter(|p| p.dock == divider.dock)
                        .map(|p| p.group)
                        .max()
                })
                .unwrap_or(j);
            for (gi, g) in d.groups.iter_mut().enumerate() {
                if let Some(h) = heights.get(&gi) {
                    g.size = Some(*h);
                }
            }
            d.groups[flexible].size = None;
            return;
        }
        // An outer divider moves the whole dock. The first visible panel
        // may be only one cell of a split row, even when every other row
        // spans the whole column. Measure the union at mouse-down.
        let rect = |dock: usize| {
            geometry.panels.iter().filter(|p| p.dock == dock).map(|p| p.rect)
                .reduce(|a, b| {
                    let x = a.x.min(b.x);
                    let y = a.y.min(b.y);
                    Rect {
                        x, y,
                        w: (a.x + a.w).max(b.x + b.w) - x,
                        h: (a.y + a.h).max(b.y + b.h) - y,
                    }
                })
        };
        let Some(current) = rect(divider.dock) else {
            return;
        };
        if is_band(&self.docks[divider.dock].id) {
            // The other band and the columns' least height are what it may
            // not take.
            let gap = t.metrics.dock_gap;
            let other: f32 = self.docks.iter().enumerate()
                .filter(|(di, d)| *di != divider.dock && is_band(&d.id))
                .filter_map(|(di, _)| rect(di))
                .map(|r| r.h + gap).sum();
            // The original app: at least `band_least` (and its panels'
            // floors), leaving `band_room` for the columns.
            let least = self.height_floor(&self.docks[divider.dock], t).max(t.metrics.band_least);
            let most = (bounds.h - other - self.upper_least(t) - gap).max(least);
            // The bottom band grows as its top edge moves up; the top band
            // as its bottom edge moves down.
            let grow = if self.docks[divider.dock].id == "top" {
                delta
            } else {
                -delta
            };
            self.docks[divider.dock].size = Some((current.h + grow).clamp(least, most));
            return;
        }
        // Columns give and take with the fluid column only; every fixed
        // column keeps the width it shows (so none rescales).
        let columns: Vec<usize> = (0..self.docks.len())
            .filter(|&i| {
                let d = &self.docks[i];
                !d.collapsed && !d.groups.is_empty() && !is_band(&d.id)
            })
            .collect();
        let fluid = self.fluid(
            &columns
                .iter()
                .copied()
                .filter(|&i| self.docks[i].id != "right")
                .collect::<Vec<_>>(),
        );
        for &i in &columns {
            if Some(i) != fluid
                && let Some(r) = rect(i)
            {
                self.docks[i].size = Some(r.w);
            }
        }
        let room = fluid
            .and_then(rect)
            .map_or(0., |f| (f.w - t.metrics.min_center).max(0.));
        let sign = if self.trailing(divider.dock) { -1. } else { 1. };
        // The original app's side columns: `column_least` to `column_most`
        // wide, and never more than the fluid column can give.
        let least = geometry.panels.iter()
            .filter(|p| p.dock == divider.dock && p.rect.w < current.w)
            .map(|p| (t.metrics.value_column + t.metrics.dock_gap) * current.w / p.rect.w.max(1.))
            .fold(t.metrics.column_least, f32::max).min(current.w);
        let most = (current.w + room)
            .min(t.metrics.column_most.max(current.w))
            .max(least);
        let width = (current.w + delta * sign).clamp(least, most);
        self.docks[divider.dock].size = Some(width);
    }
    /// Where `(x, y)` would drop a dragged panel, in the coordinates of `geometry`.
    /// `bounds` is the docking area passed to [`Layout::geometry`].
    ///
    /// A header inserts a tab. In the body the nearest edge splits that
    /// panel, and the centre joins its tabs. The viewer only accepts splits.
    /// Between panels and beyond the workspace, use the nearest dock.
    pub fn drop_target(
        &self,
        geometry: &Geometry,
        bounds: Rect,
        x: f32,
        y: f32,
        t: &Tokens,
    ) -> Option<DropPreview> {
        // Pinned headers sit above their bodies, including the inter-group
        // gap during push-off. Test them before the ordinary panel zones.
        if let Some(p) = geometry.panels.iter().find(|p| {
            self.placed(p).is_some_and(|g| !g.collapsed)
                && geometry.header_rect(p, t).contains(x, y)
                && geometry
                    .side_docks
                    .get(&p.dock)
                    .is_none_or(|r| r.contains(x, y))
        }) {
            return self.panel_zone(geometry, p, x, y, t, true);
        }
        // A folded panel is not a zone (its header is all there is of it):
        // the dock around it places the panel above or below it.
        if let Some(p) = geometry
            .panels
            .iter()
            .find(|p| p.rect.contains(x, y) && self.placed(p).is_some_and(|g| !g.collapsed))
        {
            return self.panel_zone(geometry, p, x, y, t, true);
        }
        self.off_panel_target(geometry, bounds, x, y, t)
    }
    /// Off every panel: the nearest dock of `geometry` within `dock_reach`
    /// (between its panels), or a strip where a side or bottom dock is missing.
    fn off_panel_target(
        &self,
        geometry: &Geometry,
        bounds: Rect,
        x: f32,
        y: f32,
        t: &Tokens,
    ) -> Option<DropPreview> {
        let m = &t.metrics;
        let gap = m.dock_gap;
        let shown = |id: &str| {
            self.docks
                .iter()
                .enumerate()
                .find(|(i, d)| d.id == id && geometry.panels.iter().any(|p| p.dock == *i))
                .map(|(i, _)| i)
        };
        let dock_rect = |di: usize| {
            let mut placed = geometry.panels.iter().filter(|p| p.dock == di);
            let first = placed.next()?.rect;
            Some(placed.fold(first, |r, p| {
                let (x0, y0) = (r.x.min(p.rect.x), r.y.min(p.rect.y));
                let x1 = (r.x + r.w).max(p.rect.x + p.rect.w);
                let y1 = (r.y + r.h).max(p.rect.y + p.rect.h);
                Rect {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                }
            }))
        };
        // Strips where a dock is missing come first: on a tie they win.
        let mut docks: Vec<(Option<Edge>, Option<usize>, Rect)> = vec![];
        if shown("left").is_none() {
            docks.push((
                Some(Edge::Left),
                None,
                Rect {
                    w: m.edge_strip.min(bounds.w),
                    ..bounds
                },
            ));
        }
        let right = shown("right").and_then(dock_rect);
        if right.is_none() {
            let w = m.edge_strip.min(bounds.w);
            docks.push((
                Some(Edge::Right),
                None,
                Rect {
                    x: bounds.x + bounds.w - w,
                    w,
                    ..bounds
                },
            ));
        }
        if shown("bottom").is_none() {
            // The bottom dock runs under every column, or stops before right unless full_width_bottom.
            let end = if self.full_width_bottom {
                bounds.x + bounds.w
            } else {
                right.map_or(bounds.x + bounds.w, |r| r.x - gap)
            };
            let h = m.edge_strip_bottom.min(bounds.h);
            docks.push((
                Some(Edge::Bottom),
                None,
                Rect {
                    x: bounds.x,
                    y: bounds.y + bounds.h - h,
                    w: (end - bounds.x).max(0.),
                    h,
                },
            ));
        }
        for (di, d) in self.docks.iter().enumerate() {
            if d.collapsed || d.groups.is_empty() {
                continue;
            }
            if let Some(r) = dock_rect(di) {
                docks.push((None, Some(di), r));
            }
        }
        let reach = m.dock_reach;
        let mut best: Option<(f32, &(Option<Edge>, Option<usize>, Rect))> = None;
        for dock in &docks {
            let r = dock.2;
            if x < r.x - reach || x > r.x + r.w + reach || y < r.y - reach || y > r.y + r.h + reach
            {
                continue;
            }
            let dx = (r.x - x).max(x - (r.x + r.w)).max(0.);
            let dy = (r.y - y).max(y - (r.y + r.h)).max(0.);
            let distance = dx * dx + dy * dy;
            if best.is_none_or(|(b, _)| distance < b) {
                best = Some((distance, dock));
            }
        }
        let (_, &(edge, dock, r)) = best?;
        if let Some(edge) = edge {
            let rect = match edge {
                Edge::Left => Rect {
                    w: bounds.w * EDGE_ZONE,
                    ..bounds
                },
                Edge::Right => Rect {
                    x: bounds.x + bounds.w * (1. - EDGE_ZONE),
                    w: bounds.w * EDGE_ZONE,
                    ..bounds
                },
                Edge::Bottom | Edge::Top => Rect {
                    y: bounds.y + bounds.h * (1. - EDGE_ZONE),
                    h: bounds.h * EDGE_ZONE,
                    ..r
                },
            };
            return Some(DropPreview {
                target: DropTarget::Edge(edge),
                rect,
                near: Near::Edge(edge),
            });
        }
        // Between the panels of a dock: before the first whose middle is
        // below the pointer, else at its end.
        let dock = dock?;
        let placed: Vec<&Placement> = geometry.panels.iter().filter(|p| p.dock == dock).collect();
        let index = placed
            .iter()
            .find(|p| y < p.rect.y + p.rect.h / 2.)
            .map_or(self.docks[dock].groups.len(), |p| p.group);
        let line = placed
            .iter()
            .find(|p| p.group == index)
            .map(|p| p.rect.y - gap)
            .or_else(|| placed.last().map(|p| p.rect.y + p.rect.h))
            .unwrap_or(r.y);
        let near = if index < self.docks[dock].groups.len() {
            Near::Above(dock, index)
        } else if index > 0 {
            Near::Below(dock, index - 1)
        } else {
            Near::Dock(dock)
        };
        Some(DropPreview {
            target: DropTarget::Split { dock, group: index },
            rect: Rect {
                y: line,
                h: gap,
                ..r
            },
            near,
        })
    }
    /// Where a floating panel moved by its own grip (the Agent popover)
    /// would dock, as the original app's floating drag: only into the left
    /// or right column (or the strip where one is missing), and only near a
    /// column's edge (`floating_edge`) or between its panels
    /// (`floating_seam`); anywhere else it keeps floating (`None`).
    pub fn floating_drop_target(
        &self,
        geometry: &Geometry,
        bounds: Rect,
        x: f32,
        y: f32,
        t: &Tokens,
    ) -> Option<DropPreview> {
        // The original app ignores panel zones for a floating drag: only the
        // side columns' inserts between panels, and their strips.
        let only_sides = Geometry {
            panels: geometry
                .panels
                .iter()
                .filter(|p| self.docks.get(p.dock).is_some_and(|dock| {
                    p.group < dock.groups.len() && matches!(dock.id.as_str(), "left" | "right")
                }))
                .cloned()
                .collect(),
            ..Geometry::default()
        };
        let preview = self.off_panel_target(&only_sides, bounds, x, y, t)?;
        let near = |r: Rect| {
            let edge = (x - r.x)
                .abs()
                .min((x - r.x - r.w).abs())
                .min((y - r.y).abs())
                .min((y - r.y - r.h).abs());
            edge <= FLOATING_EDGE
        };
        let ok = match preview.target {
            DropTarget::Edge(Edge::Left | Edge::Right) => true,
            DropTarget::Split { dock, .. }
                if matches!(self.docks[dock].id.as_str(), "left" | "right") =>
            {
                let panels: Vec<Rect> = geometry
                    .panels
                    .iter()
                    .filter(|p| p.dock == dock)
                    .map(|p| p.rect)
                    .collect();
                let column = panels.iter().copied().reduce(|a, b| Rect {
                    x: a.x.min(b.x),
                    y: a.y.min(b.y),
                    w: (a.x + a.w).max(b.x + b.w) - a.x.min(b.x),
                    h: (a.y + a.h).max(b.y + b.h) - a.y.min(b.y),
                });
                column.is_some_and(near)
                    || panels
                        .iter()
                        .any(|r| (y - r.y).abs().min((y - r.y - r.h).abs()) <= FLOATING_SEAM)
            }
            _ => false,
        };
        ok.then_some(preview)
    }

    /// Applies a floating drop to a copy. Adding the source panel can insert
    /// a dock before the destination, so resolve the displayed dock by ID.
    pub(crate) fn plan_floating_drop(
        &self,
        id: &str,
        target: DropTarget,
        panels: &Panels,
    ) -> anyhow::Result<Self> {
        let mut next = self.clone();
        next.show_panel(id, panels)?;
        let target = match target {
            DropTarget::Split { dock, group } => {
                let destination = self
                    .docks
                    .get(dock)
                    .filter(|dock| group <= dock.groups.len())
                    .ok_or_else(|| anyhow::anyhow!("Unknown group"))?;
                let dock = next
                    .docks
                    .iter()
                    .position(|dock| dock.id == destination.id)
                    .ok_or_else(|| anyhow::anyhow!("Unknown dock"))?;
                DropTarget::Split { dock, group }
            }
            DropTarget::Edge(_) => target,
            _ => anyhow::bail!("Invalid floating panel target"),
        };
        next.move_panel_to(id, target)?;
        Ok(next)
    }

    /// The zones over panel `p` (see [`Layout::drop_target`]). `groupable`
    /// false when the dragged panel cannot join a stack (the viewer). None in
    /// the middle of a panel it cannot join.
    fn panel_zone(
        &self,
        geometry: &Geometry,
        p: &Placement,
        x: f32,
        y: f32,
        t: &Tokens,
        groupable: bool,
    ) -> Option<DropPreview> {
        let r = p.rect;
        let tabs = self.placed(p).map_or(&[][..], |g| g.tabs.as_slice());
        let group = groupable && tabs.iter().all(|id| stacks(id));
        let header = geometry.header_rect(p, t);
        let header_end = (r.y + t.metrics.header).min(r.y + r.h);
        let tab = |index: usize| DropPreview {
            target: DropTarget::Tab {
                dock: p.dock,
                group: p.group,
                index,
            },
            rect: Rect {
                y: header_end,
                h: (r.y + r.h - header_end).max(0.),
                ..r
            },
            near: Near::Tab(p.dock, p.group),
        };
        if group && header.contains(x, y) {
            // Before the first tab whose middle is right of the pointer.
            let spans = geometry
                .tabs
                .get(&(p.dock, p.group))
                .cloned()
                .unwrap_or_else(|| {
                    let n = tabs.len().max(1);
                    let w = r.w / n as f32;
                    (0..n)
                        .map(|i| (i, r.x + w * i as f32, r.x + w * (i + 1) as f32))
                        .collect()
                });
            let index = spans
                .iter()
                .find(|(_, left, right)| x < (left + right) / 2.)
                // Authored strips can change the order or clip tabs. The
                // trailing space belongs after the last actually painted
                // tab, not necessarily after the last logical tab.
                .map_or_else(|| spans.last().map_or(tabs.len(), |(i, ..)| (i + 1).min(tabs.len())), |(i, ..)| *i);
            return Some(tab(index));
        }
        let across = self.docks.get(p.dock).is_some_and(|d| self.horizontal_docks.contains(&d.id));
        // Compare distances as fractions of the visible panel. A corner
        // belongs to the closest edge, even in a very wide timeline.
        let visible = geometry.side_docks.get(&p.dock).map_or(r, |v| r.intersection(*v));
        let top = header.y + header.h;
        if !across && y >= top && visible.w >= 2. * t.metrics.value_column + t.metrics.dock_gap {
            let u = (x - visible.x) / visible.w;
            let v = (y - top) / (visible.y + visible.h - top).max(1.);
            let edge = u.min(1. - u);
            if edge < 0.22 && edge < v.min(1. - v) {
                let right = u > 0.5;
                return Some(DropPreview {
                    target: DropTarget::Split { dock: p.dock, group: p.group + usize::from(right) },
                    near: Near::Side(p.dock, p.group, right),
                    rect: visible.half(right, true, t.metrics.dock_gap),
                });
            }
        }
        let relative = if across {
            (x - r.x) / r.w.max(1.)
        } else if y < header_end {
            0.
        } else {
            (y - header_end) / (r.y + r.h - header_end).max(1.)
        };
        let split = |below: bool| {
            DropPreview {
                target: DropTarget::Split {
                    dock: p.dock,
                    group: p.group + usize::from(below),
                },
                rect: r.half(below, across, t.metrics.dock_gap),
                near: if below {
                    Near::Below(p.dock, p.group)
                } else {
                    Near::Above(p.dock, p.group)
                },
            }
        };
        if relative < BODY_EDGE {
            Some(split(false))
        } else if relative > 1. - BODY_EDGE {
            Some(split(true))
        } else {
            group.then(|| tab(tabs.len()))
        }
    }
    /// Resolve a real drag: the target under the pointer and, as its preview,
    /// exactly where the panel would be once dropped there (the move applied
    /// to a copy and laid out). No target when the drop would change nothing
    /// or can't be made, so a drop always lands where the preview showed.
    pub fn drop_target_for(
        &self,
        geometry: &Geometry,
        bounds: Rect,
        at: (f32, f32),
        t: &Tokens,
        id: &str,
        stack: bool,
    ) -> Option<DropPreview> {
        match self.drop_outcome(geometry, bounds, at, t, id, stack) {
            DropOutcome::Drop(preview) => Some(preview),
            _ => None,
        }
    }
    /// [`Layout::drop_target_for`], telling apart a drop that would leave the
    /// panel where it is (the original app's “already here”) from a point
    /// that is no drop zone at all.
    pub fn drop_outcome(
        &self,
        geometry: &Geometry,
        bounds: Rect,
        at: (f32, f32),
        t: &Tokens,
        id: &str,
        stack: bool,
    ) -> DropOutcome {
        let mut preview = match self.drag_zone(geometry, bounds, at, t, id, stack) {
            Ok(preview) => preview,
            Err(outcome) => return outcome,
        };
        let mut next = self.clone();
        if next.apply_drop(id, &preview, stack).is_err() {
            return DropOutcome::Nowhere;
        }
        if next == *self {
            return DropOutcome::Here;
        }
        let Some((dock, group, _)) = next.find(id) else {
            return DropOutcome::Nowhere;
        };
        match next
            .geometry(bounds, t)
            .panels
            .into_iter()
            .find(|p| (p.dock, p.group) == (dock, group))
        {
            Some(p) => {
                preview.rect = p.rect;
                DropOutcome::Drop(preview)
            }
            None => DropOutcome::Nowhere,
        }
    }

    /// Hit-test the frozen zones without solving a prospective layout.
    pub(crate) fn drag_zone(
        &self,
        geometry: &Geometry,
        bounds: Rect,
        at: (f32, f32),
        t: &Tokens,
        id: &str,
        stack: bool,
    ) -> Result<DropPreview, DropOutcome> {
        let Some((di, gi, _)) = self.find(id) else {
            return Err(DropOutcome::Nowhere);
        };
        let Some(mut preview) = self.drop_target(geometry, bounds, at.0, at.1, t) else {
            return Err(DropOutcome::Nowhere);
        };
        let whole = whole_source(self, di, gi, stack);
        // Over the very stack being moved: it is already there.
        if whole
            && geometry
                .panels
                .iter()
                .any(|p| (p.dock, p.group) == (di, gi) && p.rect.contains(at.0, at.1))
        {
            return Err(DropOutcome::Here);
        }
        let source_stacks =
            stacks(id) && (!stack || self.docks[di].groups[gi].tabs.iter().all(|id| stacks(id)));
        if !source_stacks && let DropTarget::Tab { dock, group, .. } = preview.target {
            // A panel that joins no tabs docks above or below the panel.
            let Some(p) = geometry
                .panels
                .iter()
                .find(|p| (p.dock, p.group) == (dock, group))
            else {
                return Err(DropOutcome::Nowhere);
            };
            preview = self.panel_zone(geometry, p, at.0, at.1, t, false).ok_or(DropOutcome::Nowhere)?;
        } else if !stack
            && let DropTarget::Tab { dock, group, .. } = preview.target
            && let Some(p) = geometry.panels.iter().find(|p| (p.dock, p.group) == (dock, group))
            && geometry.header_rect(p, t).contains(at.0, at.1)
        {
            // Off its tabs a header is the top of the panel, where a hand
            // goes to put something before it.
            preview = self.panel_zone(geometry, p, at.0, p.rect.y, t, false).ok_or(DropOutcome::Nowhere)?;
        }
        Ok(preview)
    }
    /// The tab that shows in group `g` of dock `d` once `moving` (one tab,
    /// unless `stack`) has left it: what a drop against that group is named
    /// after and lands beside.
    pub fn shown_after(&self, d: usize, g: usize, moving: &str, stack: bool) -> Option<String> {
        let group = self.docks.get(d)?.groups.get(g)?;
        if stack || group.active() != moving || group.tabs.len() < 2 {
            return Some(group.active().to_owned());
        }
        let rest: Vec<&String> = group.tabs.iter().filter(|t| *t != moving).collect();
        rest.get(group.active.min(rest.len() - 1))
            .map(|t| (*t).clone())
    }
    /// The panel a drop's preview names as the one it lands against (above
    /// or below it).
    pub fn neighbour(&self, near: Near, moving: &str, stack: bool) -> Option<String> {
        match near {
            Near::Above(d, g) | Near::Below(d, g) => self.shown_after(d, g, moving, stack),
            _ => None,
        }
    }
    /// A release over `preview`: the move, then the neighbour's share
    /// (`drop_panel`). The preview is worked out with this same call, so the
    /// panel lands exactly where the chip and the preview said.
    pub fn apply_drop(
        &mut self,
        id: &str,
        preview: &DropPreview,
        stack: bool,
    ) -> anyhow::Result<()> {
        if let Near::Side(dock, group, _) = preview.near {
            let anchor = self.shown_after(dock, group, id, stack)
                .ok_or_else(|| anyhow::anyhow!("Unknown split destination"))?;
            let mut next = self.clone();
            next.move_to(id, preview.target, stack)?;
            let Some((d, g, _)) = next.find(&anchor) else { return Ok(()) };
            let Some((md, mg, _)) = next.find(id) else { return Ok(()) };
            if d != md || g.abs_diff(mg) != 1 { return Ok(()) }
            let neighbour = next.docks[d].groups[g].tabs[0].clone();
            let moved = next.docks[d].groups[mg].tabs[0].clone();
            let band = next.row_groups.get(&neighbour).cloned()
                .unwrap_or_else(|| format!("row-{neighbour}"));
            next.row_groups.insert(neighbour.clone(), band.clone());
            next.row_groups.insert(moved.clone(), band);
            next.docks[d].groups[mg].size = next.docks[d].groups[g].size;
            let half = next.row_widths.get(&neighbour).copied().unwrap_or(1.) / 2.;
            next.row_widths.insert(neighbour, half);
            next.row_widths.insert(moved, half);
            *self = next;
            return Ok(());
        }
        let neighbour = self.neighbour(preview.near, id, stack);
        self.drop_panel(id, preview.target, stack, neighbour.as_deref())
    }
    /// A drag's drop with the panels as `shown`: nobody else's place changes
    /// for it.
    pub fn drop_in(
        &mut self,
        id: &str,
        preview: &DropPreview,
        stack: bool,
        shown: &Geometry,
        t: &Tokens,
    ) -> anyhow::Result<()> {
        let before = self.clone();
        self.apply_drop(id, preview, stack)?;
        self.keep_heights(&before, id, preview, stack, shown, t);
        Ok(())
    }
    /// After `id` came to `preview` from the layout `before`, shown as
    /// `shown`: put beside another panel it takes the half of it the drag
    /// showed; moved within its column it keeps its height. Every other
    /// panel there keeps its own.
    pub(crate) fn keep_heights(
        &mut self,
        before: &Layout,
        id: &str,
        preview: &DropPreview,
        stack: bool,
        shown: &Geometry,
        t: &Tokens,
    ) {
        let (DropTarget::Split { dock, .. }, Near::Above(_, aimed) | Near::Below(_, aimed)) =
            (preview.target, preview.near)
        else {
            return;
        };
        let Some((nd, _, _)) = self.find(id) else { return };
        if self == before || self.horizontal_docks.contains(&self.docks[nd].id) || !self.row_groups.is_empty() {
            return;
        }
        let height = |group| {
            let at = |p: &&Placement| (p.dock, p.group) == (dock, group);
            shown.panels.iter().find(at).map(|p| p.rect.h)
        };
        let source = before.find(id).map(|(d, g, _)| (d, g));
        let within = source.filter(|&(d, g)| d == dock && whole_source(before, d, g, stack)).map(|(_, g)| g);
        let half = height(aimed).map(|h| (h - t.metrics.dock_gap) / 2.);
        let Some(own) = within.map_or(half, height) else { return };
        // Each stack that stays, by a tab that stays in it.
        let mut heights = vec![(id, own, true)];
        for (index, group) in before.docks[dock].groups.iter().enumerate() {
            let stays = group.tabs.iter().find(|tab| *tab != id);
            let (Some(tab), Some(h)) = (stays.filter(|_| within != Some(index)), height(index)) else {
                continue;
            };
            let part = index == aimed && within.is_none();
            heights.push((tab, if part { own } else { h }, part));
        }
        let side = shown.side_docks.contains_key(&dock);
        if side && t.even_side_panels {
            return;
        }
        let mut flexible = !side;
        for group in &mut self.docks[nd].groups {
            let of = heights.iter().find(|(tab, ..)| group.tabs.iter().any(|t| t == tab));
            let Some(&(tab, h, part)) = of.filter(|_| !group.collapsed) else { continue };
            if group.size.is_some() {
                group.size = Some(h);
            } else if side {
                // Properties keeps following what it shows.
                if part || !is_properties(group.active()) {
                    self.flex_bases.insert(group.tabs[0].clone(), h);
                }
            } else if flexible && tab != id {
                // One takes up what a window's resize gives.
                flexible = false;
            } else {
                group.size = Some(h);
            }
        }
    }
    /// Validated, atomic move. Destination indices address the original layout.
    pub fn move_panel_to(&mut self, id: &str, target: DropTarget) -> anyhow::Result<()> {
        self.move_to(id, target, false)
    }
    /// A drag's drop: the move, then a panel put above or below another
    /// (`neighbour`, the panel the preview showed it against) takes half of
    /// that panel's height, as the preview showed. A sized neighbour would
    /// otherwise keep all of it and leave the panel its least, two rows; a
    /// flexible one already shares the room with it.
    pub fn drop_panel(
        &mut self,
        id: &str,
        target: DropTarget,
        stack: bool,
        neighbour: Option<&str>,
    ) -> anyhow::Result<()> {
        self.move_to(id, target, stack)?;
        let (DropTarget::Split { .. }, Some(neighbour)) = (target, neighbour) else {
            return Ok(());
        };
        let (Some((nd, ng, _)), Some((md, mg, _))) = (self.find(neighbour), self.find(id)) else {
            return Ok(());
        };
        if nd != md || ng == mg {
            return Ok(());
        }
        let groups = &mut self.docks[nd].groups;
        if groups[ng].collapsed {
            return Ok(());
        }
        if let Some(size) = groups[ng].size {
            let half = size / 2.;
            groups[ng].size = Some(half);
            groups[mg].size = Some(half);
        }
        Ok(())
    }
    /// Moves a panel, or with `stack` its whole stack: header drags retain
    /// tab order, active tab and the stack's size.
    pub fn move_to(&mut self, id: &str, target: DropTarget, stack: bool) -> anyhow::Result<()> {
        let (di, gi, ti) = self
            .find(id)
            .ok_or_else(|| anyhow::anyhow!("Unknown panel"))?;
        match target {
            DropTarget::Tab { dock, group, index } => {
                let dest = self
                    .docks
                    .get(dock)
                    .and_then(|d| d.groups.get(group))
                    .ok_or_else(|| anyhow::anyhow!("Unknown group"))?;
                if (dock, group) == (di, gi) {
                    return if stack {
                        Ok(())
                    } else {
                        self.reorder_tab(dock, group, ti, index)
                    };
                }
                anyhow::ensure!(
                    stacks(id)
                        && (!stack || self.docks[di].groups[gi].tabs.iter().all(|id| stacks(id)))
                        && dest.tabs.iter().all(|id| stacks(id)),
                    "Viewer cannot join a tab stack"
                );
            }
            DropTarget::Split { dock, group } => {
                anyhow::ensure!(
                    self.docks
                        .get(dock)
                        .is_some_and(|d| group <= d.groups.len()),
                    "Unknown group"
                );
                if (stack || self.docks[di].groups[gi].tabs.len() == 1)
                    && dock == di
                    && (group == gi || group == gi + 1)
                {
                    return Ok(());
                }
            }
            DropTarget::Beside { dock, after } => {
                let d = self
                    .docks
                    .get(dock)
                    .ok_or_else(|| anyhow::anyhow!("Unknown dock"))?;
                anyhow::ensure!(
                    !is_band(&d.id) && !(d.id == "right" && after),
                    "No column there"
                );
                // A lone panel beside its own column changes nothing.
                if whole_source(self, di, gi, stack) && dock == di && d.groups.len() == 1 {
                    return Ok(());
                }
            }
            DropTarget::Edge(_) => {}
        }
        let mut next = self.clone();
        // Capture both bases before changing either first tab. A moved tab
        // must not carry its source group's basis into the destination.
        let destination_basis = match target {
            DropTarget::Tab { dock, group, .. } => next
                .flex_bases
                .remove(&next.docks[dock].groups[group].tabs[0]),
            _ => None,
        };
        let source = &mut next.docks[di].groups[gi];
        let first = source.tabs[0].clone();
        let source_basis = next.flex_bases.remove(&first);
        // A stack keeps its height within its dock; in another dock it
        // shares the room (its old height means nothing there).
        let same_dock = match target {
            DropTarget::Tab { dock, .. } | DropTarget::Split { dock, .. } => dock == di,
            DropTarget::Beside { .. } | DropTarget::Edge(_) => false,
        };
        let moved = if stack {
            Group {

                tabs: std::mem::take(&mut source.tabs),
                active: source.active,
                size: source.size.filter(|_| same_dock),
                collapsed: false,
            }
        } else {
            let item = source.tabs.remove(ti);
            if ti < source.active {
                source.active -= 1;
            }
            self::group(&[&item], None)
        };
        rekey_basis(&mut next.row_groups, &first, source);
        rekey_basis(&mut next.row_widths, &first, source);
        if let Some(basis) = source_basis {
            if let Some(first) = source.tabs.first() {
                next.flex_bases.insert(first.clone(), basis);
            } else if same_dock && !matches!(target, DropTarget::Tab { .. }) {
                next.flex_bases.insert(moved.tabs[0].clone(), basis);
            }
        }
        match target {
            DropTarget::Tab { dock, group, index } => {
                let g = &mut next.docks[dock].groups[group];
                let destination_first = g.tabs[0].clone();
                let index = index.min(g.tabs.len());
                g.active = index + moved.active;
                g.tabs.splice(index..index, moved.tabs);
                rekey_basis(&mut next.row_groups, &destination_first, g);
                rekey_basis(&mut next.row_widths, &destination_first, g);
                if let Some(basis) = destination_basis {
                    next.flex_bases.insert(g.tabs[0].clone(), basis);
                }
                next.docks[dock].collapsed = false;
            }
            DropTarget::Split { dock, group } => {
                next.docks[dock].groups.insert(group, moved);
                next.docks[dock].collapsed = false;
            }
            DropTarget::Beside { dock, after } => {
                // Half the width of the column it is put beside, which gives
                // it up; beside the fluid column, a left dock's width.
                let width = match next.docks[dock].size {
                    Some(w) => {
                        next.docks[dock].size = Some(w / 2.);
                        w / 2.
                    }
                    None => DEFAULT_LEFT,
                };
                let mut n = 1;
                while next.docks.iter().any(|d| d.id == format!("column-{n}")) {
                    n += 1;
                }
                let column = self::dock(&format!("column-{n}"), Some(width), vec![moved]);
                let at = if next.docks[dock].id == "right" {
                    dock
                } else {
                    dock + usize::from(after)
                };
                next.docks.insert(at, column);
            }
            DropTarget::Edge(edge) => {
                if let Some(d) = next.docks.iter_mut().find(|d| d.id == edge.dock_id()) {
                    if d.collapsed {
                        d.groups.insert(0, moved);
                    } else {
                        d.groups.push(moved);
                    }
                    d.collapsed = false;
                } else {
                    let size = match edge {
                        Edge::Left => DEFAULT_LEFT,
                        Edge::Right => DEFAULT_RIGHT,
                        Edge::Bottom => DEFAULT_TIMELINE,
                        Edge::Top => DEFAULT_TOP,
                    };
                    next.add_dock(dock(edge.dock_id(), Some(size), vec![moved]));
                }
            }
        }
        next.commit(self)
    }
    /// Keyboard/AX counterpart to the pointer zones, resolved by stable panel id.
    pub fn place_relative(
        &mut self,
        id: &str,
        target: &str,
        placement: &str,
    ) -> anyhow::Result<()> {
        let (dock, group, _) = self
            .find(target)
            .ok_or_else(|| anyhow::anyhow!("Unknown target panel"))?;
        let target = match placement {
            "group" => DropTarget::Tab {
                dock,
                group,
                index: usize::MAX,
            },
            "above" => DropTarget::Split { dock, group },
            "below" => DropTarget::Split {
                dock,
                group: group + 1,
            },
            "left" | "right" => DropTarget::Beside {
                dock,
                after: placement == "right",
            },
            _ => anyhow::bail!("Unknown placement"),
        };
        self.move_panel_to(id, target)
    }
    /// Reorders a tab within its group; the moved tab becomes active.
    pub fn reorder_tab(
        &mut self,
        dock: usize,
        group: usize,
        from: usize,
        to: usize,
    ) -> anyhow::Result<()> {
        let g = self
            .docks
            .get_mut(dock)
            .and_then(|d| d.groups.get_mut(group))
            .ok_or_else(|| anyhow::anyhow!("Unknown group"))?;
        anyhow::ensure!(from < g.tabs.len(), "Unknown tab");
        let first = g.tabs[0].clone();
        let item = g.tabs.remove(from);
        // `to` is an insertion slot in the original list; account for the removal.
        let to = if to > from { to - 1 } else { to }.min(g.tabs.len());
        g.tabs.insert(to, item);
        g.active = to;
        rekey_basis(&mut self.flex_bases, &first, g);
        rekey_basis(&mut self.row_groups, &first, g);
        rekey_basis(&mut self.row_widths, &first, g);
        Ok(())
    }
    /// Closes a panel. The viewer cannot be closed.
    pub fn close_panel(&mut self, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(closable(id), "The viewer cannot be closed");
        let (di, gi, ti) = self
            .find(id)
            .ok_or_else(|| anyhow::anyhow!("Unknown panel"))?;
        let mut next = self.clone();
        let dock = &next.docks[di];
        let alone = dock.groups[gi].tabs.len() == 1;
        let place = ClosedPlace {
            dock: dock.id.clone(),
            dock_size: dock.size,
            group: gi,
            tab: (!alone).then_some(ti),
            size: dock.groups[gi].size,
        };
        // A built-in workspace has a home for each panel; a plain close there
        // forgets the place. A workspace someone made has only its places, and
        // the Outliner's home is wherever it last stood.
        if id == OUTLINER || !Layout::has_preset(&next.workspace) {
            next.closed.insert(id.into(), place);
        }
        let g = &mut next.docks[di].groups[gi];
        let first = g.tabs[0].clone();
        g.tabs.remove(ti);
        rekey_basis(&mut next.flex_bases, &first, g);
        rekey_basis(&mut next.row_groups, &first, g);
        rekey_basis(&mut next.row_widths, &first, g);
        // The showing tab keeps showing when a tab before it closes.
        if ti < g.active {
            g.active -= 1;
        }
        next.commit(self)
    }
    /// Closes every other panel in `id`'s tab stack (the original app's
    /// Close Other Panels in Group). The viewer stays.
    pub fn close_others(&mut self, id: &str) -> anyhow::Result<()> {
        let (di, gi, _) = self
            .find(id)
            .ok_or_else(|| anyhow::anyhow!("Unknown panel"))?;
        let mut next = self.clone();
        let g = &mut next.docks[di].groups[gi];
        let first = g.tabs[0].clone();
        g.tabs.retain(|t| t == id || !closable(t));
        rekey_basis(&mut next.flex_bases, &first, g);
        rekey_basis(&mut next.row_groups, &first, g);
        rekey_basis(&mut next.row_widths, &first, g);
        g.active = g.tabs.iter().position(|t| t == id).unwrap_or(0);
        next.commit(self)
    }
    /// Folds `id`'s stack to its header, or opens it again (a double-click
    /// on the header, as in the original app). The viewer never folds.
    /// Whether it changed.
    pub fn toggle_collapsed(&mut self, id: &str) -> bool {
        let Some((di, gi, _)) = self.find(id) else {
            return false;
        };
        let g = &mut self.docks[di].groups[gi];
        if g.tabs.iter().any(|t| t == VIEWER) {
            return false;
        }
        g.collapsed = !g.collapsed;
        true
    }
    /// Before a splitter between two panels is dragged: a folded one beside
    /// it opens again (the original app), so the drag has room to work in.
    pub fn expand_beside(&mut self, divider: &Divider, next: Option<usize>) -> bool {
        let Some(i) = divider.group else {
            // A folded band's own splitter: its stacks open to its size.
            return self.docks.get_mut(divider.dock).is_some_and(|d| {
                is_band(&d.id)
                    && d.groups.iter().all(|g| g.collapsed)
                    && d.groups
                        .iter_mut()
                        .fold(false, |any, g| std::mem::take(&mut g.collapsed) | any)
            });
        };
        let mut changed = false;
        if let Some(d) = self.docks.get_mut(divider.dock) {
            for index in [Some(i), next].into_iter().flatten() {
                if let Some(g) = d.groups.get_mut(index) {
                    changed |= std::mem::take(&mut g.collapsed);
                }
            }
        }
        changed
    }
    /// A double-click on a divider between two panels: each goes back to
    /// its height in the workspace as shipped (a panel the preset has in
    /// this dock), else the two share their room equally. The rest of the
    /// dock keeps what it shows.
    pub fn reset_split(
        &mut self,
        divider: &Divider,
        bounds: Rect,
        t: &Tokens,
        geometry: &Geometry,
        natural: Option<&BTreeMap<String, f32>>,
    ) -> bool {
        let Some(i) = divider.group else {
            return false;
        };
        if !self.placed_in(geometry, divider.dock) {
            return false;
        }
        let Some(j) = geometry.next_group(divider.dock, i) else {
            return false;
        };
        let height = |group: usize| {
            geometry
                .panels
                .iter()
                .find(|p| (p.dock, p.group) == (divider.dock, group))
                .map(|p| p.rect.h)
        };
        let (Some(a), Some(b)) = (height(i), height(j)) else {
            return false;
        };
        let total = a + b;
        let preset = Layout::preset(&self.workspace);
        let id = self.docks[divider.dock].id.clone();
        let shipped = |g: &Group| {
            preset
                .docks
                .iter()
                .find(|d| d.id == id)
                .and_then(|d| {
                    d.groups
                        .iter()
                        .find(|p| p.tabs.iter().any(|tab| g.tabs.contains(tab)))
                })
                .and_then(|p| p.size)
        };
        let groups = &self.docks[divider.dock].groups;
        let (least_a, least_b) = (group_least(&groups[i], t), group_least(&groups[j], t));
        let upper = match (shipped(&groups[i]), shipped(&groups[j])) {
            // Both shipped sized, and squeezed below those sizes: share the
            // room as the shipped workspace does in this window.
            (Some(sa), Some(sb)) if total + 0.5 < sa + sb => {
                let shipped_heights = preset.docks.iter().position(|d| d.id == id).and_then(|pd| {
                    let pg = preset.geometry_impl(bounds, t, natural);
                    let at = |g: &Group| {
                        let gi = preset.docks[pd]
                            .groups
                            .iter()
                            .position(|p| p.tabs.iter().any(|tab| g.tabs.contains(tab)))?;
                        pg.panels
                            .iter()
                            .find(|p| (p.dock, p.group) == (pd, gi))
                            .map(|p| p.rect.h)
                    };
                    Some((at(&groups[i])?, at(&groups[j])?))
                });
                match shipped_heights {
                    Some((ha, hb)) if ha + hb > 0. => total * ha / (ha + hb),
                    _ => total * sa / (sa + sb),
                }
            }
            (Some(s), _) => s,
            (None, Some(s)) => total - s,
            (None, None) => total / 2.,
        };
        let upper = if total >= least_a + least_b {
            upper.clamp(least_a, total - least_b)
        } else {
            a
        };
        if (upper - a).abs() < 0.5 {
            return false;
        }
        // Use the same adjacent-height update as a drag, including the
        // transient basis of fluid side panels and fixed neighbours.
        self.resize_from_geometry(divider, upper - a, bounds, t, geometry, natural);
        true
    }
    pub fn reset_dock(&mut self, divider: &Divider) -> bool {
        if divider.group.is_some() {
            return false;
        }
        let Some(id) = self.docks.get(divider.dock).map(|d| d.id.clone()) else {
            return false;
        };
        let preset = Layout::preset(&self.workspace);
        let size = preset
            .docks
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.size)
            .unwrap_or(match id.as_str() {
                "right" => DEFAULT_RIGHT,
                "bottom" => DEFAULT_TIMELINE,
                "top" => DEFAULT_TOP,
                _ => DEFAULT_LEFT,
            });
        self.docks[divider.dock].size = Some(size);
        true
    }
    /// Shows a panel: activates its tab and reopens its dock, or adds it back to
    /// the dock it occupies in this workspace's preset (else the right dock).
    /// Plain Add creates its own area, like Electron. Only an explicit tab
    /// placement (header +, tab drop, or agent tab_in) joins an existing group.
    pub fn show_panel(&mut self, id: &str, panels: &Panels) -> anyhow::Result<()> {
        if let Some((di, gi, ti)) = self.find(id) {
            self.docks[di].groups[gi].active = ti;
            self.docks[di].collapsed = false;
            return Ok(());
        }
        self.add_panel(id, panels, true)
    }

    /// The Outliner comes with a 3D scene and goes with it: back where it
    /// stood, or the first time under Project, which leaves Properties its
    /// height (without a Project column, above Properties). A workspace with
    /// neither keeps to its own panels. Whether it changed.
    pub fn follow_scene(&mut self, scene: bool) -> bool {
        if self.find(OUTLINER).is_some() == scene {
            return false;
        }
        if !scene {
            return self.close_panel(OUTLINER).is_ok();
        }
        if let Some(place) = self.closed.get(OUTLINER).cloned() {
            let back = self.reopen(OUTLINER, place, false).is_ok();
            if let Some((dock, group, tab)) = self.find(OUTLINER) {
                self.docks[dock].groups[group].active = tab;
            }
            return back;
        }
        self.outliner_home().is_some()
    }

    fn outliner_home(&mut self) -> Option<()> {
        let column = |dock: usize| matches!(self.docks[dock].id.as_str(), "left" | "right");
        let (dock, group) = match self.find("assets") {
            Some((dock, group, _)) if column(dock) => (dock, group + 1),
            _ => self.find("inspector").map(|(dock, group, _)| (dock, group))?,
        };
        let mut next = self.clone();
        next.insert_at(OUTLINER, DropTarget::Split { dock, group });
        let (dock, group, _) = next.find(OUTLINER)?;
        next.docks[dock].groups[group].size = Some(OUTLINER_HEIGHT);
        next.commit(self).ok()
    }

    /// Restores a panel without selecting a tab or expanding its dock.
    pub fn restore_panel(&mut self, id: &str, panels: &Panels) -> anyhow::Result<()> {
        if self.find(id).is_some() {
            return Ok(());
        }
        self.add_panel(id, panels, false)
    }

    fn add_panel(&mut self, id: &str, panels: &Panels, reveal: bool) -> anyhow::Result<()> {
        // A saved tab remains usable as a placeholder while its owner loads.
        anyhow::ensure!(panels.contains(id), "Unknown panel");
        if let Some(place) = self.closed.get(id).cloned() {
            return self.reopen(id, place, reveal);
        }
        let preset = Layout::preset(&self.workspace);
        let home = preset
            .docks
            .iter()
            .find(|d| d.groups.iter().any(|g| g.tabs.iter().any(|t| t == id)))
            .map_or("right", |d| d.id.as_str());
        let mut next = self.clone();
        let g = self::group(&[id], None);
        match next.docks.iter_mut().find(|d| d.id == home) {
            Some(d) => {
                if reveal {
                    d.collapsed = false;
                }
                d.groups.push(g);
            }
            None => {
                let size = preset
                    .docks
                    .iter()
                    .find(|d| d.id == home)
                    .and_then(|d| d.size);
                next.add_dock(dock(home, size.or(Some(DEFAULT_RIGHT)), vec![g]));
            }
        }
        next.commit(self)
    }
    /// Puts a closed panel back where it was: into its stack, or as a stack
    /// of its own at its old slot, bringing back its dock (at its old size)
    /// if closing it emptied that dock.
    fn reopen(&mut self, id: &str, place: ClosedPlace, reveal: bool) -> anyhow::Result<()> {
        let mut next = self.clone();
        next.closed.remove(id);
        let di = match next.docks.iter().position(|d| d.id == place.dock) {
            Some(di) => di,
            None => {
                next.add_dock(dock(&place.dock, place.dock_size, vec![]));
                next.docks.iter().position(|d| d.id == place.dock).unwrap_or(0)
            }
        };
        let d = &mut next.docks[di];
        if d.groups.is_empty() && d.size.is_none() {
            d.size = place.dock_size;
        }
        if reveal {
            d.collapsed = false;
        }
        match place.tab {
            Some(tab) if place.group < d.groups.len() => {
                let g = &mut d.groups[place.group];
                let first = g.tabs[0].clone();
                let at = tab.min(g.tabs.len());
                g.tabs.insert(at, id.into());
                if reveal {
                    g.active = at;
                } else if at <= g.active && g.tabs.len() > 1 {
                    g.active += 1;
                }
                let g = g.clone();
                rekey_basis(&mut next.flex_bases, &first, &g);
                rekey_basis(&mut next.row_groups, &first, &g);
                rekey_basis(&mut next.row_widths, &first, &g);
            }
            _ => {
                let at = place.group.min(d.groups.len());
                d.groups.insert(at, self::group(&[id], place.size));
            }
        }
        next.commit(self)
    }
    /// Puts panel `id` back at `place` without checks (a parked panel kept in
    /// the saved workspace). Out-of-range places land at the nearest end.
    pub fn insert_at(&mut self, id: &str, place: DropTarget) {
        if self.find(id).is_some() {
            return;
        }
        let single = || self::group(&[id], None);
        match place {
            DropTarget::Tab { dock, group, index } => {
                match self
                    .docks
                    .get_mut(dock)
                    .and_then(|d| d.groups.get_mut(group))
                {
                    Some(g) => {
                        let at = index.min(g.tabs.len());
                        let first = g.tabs[0].clone();
                        g.tabs.insert(at, id.into());
                        rekey_basis(&mut self.flex_bases, &first, g);
                        rekey_basis(&mut self.row_groups, &first, g);
                        rekey_basis(&mut self.row_widths, &first, g);
                        if at <= g.active && g.tabs.len() > 1 {
                            g.active += 1;
                        }
                    }
                    None => self.insert_at(id, DropTarget::Split { dock, group }),
                }
            }
            DropTarget::Split { dock, group } => match self.docks.get_mut(dock) {
                Some(d) => {
                    let at = group.min(d.groups.len());
                    d.groups.insert(at, single());
                }
                None => self.add_dock(dock_for("right", single())),
            },
            DropTarget::Edge(edge) => {
                match self.docks.iter_mut().find(|d| d.id == edge.dock_id()) {
                    Some(d) => d.groups.push(single()),
                    None => self.add_dock(dock_for(edge.dock_id(), single())),
                }
            }
            DropTarget::Beside { dock, .. } => {
                self.insert_at(id, DropTarget::Split { dock, group: 0 })
            }
        }
    }
    /// Adds a dock where its id puts it: a left dock is the first column.
    fn add_dock(&mut self, d: Dock) {
        if d.id == "left" {
            self.docks.insert(0, d);
        } else {
            self.docks.push(d);
        }
    }
    /// Panel ids currently in the layout, in dock/group/tab order.
    pub fn open_panels(&self) -> Vec<&str> {
        self.docks
            .iter()
            .flat_map(|d| d.groups.iter())
            .flat_map(|g| g.tabs.iter().map(String::as_str))
            .collect()
    }
    /// The stack a placement from a layout pass names. Geometry is cached
    /// from the last pass, so between a layout change (a panel closed from
    /// its menu) and the next pass it can name a stack that is gone: event
    /// handlers read it through here, never by index.
    pub fn placed(&self, p: &Placement) -> Option<&Group> {
        self.docks.get(p.dock)?.groups.get(p.group)
    }
    /// Every stack `geometry` places in `dock` still exists (see
    /// [`Layout::placed`]); a resize from an older pass does nothing.
    fn placed_in(&self, geometry: &Geometry, dock: usize) -> bool {
        self.docks.get(dock).is_some_and(|d| {
            geometry
                .panels
                .iter()
                .all(|p| p.dock != dock || p.group < d.groups.len())
        })
    }
    pub fn find(&self, id: &str) -> Option<(usize, usize, usize)> {
        self.docks.iter().enumerate().find_map(|(di, d)| {
            d.groups
                .iter()
                .enumerate()
                .find_map(|(gi, g)| g.tabs.iter().position(|p| p == id).map(|ti| (di, gi, ti)))
        })
    }
    /// Normalizes empty groups/active tabs, validates, then replaces `into`.
    fn commit(mut self, into: &mut Layout) -> anyhow::Result<()> {
        for d in &mut self.docks {
            d.groups.retain(|g| !g.tabs.is_empty());
        }
        // A column made by a drop goes when its last panel leaves.
        self.docks
            .retain(|d| !(d.groups.is_empty() && d.id.starts_with("column-")));
        for d in &mut self.docks {
            for g in &mut d.groups {
                g.active = g.active.min(g.tabs.len() - 1);
            }
            if d.groups.iter().all(|g| g.size.is_some())
                && let Some(g) = d.groups.first_mut()
            {
                g.size = None;
            }
        }
        self.validate()?;
        *into = self;
        Ok(())
    }
    pub fn move_panel(
        &mut self,
        id: &str,
        to_dock: usize,
        to_group: usize,
        as_tab: bool,
    ) -> anyhow::Result<()> {
        let target = if as_tab {
            DropTarget::Tab {
                dock: to_dock,
                group: to_group,
                index: usize::MAX,
            }
        } else {
            DropTarget::Split {
                dock: to_dock,
                group: to_group,
            }
        };
        self.move_panel_to(id, target)
    }
}
/// Minimum height for any tab that could be shown in this group.
pub fn least_height(tabs: &[String], t: &Tokens) -> f32 {
    tabs.iter().fold(t.metrics.panel_least, |least, id| {
        least.max(match id.as_str() {
            "timeline" => t.metrics.header + 2. * t.metrics.ruler + 3. * t.metrics.track_row,
            "agent" => t.agent_panel_minimum_height(),
            _ => t.metrics.panel_least,
        })
    })
}
/// A group's least height: its header alone while it is folded.
pub fn group_least(g: &Group, t: &Tokens) -> f32 {
    if g.collapsed {
        t.metrics.header
    } else {
        least_height(&g.tabs, t)
    }
}
/// A band dock (the timeline's row) whose stacks are all folded is only
/// their headers: the columns above take the room, so a folded timeline
/// reads as folded rather than as an empty panel. Its size is kept for
/// when a stack opens again.
fn folded_band(d: &Dock, t: &Tokens) -> Option<f32> {
    (!d.groups.is_empty()
        && d.groups
            .iter()
            .all(|g| g.collapsed && !g.tabs.iter().any(|id| id == VIEWER)))
    .then(|| {
        t.metrics.header * d.groups.len() as f32
            + t.metrics.dock_gap * d.groups.len().saturating_sub(1) as f32
    })
}
/// Electron's minimum for a fluid side panel, before content preference.
pub const SIDE_FLUID_FLOOR: f32 = 200.;
/// Compact minimum for a non-Properties side panel whose measured content is
/// genuinely shorter than `SIDE_FLUID_FLOOR` (e.g. Project with 1–2 items),
/// avoiding wasted empty space while keeping a usable panel body.
const SIDE_COMPACT_FLOOR: f32 = 120.;
/// Comfortable height for an auto-sized Agent panel when competing in a
/// multi-panel column (welcome + composer without empty void).
const AGENT_COMFORT_FLOOR: f32 = 280.;
/// Comfortable browsing floor for an already-scrolling list/inspector panel
/// when trimming excess height to keep sibling panels visible.
const SCROLLING_PANEL_COMFORT: f32 = 300.;
const SCROLLING_PROPERTIES_COMFORT: f32 = 280.;

/// Threads reports its pinned composer's height, including when a draft grows.
fn side_group_minimum(g: &Group, t: &Tokens, measured: Option<f32>) -> f32 {
    let minimum = group_least(g, t);
    if !g.collapsed && g.active() == "agent" {
        minimum.max(measured.unwrap_or(0.))
    } else {
        minimum
    }
}

fn side_group_resize_floor(g: &Group, t: &Tokens, measured: Option<f32>) -> f32 {
    let minimum = side_group_minimum(g, t, measured);
    if g.collapsed || g.size.is_some() || g.active() == "agent" {
        minimum
    } else if is_properties(g.active()) {
        minimum.max(side_panel_floor(g.active()))
    } else if let Some(h) = measured.filter(|h| h.is_finite() && *h > 0.) {
        minimum.max(h.clamp(SIDE_COMPACT_FLOOR, SIDE_FLUID_FLOOR))
    } else {
        minimum.max(SIDE_FLUID_FLOOR)
    }
}

fn is_properties(id: &str) -> bool {
    matches!(id, "inspector" | "properties")
}

fn is_agent_panel(id: &str) -> bool {
    matches!(id, "agent" | "threads" | "chat")
}

fn side_panel_floor(id: &str) -> f32 {
    if is_properties(id) { 150. } else { SIDE_FLUID_FLOOR }
}

fn side_panel_fraction(id: &str) -> f32 {
    if is_properties(id) { 0.8 } else { 0.6 }
}

/// The automatic floor includes useful content space, capped before long lists
/// take over the window. A saved splitter basis or fixed size remains authoritative.
pub fn side_group_floor(g: &Group, window_height: f32, t: &Tokens, natural: Option<f32>) -> f32 {
    let minimum = side_group_minimum(g, t, natural);
    if g.collapsed {
        return minimum;
    }
    if let Some(size) = g.size {
        return size.max(minimum);
    }
    let initial = match g.active() {
        id if is_properties(id) => side_panel_floor(id),
        "fxbrowser" | "effects" | "agent" | "threads" | "chat" => 400.,
        "easing" | "assets" | "project" | "layer-effects" | "outliner" => 320.,
        _ => SIDE_FLUID_FLOOR,
    };
    let preferred = natural.filter(|h| g.active() != "agent" && h.is_finite() && *h > 0.);
    let base_floor = side_panel_floor(g.active());
    let floor = if preferred.is_some() && !is_properties(g.active()) {
        SIDE_COMPACT_FLOOR.max(minimum)
    } else {
        base_floor
    };
    let fraction = side_panel_fraction(g.active());
    preferred
        .unwrap_or(initial)
        .clamp(floor, (window_height * fraction).max(base_floor))
        .max(minimum)
}

/// Settings › General › Interface › Split Side Panels Evenly: a side
/// column's open stacks share its height equally, whatever they show, and
/// scroll inside themselves. A splitter dragged since then gives each its own
/// share of the column. The column itself scrolls only when it is too short
/// for every stack's least height.
fn even_side_heights(
    groups: &[Group],
    viewport_height: f32,
    t: &Tokens,
    natural: &BTreeMap<String, f32>,
    bases: &BTreeMap<String, f32>,
) -> Vec<f32> {
    let gaps = t.metrics.dock_gap * groups.len().saturating_sub(1) as f32;
    let mut heights: Vec<f32> = groups
        .iter()
        .map(|g| side_group_minimum(g, t, natural.get(g.active()).copied()))
        .collect();
    let mut open: Vec<usize> = (0..groups.len()).filter(|&i| !groups[i].collapsed).collect();
    let folded: f32 = (0..groups.len()).filter(|i| !open.contains(i)).map(|i| heights[i]).sum();
    let mut room = (viewport_height - gaps - folded).max(0.);
    let equal = room / open.len().max(1) as f32;
    let share = |i: usize| {
        let basis = bases.get(&groups[i].tabs[0]).copied();
        basis.filter(|h| h.is_finite() && *h > 0.).unwrap_or(equal.max(1.))
    };
    // A stack whose share is under its least height keeps that; the others
    // split what is left.
    loop {
        let total: f32 = open.iter().map(|&i| share(i)).sum();
        let (short, fits): (Vec<usize>, Vec<usize>) =
            open.iter().copied().partition(|&i| room * share(i) / total < heights[i]);
        if short.is_empty() {
            for i in fits {
                heights[i] = room * share(i) / total;
            }
            return heights;
        }
        room = (room - short.iter().map(|&i| heights[i]).sum::<f32>()).max(0.);
        open = fits;
    }
}

fn side_group_heights(
    groups: &[Group],
    viewport_height: f32,
    window_height: f32,
    t: &Tokens,
    natural: &BTreeMap<String, f32>,
    bases: &BTreeMap<String, f32>,
) -> Vec<f32> {
    let open_count = groups.iter().filter(|g| !g.collapsed).count();
    let is_auto = |g: &Group| !g.collapsed && g.size.is_none() && !bases.contains_key(&g.tabs[0]);
    // Size only the stock right-hand pair. A manual resize takes precedence.
    if let [upper, lower] = groups
        && is_auto(upper) && is_auto(lower)
        && upper.tabs[0] == "inspector" && lower.tabs[0] == "fxbrowser"
    {
        let available = (viewport_height - t.metrics.dock_gap).max(0.);
        let floor = |g: &Group| side_group_minimum(g, t, natural.get(g.active()).copied());
        let top_min = floor(upper);
        let lower_min = floor(lower);
        let fraction = if t.aqua() { 215. / 521. } else { 218. / 524. };
        let bottom = (available * fraction).round().min(available - top_min).max(lower_min);
        return vec![(available - bottom).max(top_min), bottom];
    }
    let measured_content = |g: &Group| {
        (g.active() != "agent")
            .then(|| natural.get(g.active()).copied())
            .flatten()
            .filter(|h| h.is_finite() && *h > 0.)
    };
    let mut heights: Vec<f32> = groups
        .iter()
        .map(|g| {
            let measured = natural.get(g.active()).copied();
            if !g.collapsed && g.size.is_none()
                && let Some(basis) = bases.get(&g.tabs[0])
            {
                basis.max(side_group_resize_floor(g, t, measured))
            } else {
                let mut h = side_group_floor(g, window_height, t, measured);
                if is_auto(g) && open_count >= 2 {
                    let minimum = side_group_minimum(g, t, measured);
                    let id = g.active();
                    if is_agent_panel(id) && open_count >= 3 {
                        let target = (viewport_height * 0.42)
                            .clamp(minimum.max(AGENT_COMFORT_FLOOR), 400.);
                        h = h.min(target).max(minimum);
                    } else if measured_content(g).is_some() {
                        // In a multi-panel side column (e.g. left dock above the
                        // timeline), cap huge panels against the column viewport
                        // rather than the full window so one long list doesn't
                        // monopolize the column, while finite control panels
                        // still fit without internal double-scrolling.
                        let share = if open_count == 2 {
                            if is_properties(id) { 0.75 } else { 0.72 }
                        } else {
                            0.68
                        };
                        let cap = (viewport_height * share)
                            .max(side_group_resize_floor(g, t, measured));
                        h = h.min(cap).max(minimum);
                    }
                }
                h
            }
        })
        .collect();
    // Beside the Agent, Properties is no taller than what it shows: a saved
    // share past its content would be blank space the Agent's conversation
    // could use. Longer fields keep the share and scroll inside it.
    if groups.iter().any(|g| !g.collapsed && is_agent_panel(g.active())) {
        for (g, h) in groups.iter().zip(&mut heights) {
            if !g.collapsed
                && g.size.is_none()
                && is_properties(g.active())
                && let Some(content) = natural.get(g.active()).copied().filter(|c| c.is_finite() && *c > 0.)
            {
                *h = h.min(content.max(side_group_resize_floor(g, t, Some(content))));
            }
        }
    }
    // Properties follows its content while another open panel shares the
    // column; its saved splitter height also takes precedence over spare space.
    let fills_column = |g: &Group| !g.collapsed && g.size.is_none() && !is_properties(g.active());
    let gaps = t.metrics.dock_gap * groups.len().saturating_sub(1) as f32;
    let available = (viewport_height - gaps).max(0.);
    let sum: f32 = heights.iter().sum();

    if sum > available && open_count >= 2 {
        // When a multi-panel column overflows, trim ONLY auto-sized panels that
        // have painless slack (already-scrolling lists above a comfortable
        // browsing height, or an auto Agent panel above its idle comfort height).
        // Compact/finite panels stay unclipped so they never double-scroll, and
        // panels never get crushed below comfortable minimums.
        let mut over = sum - available;
        let slacks: Vec<f32> = groups
            .iter()
            .zip(&heights)
            .map(|(g, &h)| {
                if !is_auto(g) {
                    return 0.;
                }
                let minimum = side_group_minimum(g, t, natural.get(g.active()).copied());
                let id = g.active();
                if is_agent_panel(id) {
                    (h - minimum.max(AGENT_COMFORT_FLOOR)).max(0.)
                } else if let Some(content) = measured_content(g)
                    && content > h + 1.
                {
                    let comfort = if is_properties(id) {
                        SCROLLING_PROPERTIES_COMFORT
                    } else {
                        SCROLLING_PANEL_COMFORT
                    };
                    let floor = comfort.max(side_group_resize_floor(g, t, Some(content)));
                    (h - floor).max(0.)
                } else {
                    0.
                }
            })
            .collect();
        let total_slack: f32 = slacks.iter().sum();
        if total_slack > 0. {
            let take = over.min(total_slack);
            for (h, slack) in heights.iter_mut().zip(&slacks) {
                if *slack > 0. {
                    *h -= *slack * take / total_slack;
                }
            }
            over -= take;
        }
        let _ = over;
    }
    // A column holding the Agent keeps its composer in view: what still
    // overflows comes out of Properties (which scrolls its own fields) and
    // of splitter shares, down to the heights they can be resized to, before
    // the column scrolls. A fixed size, and a finite panel's controls, stay.
    if let Some(agent) = groups.iter().position(|g| !g.collapsed && is_agent_panel(g.active())) {
        let over = heights.iter().sum::<f32>() - available;
        if over > 0. {
            let slacks: Vec<f32> = groups
                .iter()
                .zip(&heights)
                .enumerate()
                .map(|(i, (g, &h))| {
                    let soft = is_properties(g.active()) || bases.contains_key(&g.tabs[0]);
                    if i == agent || g.collapsed || g.size.is_some() || !soft {
                        return 0.;
                    }
                    (h - side_group_resize_floor(g, t, natural.get(g.active()).copied())).max(0.)
                })
                .collect();
            let total: f32 = slacks.iter().sum();
            if total > 0. {
                let take = over.min(total);
                for (h, slack) in heights.iter_mut().zip(&slacks) {
                    *h -= *slack * take / total;
                }
            }
        }
    }

    let mut extra = (available - heights.iter().sum::<f32>()).max(0.);
    let flex = groups.iter().filter(|g| fills_column(g)).count();
    if flex > 0 && extra > 0. {
        // Pass 1: give spare height first to fluid panels whose measured content
        // is still clipped (`natural > height`) instead of padding short panels
        // that already show all of their content.
        let unmet: Vec<f32> = groups
            .iter()
            .zip(&heights)
            .map(|(g, &h)| {
                if !fills_column(g) {
                    return 0.;
                }
                measured_content(g).map_or(0., |content| (content - h).max(0.))
            })
            .collect();
        let total_unmet: f32 = unmet.iter().sum();
        if total_unmet > 0. {
            let take = extra.min(total_unmet);
            for (h, need) in heights.iter_mut().zip(&unmet) {
                if *need > 0. {
                    *h += *need * take / total_unmet;
                }
            }
            extra = (extra - take).max(0.);
        }
        // Pass 2: give remaining spare height to naturally expandable fluid
        // panels (Agent/Threads, unmeasured panels, or still-overflowing lists)
        // so already-complete compact panels (e.g. Project with 2 items) don't
        // accumulate dead empty space.
        if extra > 0. {
            let expandable: Vec<usize> = groups
                .iter()
                .enumerate()
                .filter(|&(i, g)| {
                    fills_column(g)
                        && (is_agent_panel(g.active())
                            || measured_content(g).is_none_or(|content| content > heights[i] + 1.))
                })
                .map(|(i, _)| i)
                .collect();
            if !expandable.is_empty() {
                let each = extra / expandable.len() as f32;
                for i in expandable {
                    heights[i] += each;
                }
                extra = 0.;
            }
        }
        // Pass 3: every fluid panel already shows 100% of its content and none
        // is an expandable container; share any leftover space evenly among the
        // fluid panels so the column fills its viewport cleanly.
        if extra > 0. {
            let each = extra / flex as f32;
            for (g, h) in groups.iter().zip(&mut heights) {
                if fills_column(g) {
                    *h += each;
                }
            }
        }
    } else if extra > 0.
        && let Some(last) = groups
            .iter()
            .rposition(|g| !g.collapsed && !is_properties(g.active()))
            .or_else(|| groups.iter().rposition(|g| !g.collapsed))
    {
        // When Properties is the only fluid group (e.g. Design's right dock),
        // give spare height to the last open companion panel instead of leaving
        // empty space below it. With no companion (Properties alone in its
        // column), Properties itself fills the column: a column never ends in
        // a bare gap below its last panel.
        heights[last] += extra;
    }
    // An oversized saved height would hide the panel's own bottom and
    // leave its list fighting the column for scroll. Give each group at
    // most the viewport while respecting minimums such as Agent's composer.
    for (group, height) in groups.iter().zip(&mut heights) {
        let minimum = side_group_minimum(group, t, natural.get(group.active()).copied());
        *height = height.min(viewport_height).max(minimum);
    }
    heights
}

#[cfg(test)]
#[test]
fn a_column_showing_the_agent_scrolls_instead_of_crushing_panels() {
    let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
    let group = |id: &str, size: Option<f32>| Group {
        tabs: vec![id.into()],
        active: 0,
        collapsed: false,
        size,
    };
    let groups = [
        group("inspector", None),
        group("fxbrowser", Some(250.)),
        group("anchor", Some(220.)),
        group("easing", Some(240.)),
        group("agent", Some(330.)),
    ];
    let natural = BTreeMap::from([("inspector".to_owned(), 282.)]);
    let gaps = 4. * t.metrics.dock_gap;
    let viewport = 780.;
    let h = side_group_heights(&groups, viewport, 900., &t, &natural, &BTreeMap::new());
    // Panels keep their full heights and the side column scrolls instead of
    // squishing every panel down to its minimum.
    assert!(h.iter().sum::<f32>() + gaps > viewport, "{h:?}");
    assert_eq!(h[1], 250.);
    assert_eq!(h[2], 220.);
    assert_eq!(h[3], 240.);
    assert_eq!(h[4], 330.);
}

#[cfg(test)]
#[test]
fn side_panels_split_evenly_fill_the_column_without_scrolling_it() {
    let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
    let group = |id: &str, size: Option<f32>, collapsed: bool| Group {
        tabs: vec![id.to_owned()],
        active: 0,
        collapsed,
        size,
    };
    // The column that scrolls when each panel is as tall as what it shows.
    let mut groups = vec![
        group("inspector", None, false),
        group("fxbrowser", None, false),
        group("assets", Some(320.), false),
        group("notes", None, false),
    ];
    let natural = BTreeMap::from([("inspector".to_owned(), 900.), ("fxbrowser".to_owned(), 640.)]);
    let viewport = 780.;
    let gap = t.metrics.dock_gap;
    let sized = side_group_heights(&groups, viewport, 900., &t, &natural, &BTreeMap::new());
    assert!(sized.iter().sum::<f32>() + 3. * gap > viewport, "{sized:?}");
    let none = BTreeMap::new();
    let even = even_side_heights(&groups, viewport, &t, &natural, &none);
    for h in &even {
        assert!((h - (viewport - 3. * gap) / 4.).abs() < 0.01, "{even:?}");
    }
    // A folded one is its header; the others split the rest.
    groups[1].collapsed = true;
    let h = even_side_heights(&groups, viewport, &t, &natural, &none);
    assert_eq!(h[1], t.metrics.header);
    assert!((h[0] - (viewport - 3. * gap - t.metrics.header) / 3.).abs() < 0.01, "{h:?}");
    assert_eq!((h[0], h[0]), (h[2], h[3]));
    // Too short for all: least heights, and only then does the column scroll.
    groups[1].collapsed = false;
    let h = even_side_heights(&groups, 200., &t, &natural, &none);
    for (g, h) in groups.iter().zip(&h) {
        assert_eq!(*h, group_least(g, &t));
    }
    // The Agent keeps its composer; what it takes comes off the others.
    let groups = [group("inspector", None, false), group("notes", None, false), group("agent", None, false)];
    let natural = BTreeMap::from([("agent".to_owned(), 300.)]);
    let h = even_side_heights(&groups, 600., &t, &natural, &none);
    assert_eq!(h[2], 300.);
    assert_eq!(h[0], h[1]);
    assert!((h.iter().sum::<f32>() + 2. * gap - 600.).abs() < 0.01, "{h:?}");
}

#[cfg(test)]
#[test]
fn an_even_columns_splitter_still_moves_and_keeps_its_share() {
    let mut t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
    t.even_side_panels = true;
    let mut layout = Layout::preset("edit");
    let di = layout.docks.iter().position(|d| d.id == "right").expect("right dock");
    layout.docks[di].collapsed = false;
    layout.docks[di].groups = ["inspector", "fxbrowser", "assets"]
        .map(|id| Group { tabs: vec![id.to_owned()], active: 0, collapsed: false, size: None })
        .to_vec();
    let natural = BTreeMap::from([("inspector".to_owned(), 900.)]);
    let bounds = Rect { x: 0., y: 0., w: 1600., h: 900. };
    let heights = |layout: &Layout, bounds: Rect| -> Vec<f32> {
        let g = layout.geometry_with_panel_heights(bounds, &t, &natural);
        g.panels.iter().filter(|p| p.dock == di).map(|p| p.rect.h).collect()
    };
    let before = heights(&layout, bounds);
    assert!((before[0] - before[1]).abs() < 0.01 && (before[1] - before[2]).abs() < 0.01, "{before:?}");
    let geometry = layout.geometry_with_panel_heights(bounds, &t, &natural);
    let divider = geometry.dividers.iter().find(|d| d.dock == di && d.group == Some(0)).unwrap().clone();
    layout.resize_with_panel_heights(&divider, 40., bounds, &t, &natural);
    let after = heights(&layout, bounds);
    assert!((after[0] - before[0] - 40.).abs() < 0.1, "{before:?} {after:?}");
    assert!((after[1] - before[1] + 40.).abs() < 0.1, "{before:?} {after:?}");
    // A taller window grows every share; none starts to scroll.
    let tall = heights(&layout, Rect { h: 1100., ..bounds });
    assert!((tall[0] / tall[1] - after[0] / after[1]).abs() < 0.01, "{after:?} {tall:?}");
    // Turning it on again starts out even.
    assert!(layout.even_out_sides());
    assert_eq!(heights(&layout, bounds), before);
    assert!(!layout.even_out_sides());
}

#[cfg(test)]
#[test]
fn the_agents_composer_stays_in_a_short_windows_column() {
    let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
    let group = |tabs: &[&str], size: Option<f32>| Group {
        tabs: tabs.iter().map(|id| (*id).to_owned()).collect(),
        active: 0,
        collapsed: false,
        size,
    };
    // Design's right column in a 900 pt window, and a 13" screen's
    // shorter one: Properties above the Agent and its draft.
    let groups = [group(&["inspector", "fxbrowser", "easing"], None), group(&["agent"], Some(280.))];
    for (window, viewport) in [(900., 568.), (800., 468.)] {
        let agent = t.agent_panel_minimum_height() + 40.;
        let natural = BTreeMap::from([("inspector".to_owned(), 355.), ("agent".to_owned(), agent)]);
        let h = side_group_heights(&groups, viewport, window, &t, &natural, &BTreeMap::new());
        assert!(h.iter().sum::<f32>() + t.metrics.dock_gap <= viewport + 0.5, "{window}: {h:?}");
        assert!(h[1] >= agent.max(280.) - 0.5, "{window}: {h:?}");
        assert!(h[0] >= 150. - 0.5, "{window}: {h:?}");
        // Splitter shares are soft too: a dragged Properties gives way as
        // the draft grows.
        let bases = BTreeMap::from([("inspector".to_owned(), 300.), ("agent".to_owned(), 260.)]);
        let tall = BTreeMap::from([("inspector".to_owned(), 355.), ("agent".to_owned(), agent + 60.)]);
        let groups = [group(&["inspector", "fxbrowser", "easing"], None), group(&["agent"], None)];
        let h = side_group_heights(&groups, viewport, window, &t, &tall, &bases);
        assert!(h.iter().sum::<f32>() + t.metrics.dock_gap <= viewport + 0.5, "{window}: {h:?}");
        assert!(h[1] >= agent + 60. - 0.5, "{window}: {h:?}");
    }
}

#[cfg(test)]
#[test]
fn properties_beside_the_agent_is_no_taller_than_its_fields() {
    let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
    let group = |tabs: &[&str], size: Option<f32>| Group {
        tabs: tabs.iter().map(|id| (*id).to_owned()).collect(),
        active: 0,
        collapsed: false,
        size,
    };
    // Design's saved right column: a Properties share and a sized Agent.
    let groups = [group(&["inspector", "fxbrowser", "easing"], None), group(&["agent"], Some(344.6))];
    let bases = BTreeMap::from([("inspector".to_owned(), 512.4)]);
    let viewport = 816.;
    let agent = t.agent_panel_minimum_height();
    // No layer selected: the composition's few fields, and the Agent takes
    // the rest of the column.
    let idle = BTreeMap::from([("inspector".to_owned(), 240.), ("agent".to_owned(), agent)]);
    let h = side_group_heights(&groups, viewport, 900., &t, &idle, &bases);
    assert_eq!(h[0], 240., "{h:?}");
    assert!((h.iter().sum::<f32>() + t.metrics.dock_gap - viewport).abs() < 0.5, "{h:?}");
    // A layer's long fields keep the share, scroll inside it, and the
    // Agent keeps its room.
    let long = BTreeMap::from([("inspector".to_owned(), 1400.), ("agent".to_owned(), agent)]);
    let h = side_group_heights(&groups, viewport, 900., &t, &long, &bases);
    assert!(h[0] <= 512.4 && h[0] >= 150., "{h:?}");
    assert!(h[1] >= 344.6 - 0.5, "{h:?}");
    assert!(h.iter().sum::<f32>() + t.metrics.dock_gap <= viewport + 0.5, "{h:?}");
}

#[cfg(test)]
#[test]
fn agent_floor_follows_the_composer_even_after_resizing() {
    let t = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default());
    let idle = t.agent_panel_minimum_height();
    let tall = idle + 72.;
    let mut group = Group {
        tabs: vec!["agent".into()],
        active: 0,
        collapsed: false,
        size: Some(88.),
    };
    assert_eq!(group_least(&group, &t), idle);
    assert_eq!(side_group_floor(&group, 600., &t, Some(tall)), tall);
    group.size = None;
    let short_basis = BTreeMap::from([("agent".to_owned(), 88.)]);
    assert_eq!(
        side_group_heights(&[group.clone()], 100., 600., &t, &BTreeMap::new(), &short_basis),
        [idle]
    );
    let natural = BTreeMap::from([("agent".to_owned(), tall)]);
    let bases = BTreeMap::from([("agent".to_owned(), 200.)]);
    assert_eq!(side_group_heights(&[group], 100., 600., &t, &natural, &bases), [tall]);
}

#[cfg(test)]
#[test]
fn properties_tracks_content_until_its_splitter_is_resized() {
    let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
    // A companion below takes the spare height, so Properties keeps its own.
    let mut groups = [
        Group {
            tabs: vec!["inspector".into()],
            active: 0,
            collapsed: false,
            size: None,
        },
        Group {
            tabs: vec!["fxbrowser".into()],
            active: 0,
            collapsed: false,
            size: Some(200.),
        },
    ];
    let height = |groups: &[Group], measured, bases| {
        side_group_heights(
            groups, 1000., 800., &t,
            &BTreeMap::from([("inspector".into(), measured)]), &bases,
        )[0]
    };
    assert_eq!(height(&groups, 140., BTreeMap::new()), 150.);
    assert_eq!(height(&groups, 450., BTreeMap::new()), 450.);
    assert_eq!(height(&groups, 1000., BTreeMap::new()), 640.);
    assert_eq!(height(&groups, 140., BTreeMap::new()), 150.);
    let bases = BTreeMap::from([("inspector".into(), 290.)]);
    assert_eq!(height(&groups, 500., bases.clone()), 290.);
    assert_eq!(height(&groups, 140., bases), 290.);
    groups[0].size = Some(310.);
    assert_eq!(height(&groups, 500., BTreeMap::new()), 310.);
}

#[cfg(test)]
#[test]
fn properties_alone_in_a_column_fills_it() {
    let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
    let inspector = Group {
        tabs: vec!["inspector".into()],
        active: 0,
        collapsed: false,
        size: None,
    };
    let natural = BTreeMap::from([("inspector".into(), 180.)]);
    let viewport = 960.;
    let fill = |groups: &[Group], bases: &BTreeMap<String, f32>| {
        side_group_heights(groups, viewport, 1050., &t, &natural, bases)
    };
    // Alone: no bare column below short content.
    assert_eq!(fill(&[inspector.clone()], &BTreeMap::new()), [viewport]);
    // A basis or size saved beside a panel that has since left still fills.
    let bases = BTreeMap::from([("inspector".into(), 290.)]);
    assert_eq!(fill(&[inspector.clone()], &bases), [viewport]);
    let sized = Group { size: Some(310.), ..inspector.clone() };
    assert_eq!(fill(&[sized], &BTreeMap::new()), [viewport]);
    // Beside a folded panel, Properties takes the room above its header.
    let folded = Group {
        tabs: vec!["fxbrowser".into()],
        active: 0,
        collapsed: true,
        size: None,
    };
    let h = fill(&[inspector, folded], &BTreeMap::new());
    assert!(
        (h[0] + h[1] + t.metrics.dock_gap - viewport).abs() < 0.01,
        "column should fill viewport {viewport}, got {h:?}"
    );
    assert_eq!(h[1], t.metrics.header);
}

#[cfg(test)]
#[test]
fn design_right_dock_fills_spare_height_below_properties() {
    let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
    let groups = [
        Group {
            tabs: vec!["inspector".into()],
            active: 0,
            collapsed: false,
            size: None,
        },
        Group {
            tabs: vec!["fxbrowser".into(), "agent".into()],
            active: 1,
            collapsed: false,
            size: Some(DEFAULT_EFFECTS),
        },
    ];
    let natural = BTreeMap::from([("inspector".into(), 240.)]);
    let viewport = 860.;
    let h = side_group_heights(&groups, viewport, 950., &t, &natural, &BTreeMap::new());
    // Properties stays compact at its content height; the companion panel below
    // stretches to fill the column rather than leaving dead space beneath it.
    assert_eq!(h[0], 240.);
    assert!(
        (h[0] + h[1] + t.metrics.dock_gap - viewport).abs() < 0.01,
        "right column should fill viewport {viewport}, got {h:?}"
    );
}

#[cfg(test)]
#[test]
fn smart_column_keeps_short_panels_compact_and_gives_controls_enough_room() {
    let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
    let group = |id: &str| Group {
        tabs: vec![id.into()],
        active: 0,
        collapsed: false,
        size: None,
    };
    // Left dock above Timeline: short Project (2 items), full 3D Camera Tracker
    // form (510 pt), and idle Agent.
    let groups = [group("assets"), group("camera-tracker"), group("agent")];
    let natural = BTreeMap::from([
        ("assets".to_owned(), 148.),
        ("camera-tracker".to_owned(), 510.),
    ]);
    let h = side_group_heights(&groups, 750., 1050., &t, &natural, &BTreeMap::new());
    // Project stays tight at its measured content height instead of inflating to 200 pt.
    assert_eq!(h[0], 148., "short Project shouldn't waste empty space: {h:?}");
    // 3D Camera Tracker gets its full control height without internal double-scroll.
    assert_eq!(h[1], 510., "control panel should fit its controls: {h:?}");
    // Agent gets comfortable idle room (280 pt) instead of bloating to 400 pt or crushing.
    assert!(
        h[2] >= 280. && h[2] <= 320.,
        "Agent should stay balanced in a 3-panel column: {h:?}"
    );
}

#[cfg(test)]
#[test]
fn smart_column_trims_scrolling_list_to_fit_and_directs_spare_space_to_demand() {
    let t = Tokens::new(pm_design::Scheme::Dark, Default::default());
    let group = |id: &str| Group {
        tabs: vec![id.into()],
        active: 0,
        collapsed: false,
        size: None,
    };
    // 1) Right dock with compact Properties + long Effects list + compact Easing:
    // trimming only the already-scrolling Effects list lets all 3 fit cleanly.
    let right = [group("inspector"), group("fxbrowser"), group("easing")];
    let natural = BTreeMap::from([
        ("inspector".to_owned(), 260.),
        ("fxbrowser".to_owned(), 2000.),
        ("easing".to_owned(), 250.),
    ]);
    let gaps = 2. * t.metrics.dock_gap;
    let h = side_group_heights(&right, 920., 1000., &t, &natural, &BTreeMap::new());
    assert_eq!(h[0], 260.);
    assert_eq!(h[2], 250.);
    assert!(
        (h.iter().sum::<f32>() + gaps - 920.).abs() < 0.01,
        "trimming already-scrolling Effects should let all 3 fit: {h:?}"
    );
    assert!(h[1] >= 300., "Effects keeps generous browsing height: {h:?}");

    // 2) Spare height goes to panels with unmet demand or expandable Agent,
    // never padding an already-complete short Project panel.
    let two = [group("assets"), group("agent")];
    let h2 = side_group_heights(
        &two,
        750.,
        1000.,
        &t,
        &BTreeMap::from([("assets".to_owned(), 148.)]),
        &BTreeMap::new(),
    );
    assert_eq!(h2[0], 148., "short Project shouldn't soak up spare space: {h2:?}");
    assert!((h2[0] + h2[1] + t.metrics.dock_gap - 750.).abs() < 0.01, "{h2:?}");
}

fn group_heights(groups: &[Group], space: f32, t: &Tokens) -> Vec<f32> {
    // A folded group is its header, however the rest share the room.
    if groups.iter().any(|g| g.collapsed) {
        let folded: f32 = groups
            .iter()
            .filter(|g| g.collapsed)
            .map(|_| t.metrics.header)
            .sum();
        let open: Vec<Group> = groups.iter().filter(|g| !g.collapsed).cloned().collect();
        let mut rest = group_heights(&open, (space - folded).max(0.), t).into_iter();
        return groups
            .iter()
            .map(|g| {
                if g.collapsed {
                    t.metrics.header.min(space)
                } else {
                    rest.next().unwrap_or(0.)
                }
            })
            .collect();
    }
    if groups.is_empty() {
        return vec![];
    }
    let least: Vec<f32> = groups.iter().map(|g| least_height(&g.tabs, t)).collect();
    let total_least: f32 = least.iter().sum();
    if total_least >= space {
        // No room for every least height: in proportion to them.
        return least
            .iter()
            .map(|l| space * l / total_least.max(1.))
            .collect();
    }
    let mut h: Vec<f32> = groups
        .iter()
        .zip(&least)
        .map(|(g, l)| g.size.map_or(*l, |s| s.max(*l)))
        .collect();
    let flex: Vec<usize> = (0..groups.len())
        .filter(|&i| groups[i].size.is_none())
        .collect();
    // Sized groups give way (down to their least) until the flexible ones
    // have their least heights.
    let sized_extra: f32 = (0..groups.len())
        .filter(|i| !flex.contains(i))
        .map(|i| h[i] - least[i])
        .sum();
    let over = (h.iter().sum::<f32>() - space).max(0.);
    if over > 0. && sized_extra > 0. {
        let keep = ((sized_extra - over) / sized_extra).max(0.);
        for i in (0..groups.len()).filter(|i| !flex.contains(i)) {
            h[i] = least[i] + (h[i] - least[i]) * keep;
        }
    }
    let left = (space - h.iter().sum::<f32>()).max(0.);
    if flex.is_empty() {
        // Every group sized: they share what is left as they are.
        let sum: f32 = h.iter().sum();
        return h.iter().map(|x| x * space / sum.max(1.)).collect();
    }
    // Flexible groups share the rest evenly over their least heights, the
    // least first: each ends at the same height where it can.
    let mut pool = left + flex.iter().map(|&i| h[i]).sum::<f32>();
    let mut open: Vec<usize> = flex.clone();
    loop {
        let share = pool / open.len().max(1) as f32;
        let (low, high): (Vec<usize>, Vec<usize>) = open.iter().partition(|&&i| least[i] > share);
        if low.is_empty() {
            for &i in &open {
                h[i] = share;
            }
            break;
        }
        for &i in &low {
            h[i] = least[i];
            pool -= least[i];
        }
        if high.is_empty() {
            break;
        }
        open = high;
    }
    h
}
/// The whole of a group moves (a header drag, or its only tab).
fn whole_source(l: &Layout, dock: usize, group: usize, stack: bool) -> bool {
    stack || l.docks[dock].groups[group].tabs.len() == 1
}
/// Longest accepted workspace name, in characters.
pub const LAYOUT_NAME_MAX: usize = 80;
/// Trims and validates a workspace name.
pub fn layout_name(name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    anyhow::ensure!(!name.is_empty(), "Enter a name for the layout.");
    anyhow::ensure!(
        name.chars().count() <= LAYOUT_NAME_MAX,
        "Layout names can be up to {LAYOUT_NAME_MAX} characters."
    );
    anyhow::ensure!(
        !name.chars().any(char::is_control),
        "Layout names can’t contain control characters."
    );
    Ok(name.to_string())
}
/// Share of the docking area an edge-dock preview covers (the outer 25 %).
pub const EDGE_ZONE: f32 = 0.25;
/// The panels one window offers: the built-ins, then what its extensions
/// contribute (id, title), in Window ▸ Panels order. A contributed panel
/// docks, tabs and persists like a built-in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panels {
    contributed: Vec<(String, String)>,
    loading: bool,
    /// Titles remembered while their extension starts.
    remembered: Vec<(String, String)>,
}
impl Panels {
    pub fn new(contributed: Vec<(String, String)>) -> Self {
        Self { contributed, loading: false, remembered: Vec::new() }
    }
    pub fn while_loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
    pub fn with_remembered(mut self, remembered: Vec<(String, String)>) -> Self {
        self.remembered = remembered;
        self
    }
    pub fn ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = PANELS.into_iter().filter(|id| is_here(id)).collect();
        for (id, _) in &self.contributed {
            if !ids.contains(&id.as_str()) {
                ids.push(id);
            }
        }
        ids
    }
    pub fn contains(&self, id: &str) -> bool {
        (PANELS.contains(&id) && is_here(id)) || self.contributed.iter().any(|(p, _)| p == id)
    }
    /// A contribution's title wins over a built-in's of the same id.
    pub fn title<'a>(&'a self, id: &'a str) -> &'a str {
        self.contributed
            .iter()
            .chain(&self.remembered)
            .find(|(p, _)| p == id)
            .map(|(_, t)| t.as_str())
            .unwrap_or_else(|| {
                if self.loading && !PANELS.contains(&id) { "Loading…" } else { builtin_title(id) }
            })
    }
}
/// A name for a panel id nothing has titled yet: `background-remover.panel`
/// reads "Background Remover".
pub fn readable_title(id: &str) -> String {
    let base = id.strip_suffix(".panel").unwrap_or(id);
    let base = base.rsplit_once('.').map_or(base, |(_, last)| last);
    base.split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}
/// The viewer is the one panel always open; it keeps its stack to itself.
pub const VIEWER: &str = "viewer";
/// A panel the person can close, park or hide.
pub fn closable(id: &str) -> bool {
    id != VIEWER
}
/// A panel that can share a tab stack with others.
pub fn stacks(id: &str) -> bool {
    id != VIEWER
}
/// What an empty panel says (language §9/§14): a heading, a reading line and
/// an optional action (label, command).
pub type EmptyState = (&'static str, &'static str, Option<(&'static str, &'static str)>);
const NOTHING: EmptyState = ("Nothing Here", "This panel has nothing to show yet.", None);
/// Every built-in panel, in Window ▸ Panels order: its id, its title and what
/// it says with nothing to show.
#[rustfmt::skip]
const BUILTINS: [(&str, &str, EmptyState); 20] = [
    ("assets", "Project", ("No Media", "Import files or drag them here.", Some(("Import…", "import")))),
    ("layer-effects", "Effect Controls", ("No Selection", "Select a layer to see its effects.", None)),
    ("viewer", "Viewer", ("No Composition", "Open a project to start editing.", Some(("Open…", "open")))),
    ("timeline", "Timeline", ("No Composition", "Open a project to start editing.", Some(("Open…", "open")))),
    ("inspector", "Properties", ("No Selection", "Select a layer to see its properties.", None)),
    ("fxbrowser", "Effects", ("No Effects", "Installed effects appear here.", None)),
    ("gradient-controls", "Gradient", ("No Gradient", "Select a gradient layer to edit it.", None)),
    ("takes", "Takes", ("No Takes", "Takes you record appear here.", None)),
    ("shader", "Shader", ("No Shader", "Select a shader layer to edit its source.", None)),
    ("perf", "Performance", ("No Measurements", "Play the composition to measure it.", None)),
    ("notes", "Notes", ("No Notes", "Notes you add to this project appear here.", None)),
    ("color", "Color", ("No Selection", "Select a layer to grade it.", None)),
    ("easing", "Easing", ("No Keyframes", "Select keyframes in the timeline to ease them.", None)),
    ("outliner", "Outliner", ("Empty Scene", "3D objects, lights and cameras in this composition appear here.", None)),
    ("scopes", "Scopes", ("No Picture", "Open a composition to see its scopes.", None)),
    ("mixer", "Mixer", ("No Audio", "No audio in this composition.", None)),
    ("captions", "Captions", ("No Captions", "Open a project to see its captions.", None)),
    ("transcript", "Transcript", ("No Transcript", "Open a project to read what its clips say.", None)),
    ("workspaces", "Layouts", NOTHING),
    ("agent", "Agent", NOTHING),
];
/// The 3D scene's tree, the one built-in panel that comes and goes by itself
/// ([`Layout::follow_scene`]).
pub const OUTLINER: &str = "outliner";
/// Its height the first time it comes: its search and about eight rows.
const OUTLINER_HEIGHT: f32 = 240.;
/// Whether closing `id` is remembered, so nothing but the person brings it
/// back: an extension's panel, or the Outliner.
pub(crate) fn dismissible(id: &str) -> bool {
    id == OUTLINER || !PANELS.contains(&id)
}
/// The built-in panels' ids, in that order.
pub const PANELS: [&str; 20] = {
    let mut ids = [""; 20];
    let mut i = 0;
    while i < ids.len() {
        ids[i] = BUILTINS[i].0;
        i += 1;
    }
    ids
};
/// Whether this system has the built-in panel yet: the agent is the Mac's. A
/// layout that names it keeps its place, as an extension's panel does.
fn is_here(id: &str) -> bool {
    cfg!(target_os = "macos") || id != "agent"
}
/// What panel `id` says with nothing to show.
pub fn empty_state(id: &str) -> EmptyState {
    BUILTINS.iter().find(|row| row.0 == id).map_or(NOTHING, |row| row.2)
}
/// A built-in panel's title; anything else's own id.
pub fn builtin_title(id: &str) -> &str {
    BUILTINS.iter().find(|row| row.0 == id).map_or(id, |row| row.1)
}
/// Window edges that can receive a docked panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edge {
    Left,
    Right,
    Bottom,
    Top,
}
impl Edge {
    pub fn dock_id(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Bottom => "bottom",
            Edge::Top => "top",
        }
    }
}
/// A dock that runs across the timeline's row (the bottom one, or one
/// dropped at the top edge) rather than standing as a column.
fn is_band(id: &str) -> bool {
    id == "bottom" || id == "top"
}
/// A top dock's height when a panel first lands at the top edge.
const DEFAULT_TOP: f32 = 220.;
/// Where a dragged panel tab lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// Join a tab group at `index` (an index past the end appends).
    Tab {
        dock: usize,
        group: usize,
        index: usize,
    },
    /// A new group inserted into `dock` before `group` (`group == len` appends).
    Split { dock: usize, group: usize },
    /// A new column beside `dock` (a column, or before the right dock).
    Beside { dock: usize, after: bool },
    /// Dock at a window edge; creates or reopens that dock.
    Edge(Edge),
}
/// A drop target plus the rectangle the shell highlights while dragging.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropPreview {
    pub target: DropTarget,
    pub rect: Rect,
    /// What the drop is named after, in the layout it was asked of: the
    /// original app's “Tab with Timeline”, “Above Viewer”, “Place in Left
    /// dock”.
    pub near: Near,
}
/// The panel (by dock and group) or dock a drop is named after.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Near {
    #[default]
    Nothing,
    Tab(usize, usize),
    Above(usize, usize),
    Below(usize, usize),
    Side(usize, usize, bool),
    Dock(usize),
    Edge(Edge),
}
/// What a drag over a point would do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DropOutcome {
    /// Move there; the preview is where the panel would land.
    Drop(DropPreview),
    /// Leave the panel where it is (the original app's “already here”).
    Here,
    /// No drop zone.
    Nowhere,
}
/// A floating panel docks only this near a side column's edge ...
pub const FLOATING_EDGE: f32 = 32.;
/// ... or this near the seam between two of its panels (the original app's).
pub const FLOATING_SEAM: f32 = 24.;
/// Share of a panel body's height at its top and its bottom that docks
/// above or below it (the original app's 30%); the middle joins its tabs,
/// or does nothing where it cannot.
pub const BODY_EDGE: f32 = 0.3;

#[cfg(test)]
mod contributed_tests {
    use super::*;
    #[test]
    fn outside_leaves_every_hole_unpainted_and_covers_the_rest() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        let area = r(0., 0., 100., 50.);
        let holes = [r(10., 10., 20., 20.), r(60., 0., 30., 50.)];
        let rects = outside(area, &holes);
        let covered: f32 = rects.iter().map(|r| r.w * r.h).sum();
        assert_eq!(covered, 100. * 50. - 20. * 20. - 30. * 50.);
        for (x, y) in [(15., 15.), (75., 25.)] {
            assert!(!rects.iter().any(|r| r.contains(x, y)));
        }
        for (x, y) in [(5., 5.), (40., 40.), (95., 49.)] {
            assert!(rects.iter().any(|r| r.contains(x, y)));
        }
        assert_eq!(outside(area, &[]), vec![area]);
    }
    /// PM-427: a panel whose extension is still starting is named by the
    /// title it registered last time, never by its id.
    #[test]
    fn a_panel_not_registered_yet_shows_its_remembered_title() {
        let panels = Panels::new(vec![]).with_remembered(vec![("pexels".into(), "Pexels".into())]);
        assert_eq!(panels.title("pexels"), "Pexels");
        assert!(!panels.contains("pexels"), "still not registered");
        let now = Panels::new(vec![("pexels".into(), "Pexels Browser".into())])
            .with_remembered(vec![("pexels".into(), "Pexels".into())]);
        assert_eq!(
            now.title("pexels"),
            "Pexels Browser",
            "the registered title wins"
        );
    }
    /// A pane hidden and shown again (Final Cut's toolbar toggles) returns
    /// to its place in a custom workspace, its dock and size with it.
    #[test]
    fn a_closed_panel_shows_again_where_it_was() {
        let panels = Panels::new(vec![
            ("browser".into(), "Browser".into()),
            ("tl".into(), "Timeline".into()),
            ("insp".into(), "Inspector".into()),
            ("agent".into(), "Agent".into()),
        ]);
        let mut l = Layout {
            flex_bases: Default::default(),
            version: 1,
            workspace: "custom-ws".into(),
            docks: vec![
                dock("left", Some(420.), vec![group(&["browser"], None)]),
                dock("center", None, vec![group(&[VIEWER], None)]),
                dock("right", Some(340.), vec![group(&["insp", "agent"], None)]),
                dock("bottom", Some(300.), vec![group(&["tl"], None)]),
            ],
            full_width_bottom: true,
            horizontal_docks: vec![],
            row_groups: Default::default(),
            row_widths: Default::default(),
            closed: Default::default(),
        };
        let before = l.clone();
        for id in ["browser", "tl", "agent"] {
            l.close_panel(id).unwrap();
        }
        assert!(!l.open_panels().contains(&"tl"));
        for id in ["tl", "browser", "agent"] {
            l.show_panel(id, &panels).unwrap();
        }
        let at = |l: &Layout, id: &str| l.find(id).map(|(d, g, t)| (l.docks[d].id.clone(), g, t));
        for id in ["browser", "tl", "insp", "agent"] {
            assert_eq!(at(&l, id), at(&before, id), "{id} is back where it was");
        }
        let size = |l: &Layout, d: &str| l.docks.iter().find(|x| x.id == d).and_then(|x| x.size);
        assert_eq!(size(&l, "bottom"), Some(300.));
        assert_eq!(size(&l, "left"), Some(420.));
        assert!(l.closed.is_empty());
    }
    #[test]
    fn contributed_panels_dock_title_and_survive_like_builtins() {
        let panels = Panels::new(vec![("synthetic.panel".into(), "Synthetic".into())]);
        assert_eq!(panels.title("synthetic.panel"), "Synthetic");
        assert!(panels.ids().contains(&"synthetic.panel"));
        let mut layout = Layout::preset("edit");
        layout.show_panel("synthetic.panel", &panels).unwrap();
        assert!(layout.open_panels().contains(&"synthetic.panel"));
        layout.validate().unwrap();
        layout.close_panel("synthetic.panel").unwrap();
        assert!(!layout.open_panels().contains(&"synthetic.panel"));
        // Another window's contributions are not this window's panels.
        let other = Panels::default();
        assert!(layout.show_panel("synthetic.panel", &other).is_err());
        assert_eq!(other.title("synthetic.panel"), "synthetic.panel");
    }
}

/// Panes for 1, 2 (side by side) or 4 (two by two) views of `r`, `gap`
/// apart, in reading order.
pub fn view_tiles(r: Rect, count: u8, gap: f32) -> Vec<Rect> {
    let (cols, rows) = match count {
        2 => (2, 1),
        4 => (2, 2),
        _ => return vec![r],
    };
    let w = ((r.w - gap * (cols - 1) as f32) / cols as f32).max(1.);
    let h = ((r.h - gap * (rows - 1) as f32) / rows as f32).max(1.);
    (0..rows)
        .flat_map(|row| {
            (0..cols).map(move |col| Rect {
                x: r.x + col as f32 * (w + gap),
                y: r.y + row as f32 * (h + gap),
                w,
                h,
            })
        })
        .collect()
}
#[cfg(test)]
mod view_tile_tests {
    use super::*;
    #[test]
    fn four_views_tile_two_by_two_with_gaps() {
        let r = Rect {
            x: 10.,
            y: 20.,
            w: 402.,
            h: 202.,
        };
        let t = view_tiles(r, 4, 2.);
        assert_eq!(t.len(), 4);
        assert_eq!((t[0].w, t[0].h), (200., 100.));
        assert_eq!((t[3].x, t[3].y), (212., 122.));
        assert_eq!(view_tiles(r, 1, 2.), vec![r]);
    }
}

// Groups have no stable ID in the flex+size format. Keep the first-tab key
// synchronized when membership changes, deleting it when the group disappears.
fn rekey_basis<T>(bases: &mut BTreeMap<String, T>, first: &str, group: &Group) {
    if let Some(basis) = bases.remove(first)
        && let Some(next) = group.tabs.first()
    {
        bases.insert(next.clone(), basis);
    }
}

/// Reserve a build body without changing other tab groups. Unknown targets and
/// unsupported floating placement fall back beside Properties in the right dock.
pub fn reserve_build(
    layout: &mut Layout,
    id: &str,
    placement: &serde_json::Value,
    height: f32,
) -> serde_json::Value {
    let beside = placement["beside"].as_str();
    let tab = placement["tab_in"].as_str();
    let found = beside.or(tab).and_then(|id| {
        layout.docks.iter().enumerate().find_map(|(d, dock)| {
            dock.groups
                .iter()
                .position(|g| g.tabs.iter().any(|p| p == id))
                .map(|g| (d, g))
        })
    });
    let requested = placement["dock"]
        .as_str()
        .filter(|d| beside.is_none() && tab.is_none() && ["left", "right", "bottom"].contains(d));
    let fallback = found.is_none() && requested.is_none();
    let dock_name = requested.unwrap_or("right");
    let d = found.map(|p| p.0).unwrap_or_else(|| {
        layout
            .docks
            .iter()
            .position(|d| d.id == dock_name)
            .unwrap_or_else(|| {
                layout.docks.push(Dock {
                    id: dock_name.into(),
                    size: Some(320.),
                    groups: vec![],
                    collapsed: false,
                });
                layout.docks.len() - 1
            })
    });
    let dock = &mut layout.docks[d];
    dock.collapsed = false;
    if let Some((_, g)) = found.filter(|_| tab.is_some()) {
        dock.groups[g].tabs.push(id.into());
        dock.groups[g].active = dock.groups[g].tabs.len() - 1;
        dock.groups[g].collapsed = false;
        return serde_json::json!({"dock":dock.id,"tab_in":tab,"fallback":false});
    }
    let g = found.map(|p| p.1 + 1).unwrap_or_else(|| {
        if fallback {
            dock.groups
                .iter()
                .position(|g| g.tabs.iter().any(|p| p == "inspector"))
                .map(|g| g + 1)
                .unwrap_or(dock.groups.len())
        } else {
            dock.groups.len()
        }
    });
    dock.groups.insert(
        g,
        Group {
            tabs: vec![id.into()],
            active: 0,
            size: Some(height.clamp(120., 1200.)),
            collapsed: false,
        },
    );
    let neighbor = g.checked_sub(1).map(|g| dock.groups[g].active().to_owned());
    serde_json::json!({"dock":dock.id,"beside":neighbor,"fallback":fallback})
}

pub fn remove_build(layout: &mut Layout, id: &str) {
    for dock in &mut layout.docks {
        for group in &mut dock.groups {
            let first = group.tabs.first().is_some_and(|p| p == id);
            group.tabs.retain(|p| p != id);
            group.active = group.active.min(group.tabs.len().saturating_sub(1));
            // A fluid height is keyed by the group's first panel: it moves to
            // the next one, or goes with the group (never saved under a build).
            if first {
                rekey_basis(&mut layout.flex_bases, id, group);
                rekey_basis(&mut layout.row_groups, id, group);
                rekey_basis(&mut layout.row_widths, id, group);
            }
        }
        dock.groups.retain(|g| !g.tabs.is_empty());
    }
}
#[cfg(test)]
mod build_slot_tests {
    use super::*;
    #[test]
    fn reserves_and_cancels() {
        let mut l = Layout {
            flex_bases: Default::default(),
            version: 1,
            workspace: "test".into(),
            docks: vec![],
            full_width_bottom: false,
            horizontal_docks: vec![],
            row_groups: Default::default(),
            row_widths: Default::default(),
            closed: Default::default(),
        };
        let used = reserve_build(&mut l, "build", &serde_json::json!({"dock":"left"}), 280.);
        assert_eq!(used["dock"], "left"); assert_eq!(l.docks[0].groups[0].size, Some(280.));
        remove_build(&mut l,"build"); assert!(l.docks[0].groups.is_empty());
    }
    #[test] fn invalid_falls_back_and_tabs_keep_height() {
        let mut l = Layout { flex_bases: Default::default(), version: 1, workspace: "test".into(), docks: vec![], full_width_bottom: false, horizontal_docks: vec![], row_groups: Default::default(), row_widths: Default::default(), closed: Default::default() };
        assert_eq!(reserve_build(&mut l,"one",&serde_json::json!({"beside":"missing"}),250.)["fallback"], true);
        reserve_build(&mut l,"two",&serde_json::json!({"tab_in":"one"}),500.);
        assert_eq!(l.docks[0].groups.len(),1); assert_eq!(l.docks[0].groups[0].size,Some(250.));
        assert_eq!(l.docks[0].groups[0].active(),"two");
    }
    /// A build first in its group hands the group's fluid height to the next
    /// panel, and one alone takes it with it: no basis stays under a build.
    #[test]
    fn removing_a_build_keeps_fluid_heights_off_build_ids() {
        let mut l = Layout {
            flex_bases: Default::default(),
            version: 1,
            workspace: "test".into(),
            docks: vec![],
            full_width_bottom: false,
            horizontal_docks: vec![],
            row_groups: Default::default(),
            row_widths: Default::default(),
            closed: Default::default(),
        };
        reserve_build(
            &mut l,
            "panel-build-a",
            &serde_json::json!({"dock":"left"}),
            250.,
        );
        reserve_build(
            &mut l,
            "inspector",
            &serde_json::json!({"tab_in":"panel-build-a"}),
            250.,
        );
        reserve_build(
            &mut l,
            "panel-build-b",
            &serde_json::json!({"dock":"left"}),
            250.,
        );
        l.flex_bases.insert("panel-build-a".into(), 300.);
        l.flex_bases.insert("panel-build-b".into(), 200.);
        remove_build(&mut l, "panel-build-a");
        remove_build(&mut l, "panel-build-b");
        assert_eq!(l.flex_bases.get("inspector"), Some(&300.));
        assert!(!l.flex_bases.keys().any(|k| k.starts_with("panel-build-")));
    }
}

#[cfg(test)]
mod dock_tabs_tests {
    use super::*;
    #[test]
    fn plain_add_never_accumulates_panels_in_first_group() {
        let mut layout = Layout::preset("design");
        let panels = Panels::new((0..7).map(|i| (format!("extension-{i}"), format!("Extension {i}"))).collect());
        let original = layout.docks.iter().find(|d| d.id == "right").unwrap().groups.clone();
        for i in 0..7 { layout.show_panel(&format!("extension-{i}"), &panels).unwrap(); }
        let right = layout.docks.iter().find(|d| d.id == "right").unwrap();
        assert_eq!(&right.groups[..original.len()], original.as_slice());
        assert_eq!(right.groups.len(), original.len() + 7);
        assert!(right.groups[original.len()..].iter().all(|g| g.tabs.len() == 1));
        let before = layout.clone();
        layout.show_panel("extension-3", &panels).unwrap();
        assert_eq!(layout, before, "Show does not relocate an open panel");
        layout.place_relative("extension-3", "inspector", "group").unwrap();
        let (d,g,_) = layout.find("inspector").unwrap();
        assert_eq!(layout.docks[d].groups[g].tabs, ["inspector", "extension-3"]);
        let saved = crate::workspace::write(&layout, &crate::workspace::preset("design").unwrap());
        assert_eq!(crate::workspace::layout(&saved), layout);
    }
    #[test]
    fn a_saved_unknown_tab_can_show_its_placeholder_before_registration() {
        let record = serde_json::json!({"id":"late", "layout":{"docks":[
            {"id":"center","panels":[{"id":"viewer","flex":true}]},
            {"id":"right","size":320,"panels":[
                {"id":"inspector","flex":true},
                {"id":"late.panel","tabbed":true},
                {"id":"notes","size":170}
            ]}
        ]}});
        let mut layout = crate::workspace::layout(&record);
        let place = layout.find("late.panel").unwrap();
        let panels = Panels::default();
        assert!(!panels.contains("late.panel"));
        layout.show_panel("late.panel", &panels).unwrap();
        assert_eq!(layout.find("late.panel"), Some(place));
        assert_eq!(layout.docks[place.0].groups[place.1].active(), "late.panel");
        assert_eq!(layout.docks[place.0].groups.len(), 2);
        assert!(layout.show_panel("never-saved.panel", &panels).is_err());
        let saved = crate::workspace::write(&layout, &record);
        assert_eq!(crate::workspace::layout(&saved), layout);
    }


}

#[cfg(test)]
mod restored_panel_title_tests {
    use super::Panels;
    #[test]
    fn restored_extension_tabs_wait_for_their_registered_title() {
        assert_eq!(Panels::new(vec![]).while_loading(true).title("pexels"), "Loading…");
        assert_eq!(Panels::new(vec![]).title("pexels"), "pexels");
        let panels = Panels::new(vec![("pexels".into(), "Pexels".into()), ("bird".into(), "Flappy Bird".into())]);
        assert_eq!(panels.title("pexels"), "Pexels");
        assert_eq!(panels.title("bird"), "Flappy Bird");
    }
}

#[cfg(test)]
mod tab_track_tests {
    use super::TabTrack;
    #[test]
    fn tabs_keep_their_own_widths_while_they_fit() {
        let widths = [76., 100., 60., 46., 80.];
        for available in [362., 500., 2000.] {
            let track = TabTrack::new(available, &widths);
            assert_eq!(track.widths, widths);
            assert_eq!(track.scroll, 0.);
        }
    }
    #[test]
    fn the_longest_tabs_give_way_first_and_the_strip_scrolls_only_at_the_floor() {
        let widths = [76., 100., 60., 46., 80.];
        assert_eq!(TabTrack::new(352., &widths).widths, [76., 90., 60., 46., 80.]);
        assert_eq!(TabTrack::new(334., &widths).widths, [76., 76., 60., 46., 76.]);
        for available in 0..=450 {
            let available = available as f32;
            let track = TabTrack::new(available, &widths);
            let total: f32 = track.widths.iter().sum();
            assert_eq!(track.scroll, (322. - available).max(0.));
            assert!(total <= available + track.scroll + 0.01);
            for (width, natural) in track.widths.iter().zip(widths) {
                assert!(*width >= natural.min(72.) && *width <= natural);
            }
        }
        assert!(TabTrack::new(100., &[]).widths.is_empty());
    }
}

#[cfg(test)]
mod control_plane_layout_tests {
    use super::*;

    #[test]
    fn after_effects_preset_gives_full_width_bottom_timeline_and_stops_right_above_bottom() {
        let layout = Layout::preset("after-effects");
        assert!(layout.full_width_bottom);
        assert_eq!(layout.workspace, "after-effects");
        let tokens = pm_design::Tokens::new(
            pm_design::Scheme::Dark,
            pm_design::Accessibility::default(),
        );
        let viewport = Rect {
            x: 0.,
            y: 0.,
            w: 1440.,
            h: 900.,
        };
        let geom = layout.geometry(viewport, &tokens);
        let bottom_idx = layout.docks.iter().position(|d| d.id == "bottom").unwrap();
        let right_idx = layout.docks.iter().position(|d| d.id == "right").unwrap();
        let timeline_place = geom.panels.iter().find(|p| p.dock == bottom_idx).unwrap();
        assert_eq!(timeline_place.rect.x, 0.);
        assert_eq!(timeline_place.rect.w, 1440.0);

        let right_top = geom
            .panels
            .iter()
            .filter(|p| p.dock == right_idx)
            .map(|p| p.rect.y)
            .fold(f32::INFINITY, f32::min);
        let right_bottom = geom
            .panels
            .iter()
            .filter(|p| p.dock == right_idx)
            .map(|p| p.rect.y + p.rect.h)
            .fold(0.0_f32, f32::max);
        assert_eq!(right_top, 0.);
        assert!(
            right_bottom < timeline_place.rect.y,
            "right dock bottom ({right_bottom}) must stop above timeline top ({})",
            timeline_place.rect.y
        );
    }

    #[test]
    fn legacy_layout_keeps_bottom_inside_columns_when_full_width_bottom_is_false() {
        let mut layout = Layout::preset("editing");
        assert!(!layout.full_width_bottom);
        layout.full_width_bottom = false;
        let tokens = pm_design::Tokens::new(
            pm_design::Scheme::Dark,
            pm_design::Accessibility::default(),
        );
        let viewport = Rect {
            x: 0.,
            y: 0.,
            w: 1440.,
            h: 900.,
        };
        let geom = layout.geometry(viewport, &tokens);
        let bottom_idx = layout.docks.iter().position(|d| d.id == "bottom").unwrap();
        let right_idx = layout.docks.iter().position(|d| d.id == "right").unwrap();
        let timeline_place = geom.panels.iter().find(|p| p.dock == bottom_idx).unwrap();
        let right_bottom = geom
            .panels
            .iter()
            .filter(|p| p.dock == right_idx)
            .map(|p| p.rect.y + p.rect.h)
            .fold(0.0_f32, f32::max);
        assert!(timeline_place.rect.w < 1440.0);
        assert!(right_bottom > timeline_place.rect.y);
    }

    #[test]
    fn full_spec_round_trip_and_mutations_preserve_tabs_sizes_collapse_and_protect_viewer_and_settings() {
        let mut layout = Layout::preset("editing");
        layout.tab_with("inspector", "fxbrowser", None).unwrap();
        layout.set_active_tab("fxbrowser").unwrap();
        layout.set_dock_size("right", Some(360.)).unwrap();
        layout.set_group_sizes("right", &[Some(240.0), None]).unwrap();
        layout.set_panel_collapsed("assets", true).unwrap();
        assert!(layout.set_panel_collapsed(VIEWER, true).is_err());

        let spec = layout.to_full_spec();
        let mut restored = Layout::preset("design");
        restored.apply_full_spec(&spec).unwrap();
        assert_eq!(restored, layout);

        // Protected settings panel & missing viewer are rejected atomically.
        let before = restored.clone();
        let mut bad_settings = spec.clone();
        bad_settings["docks"][0]["groups"][0]["tabs"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!("settings"));
        assert!(restored.apply_full_spec(&bad_settings).is_err());
        assert_eq!(restored, before);

        let mut no_viewer = serde_json::json!({
            "workspace": "broken",
            "full_width_bottom": true,
            "docks": [
                {"id": "bottom", "size": 240.0, "groups": [{"tabs": ["timeline"], "active": 0}]}
            ]
        });
        assert!(restored.apply_full_spec(&no_viewer).is_err());
        assert_eq!(restored, before);
        no_viewer["docks"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id":"center","groups":[{"tabs":["viewer"],"active":0}]}));
        assert!(restored.apply_full_spec(&no_viewer).is_ok());
        assert!(restored.full_width_bottom);
    }
}
