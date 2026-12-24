//! Platform-independent search/navigation state for the two pooled child windows.
use crate::layout::Rect;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposerPicker {
    Model,
    Access,
    Threads,
    /// The composer's "+": attachments and Select Part of the Screen.
    Add,
}
impl ComposerPicker {
    /// The kind a panel's menu request names (`picker`).
    pub fn named(name: Option<&str>) -> Option<Self> {
        match name? {
            "model" => Some(Self::Model),
            "access" => Some(Self::Access),
            "threads" => Some(Self::Threads),
            "add" => Some(Self::Add),
            _ => None,
        }
    }
    pub fn width(self) -> f32 {
        match self {
            Self::Model => 260.,
            Self::Threads => 288.,
            Self::Access => 360.,
            Self::Add => 240.,
        }
    }
    /// Its rows carry their description under the label (Approvals').
    pub fn describes(self) -> bool {
        matches!(self, Self::Access)
    }
}

pub const COMPOSER_PICKER_MARGIN: f32 = 8.;

/// Inset the owner's content rect before sizing and placing the menu.
pub fn composer_picker_interior(owner: Rect) -> Rect {
    let dx = COMPOSER_PICKER_MARGIN.min(owner.w / 2.);
    let dy = COMPOSER_PICKER_MARGIN.min(owner.h / 2.);
    Rect {
        x: owner.x + dx,
        y: owner.y + dy,
        w: owner.w - 2. * dx,
        h: owner.h - 2. * dy,
    }
}

/// Cocoa screen points (y increases upward). Keep the checked title aligned
/// with the button when it fits. Otherwise the menu stays against the
/// button, opening upward and contained by the owner's content rect.
pub fn composer_picker_frame(
    owner: Rect,
    anchor: Rect,
    size: (f32, f32),
    checked_from_top: Option<f32>,
) -> Rect {
    let owner = composer_picker_interior(owner);
    let (w, h) = (size.0.min(owner.w), size.1.min(owner.h));
    let top = anchor.y + anchor.h;
    let aligned = checked_from_top.map(|row| anchor.y + anchor.h / 2. + row - h);
    let min_y = owner.y;
    let max_y = owner.y + owner.h - h;
    let y = aligned
        .filter(|y| (min_y..=max_y).contains(y))
        .unwrap_or(top)
        .clamp(min_y, max_y);
    Rect {
        x: anchor.x.clamp(owner.x, owner.x + owner.w - w),
        y,
        w,
        h,
    }
}

/// Model sections resize above the trigger, keeping the bottom edge fixed.
pub fn model_picker_frame(owner: Rect, anchor: Rect, size: (f32, f32)) -> Rect {
    let owner = composer_picker_interior(owner);
    let w = size.0.min(owner.w);
    let top = owner.y + owner.h;
    // Leave enough room for the menu chrome even if the trigger is near the top.
    let y = (anchor.y + anchor.h).clamp(owner.y, top - owner.h.min(64.));
    Rect {
        x: anchor.x.clamp(owner.x, owner.x + owner.w - w),
        y,
        w,
        h: size.1.min(top - y),
    }
}

/// The Threads popover opens below its header trigger, right-aligned to the
/// trigger's trailing edge and clamped inside the owner's content rect.
pub fn threads_picker_frame(owner: Rect, anchor: Rect, size: (f32, f32), gap: f32) -> Rect {
    let owner = composer_picker_interior(owner);
    let w = size.0.min(owner.w);
    let room_below = (anchor.y - gap - owner.y).max(0.);
    let room_above = (owner.y + owner.h - (anchor.y + anchor.h + gap)).max(0.);
    let open_below = room_below >= size.1 || room_below >= room_above;
    let max_h = if open_below {
        room_below.max(owner.h.min(64.))
    } else {
        room_above.max(owner.h.min(64.))
    };
    let h = size.1.min(max_h).min(owner.h);
    let y = if open_below {
        (anchor.y - gap - h).clamp(owner.y, owner.y + owner.h - h)
    } else {
        (anchor.y + anchor.h + gap).clamp(owner.y, owner.y + owner.h - h)
    };
    let x = (anchor.x + anchor.w - w).clamp(owner.x, owner.x + owner.w - w);
    Rect { x, y, w, h }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PickerRow {
    Choice(usize),
    Provider(usize),
    Category(usize),
}

/// The parent row's position and the active position inside its flyout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Submenu {
    pub parent: usize,
    keyed: Option<usize>,
    hover: Option<usize>,
}

impl Submenu {
    pub fn lit(self) -> Option<usize> {
        self.hover.or(self.keyed)
    }
}

/// Screen points (y increases upward). Align the flyout's first row with
/// the parent row, touching the parent card at either edge.
pub(crate) fn submenu_frame(screen: Rect, menu: Rect, row_top: f32, size: (f32, f32)) -> Rect {
    let (w, h) = (size.0.min(screen.w), size.1.min(screen.h));
    let right = menu.x + menu.w;
    let left = menu.x - w;
    let screen_right = screen.x + screen.w;
    let x = if right + w <= screen_right || screen_right - right >= menu.x - screen.x {
        right
    } else {
        left
    };
    Rect {
        x: x.clamp(screen.x, screen_right - w),
        y: (row_top - h).clamp(screen.y, screen.y + screen.h - h),
        w,
        h,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub label: String,
    /// Optional explanatory line below a searchable menu row.
    pub detail: String,
    /// The provider's default model, independent of the current choice.
    pub is_default: bool,
    pub command: String,
    /// The section it is listed under; empty for none.
    pub category: String,
    pub provider: Option<String>,
    /// `Some` keeps the check column; `Some(true)` shows the mark.
    pub checked: Option<bool>,
    /// A font family the row's title is drawn in (a font picker previews
    /// each face in its own row).
    pub font: Option<String>,
    /// Choosing it keeps the menu open (a provider row: its models follow
    /// in the same menu); the owner sends the menu's new rows.
    pub stays: bool,
    /// Read-only text below the choices, outside keyboard and pointer selection.
    pub informational: bool,
    /// Layer and effect rows require a name search unless recently run.
    pub search_only: bool,
    pub aliases: Vec<String>,
    /// Optional 0xRRGGBB color swatch dot drawn before the label (e.g. 3D material).
    pub swatch: Option<u32>,
    /// Optional tree indentation level (in steps) for hierarchical pickers.
    pub indent: u8,
    /// Optional accent indicator dot on the trailing edge (e.g. modified/keyed part).
    pub modified: bool,
    /// Optional command emitted when this row becomes hovered/lit (and cleared on leave/dismiss).
    pub hover_command: Option<String>,
    /// Symbol for this category or single choice in a grouped menu.
    pub menu_icon: Option<&'static str>,
    /// Optional destructive trailing action command shown as a trashcan on hover.
    pub delete_command: Option<String>,
    /// Draw a subtle hairline separator directly after this row when more rows follow.
    pub separator_after: bool,
}
impl Choice {
    pub fn new(label: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            command: command.into(),
            ..Default::default()
        }
    }
    pub fn with_after_effects_terms(mut self) -> Self {
        let command = crate::menu::split_palette_command(&self.command).0;
        self.aliases = AFTER_EFFECTS_TERMS
            .iter()
            .find(|(id, _)| *id == command)
            .map(|(_, terms)| terms.iter().map(|term| (*term).to_owned()).collect())
            .unwrap_or_default();
        self
    }
    pub fn display_label(&self, query: &str) -> String {
        if self.aliases.is_empty() {
            return self.label.clone();
        }
        let query = query.trim().to_lowercase();
        if !query.is_empty()
            && !self.label.to_lowercase().contains(&query)
            && let Some(term) = self
                .aliases
                .iter()
                .find(|term| term.to_lowercase().contains(&query))
        {
            return format!("{} — {term} in After Effects", self.label);
        }
        self.label.clone()
    }
    pub fn on_search(mut self) -> Self {
        self.search_only = true;
        self
    }
    pub fn detail(mut self, text: impl Into<String>) -> Self {
        self.detail = text.into();
        self
    }
    pub fn within(mut self, category: impl Into<String>) -> Self {
        self.category = category.into();
        self
    }
    pub fn for_provider(mut self, id: &str) -> Self {
        self.provider = Some(id.to_owned());
        self
    }
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }
    fn provider_header(&self) -> Option<&str> {
        self.provider.as_deref().filter(|_| self.stays)
    }
    pub(crate) fn is_provider_model(&self) -> bool {
        // Agent menu commands are reply indices. Model rows carry a check state,
        // while a nested provider switch has none.
        self.provider_header().is_none()
            && !self.informational
            && !self.command.starts_with("provider:")
            && (!self.command.starts_with("agentPick:") || self.checked.is_some())
    }
    pub fn stays(mut self, on: bool) -> Self {
        self.stays = on;
        self
    }
    pub fn in_font(mut self, family: impl Into<String>) -> Self {
        self.font = Some(family.into());
        self
    }
    pub fn with_swatch(mut self, rgb: u32) -> Self {
        self.swatch = Some(rgb);
        self
    }
    pub fn with_indent(mut self, indent: u8) -> Self {
        self.indent = indent;
        self
    }
    pub fn with_modified(mut self, modified: bool) -> Self {
        self.modified = modified;
        self
    }
    pub fn with_hover(mut self, command: impl Into<String>) -> Self {
        self.hover_command = Some(command.into());
        self
    }
    pub fn with_aliases(mut self, aliases: Vec<String>) -> Self {
        self.aliases = aliases;
        self
    }
    pub fn with_delete(mut self, command: impl Into<String>) -> Self {
        self.delete_command = Some(command.into());
        self
    }
    pub fn separator_after(mut self) -> Self {
        self.separator_after = true;
        self
    }
}
/// What a menu's rows are doing: nothing is lit when it opens. The keyboard
/// lights a row (an arrow, or the best match of a typed query); the pointer
/// lights the row under it and takes its light away when it leaves.
#[derive(Clone, Debug, Default)]
pub struct Picker {
    pub choices: Vec<Choice>,
    pub recents: Vec<String>,
    pub query: String,
    /// The keyboard's row, a place in `rows`.
    pub keyed: Option<usize>,
    /// The row under the pointer, a place in `rows`.
    pub hover: Option<usize>,
    pub open: bool,
    /// The most rows listed at once (a font picker over every installed
    /// family); the search narrows the rest. Keys and the pointer reach
    /// only listed rows.
    pub page: Option<usize>,
    pub provider_choices: BTreeMap<String, bool>,
    /// Collapsed sections for the current query, whose matches otherwise start open.
    pub collapsed_search_providers: HashSet<String>,
    /// Group repeated categories into flyouts when browsing.
    pub grouped: bool,
    pub submenu: Option<Submenu>,
}
/// Match quality of `query` against `text` (lower is better), `None` if absent.
/// Label prefix, then a word start, then any substring, then letters of its
/// words in order (`gtst` → Go to Start). An empty query matches everything equally.
pub fn rank(text: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    rank_lowercase(text, &query.to_lowercase())
}

fn lowercase(text: &str) -> std::borrow::Cow<'_, str> {
    if text.is_ascii() && !text.bytes().any(|b| b.is_ascii_uppercase()) {
        return text.into();
    }
    text.to_lowercase().into()
}

fn rank_lowercase(text: &str, q: &str) -> Option<u32> {
    if q.is_empty() {
        return Some(0);
    }
    let t = lowercase(text);
    if let Some(rank) = rank_contiguous(&t, q) {
        return Some(rank);
    }
    abbreviates(&t, q).then_some(3)
}

/// Whether `q` is letters of some of `text`'s words, in order, each word from
/// its first letter. Letters found just anywhere match every long sentence.
fn abbreviates(text: &str, q: &str) -> bool {
    let q: Vec<char> = q.chars().filter(|c| c.is_alphanumeric()).collect();
    // How much of the query the words read so far can spell.
    let mut spelt = vec![false; q.len() + 1];
    spelt[0] = true;
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        for from in (0..q.len()).rev().filter(|&n| spelt[n]).collect::<Vec<_>>() {
            if !word.starts_with(q[from]) {
                continue;
            }
            let mut to = from;
            for c in word.chars() {
                if q.get(to) == Some(&c) {
                    to += 1;
                    spelt[to] = true;
                }
            }
        }
    }
    !q.is_empty() && spelt[q.len()]
}

fn rank_contiguous(text: &str, q: &str) -> Option<u32> {
    // A typed command's name starts after its slash.
    if text.starts_with(q) || text.strip_prefix('/').is_some_and(|name| name.starts_with(q)) {
        return Some(0);
    }
    let i = text.find(q)?;
    let word = text[..i]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_alphanumeric());
    Some(if word { 1 } else { 2 })
}

fn rank_content_name(name: &str, query: &str) -> Option<u32> {
    if name == query {
        return Some(0);
    }
    let rank = rank_contiguous(name, query)?;
    // An earlier substring can precede a better word-start match.
    if rank == 2
        && name
            .char_indices()
            .any(|(i, c)| !c.is_alphanumeric() && name[i + c.len_utf8()..].starts_with(query))
    {
        return Some(2);
    }
    Some(rank + 1)
}

impl Picker {
    pub fn open_providers(&mut self, saved: BTreeMap<String, bool>) {
        self.provider_choices = saved;
        self.expand_current_provider();
    }

    pub fn replace_choices(&mut self, choices: Vec<Choice>) {
        self.choices = choices;
        self.expand_current_provider();
    }

    fn current_provider(&self) -> Option<&str> {
        self.choices.iter().find_map(|choice| {
            if choice.checked == Some(true) {
                choice.provider.as_deref()
            } else {
                None
            }
        })
    }

    fn expand_current_provider(&mut self) {
        if let Some(provider) = self.current_provider().map(str::to_owned) {
            self.provider_choices.entry(provider).or_insert(true);
        }
    }

    pub fn has_provider_headers(&self) -> bool {
        let mut first = None;
        self.choices.iter().any(|choice| {
            choice
                .provider
                .as_deref()
                .is_some_and(|provider| choice.stays || *first.get_or_insert(provider) != provider)
        })
    }

    pub fn rows(&self) -> Vec<PickerRow> {
        self.rows_and_unlisted().0
    }

    /// The displayed rows and their overflow, from one ranked list.
    pub fn rows_and_unlisted(&self) -> (Vec<PickerRow>, usize) {
        let (indices, unlisted) = self.filtered_and_unlisted();
        if self.grouped && self.query.is_empty() {
            let mut counts = BTreeMap::new();
            for &index in &indices {
                *counts.entry(&self.choices[index].category).or_insert(0) += 1;
            }
            let mut seen = HashSet::new();
            let rows = indices
                .into_iter()
                .filter_map(|index| {
                    let category = &self.choices[index].category;
                    if category.is_empty() || counts[category] == 1 {
                        Some(PickerRow::Choice(index))
                    } else {
                        seen.insert(category).then_some(PickerRow::Category(index))
                    }
                })
                .collect();
            return (rows, unlisted);
        }
        if !self.has_provider_headers() {
            return (
                indices.into_iter().map(PickerRow::Choice).collect(),
                unlisted,
            );
        }

        let query = self.query.trim();
        let mut order = indices.clone();
        let mut explicit = HashMap::new();
        for (index, choice) in self.choices.iter().enumerate() {
            if let Some(provider) = choice.provider_header() {
                explicit.insert(provider, index);
                if rank(&choice.label, query).is_some() {
                    order.push(index);
                }
            }
        }
        if query.is_empty() && !explicit.is_empty() {
            // Headers keep catalog order, including providers with no matching children.
            order.sort_by_key(|&index| {
                self.choices[index]
                    .provider
                    .as_deref()
                    .and_then(|provider| explicit.get(provider).copied())
                    .unwrap_or(index)
            });
        }

        let mut children: HashMap<_, Vec<_>> = HashMap::new();
        for index in indices {
            if let Some(provider) = self.choices[index].provider.as_deref() {
                children
                    .entry(provider)
                    .or_default()
                    .push(PickerRow::Choice(index));
            }
        }
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for index in order {
            if let Some(provider) = self.choices[index].provider.as_deref() {
                if seen.insert(provider) {
                    let header = explicit.get(provider).copied().unwrap_or(index);
                    rows.push(PickerRow::Provider(header));
                    if self.provider_expanded(header)
                        && let Some(children) = children.remove(provider)
                    {
                        rows.extend(children);
                    }
                }
            } else {
                rows.push(PickerRow::Choice(index));
            }
        }
        (rows, unlisted)
    }

    pub fn provider_expanded(&self, index: usize) -> bool {
        let Some(provider) = self.choices[index].provider.as_deref() else {
            return false;
        };
        if self.query.trim().is_empty() {
            self.provider_choices
                .get(provider)
                .copied()
                .unwrap_or(false)
        } else {
            !self.collapsed_search_providers.contains(provider)
        }
    }

    pub fn provider_summary(&self, index: usize) -> String {
        self.provider_summary_with_count(index, || {
            self.filtered()
                .into_iter()
                .filter(|&i| {
                    let choice = &self.choices[i];
                    choice.provider == self.choices[index].provider && choice.is_provider_model()
                })
                .count()
        })
    }

    pub(crate) fn provider_summary_with_count(
        &self,
        index: usize,
        matched: impl FnOnce() -> usize,
    ) -> String {
        let header = &self.choices[index];
        let detail = if header.provider_header().is_some() {
            &header.detail
        } else {
            ""
        };
        let models = || {
            self.choices
                .iter()
                .filter(|choice| choice.provider == header.provider && choice.is_provider_model())
        };
        if !self.provider_expanded(index) {
            if let Some(selected) = models().find(|choice| choice.checked == Some(true)) {
                return selected.label.clone();
            }
            if !detail.is_empty() {
                return detail.to_owned();
            }
        }
        let count = if self.query.trim().is_empty() {
            models().count()
        } else {
            matched()
        };
        if count == 0 {
            detail.to_owned()
        } else {
            count.to_string()
        }
    }

    pub fn toggle_provider(
        &mut self,
        index: usize,
        expanded: Option<bool>,
    ) -> Option<(String, bool)> {
        let row = PickerRow::Provider(index);
        let place = self.rows().iter().position(|&item| item == row)?;
        let before = self.provider_expanded(index);
        let expanded = expanded.unwrap_or(!before);
        if expanded == before {
            return None;
        }
        let provider = self.choices[index].provider.clone()?;
        self.provider_choices.insert(provider.clone(), expanded);
        if !self.query.trim().is_empty() {
            if expanded {
                self.collapsed_search_providers.remove(&provider);
            } else {
                self.collapsed_search_providers.insert(provider.clone());
            }
        }
        self.keyed = Some(place);
        self.hover = None;
        Some((provider, expanded))
    }

    pub fn provider_key(&mut self, key: &str) -> Option<(String, bool)> {
        let expanded = match key {
            "left" => Some(false),
            "right" => Some(true),
            "enter" | "space" => None,
            _ => return None,
        };
        let PickerRow::Provider(index) = self.lit_row()? else {
            return None;
        };
        self.toggle_provider(index, expanded)
    }

    pub fn lit_row(&self) -> Option<PickerRow> {
        self.lit().and_then(|place| self.rows().get(place).copied())
    }
    /// Matching choice indices. Within each search priority, sections stand
    /// where their best match does and their rows run best match first.
    pub fn filtered(&self) -> Vec<usize> {
        self.filtered_and_unlisted().0
    }

    fn filtered_and_unlisted(&self) -> (Vec<usize>, usize) {
        let mut rows = self.matches();
        let mut unlisted = 0;
        if let Some(page) = self.page {
            unlisted = rows.len().saturating_sub(page);
            rows.truncate(page);
        }
        (rows, unlisted)
    }
    /// Matching rows past the page, not listed.
    pub fn unlisted(&self) -> usize {
        self.page
            .map_or(0, |page| self.matches().len().saturating_sub(page))
    }
    pub fn note(&self) -> Option<&str> {
        self.choices
            .iter()
            .find(|c| c.informational)
            .map(|c| c.label.as_str())
    }
    pub fn selected(&self) -> Option<usize> {
        self.rows().iter().position(
            |row| matches!(row, PickerRow::Choice(i) if self.choices[*i].checked == Some(true)),
        )
    }
    fn matches(&self) -> Vec<usize> {
        let trimmed = self.query.trim();
        let trimmed_lower = lowercase(trimmed);
        if self.grouped && !self.query.is_empty() {
            let mut ranked: Vec<_> = self
                .choices
                .iter()
                .enumerate()
                .filter(|(_, choice)| !choice.informational && choice.provider_header().is_none())
                .filter_map(|(index, choice)| {
                    let q = trimmed_lower.as_ref();
                    let label = rank_lowercase(&choice.label, q);
                    let metadata = [&choice.category, &choice.detail, &choice.command]
                        .into_iter()
                        .chain(&choice.aliases)
                        .any(|text| lowercase(text).contains(q));
                    label
                        .filter(|&rank| rank < 3)
                        .or_else(|| metadata.then_some(3))
                        .or_else(|| label.map(|_| 4))
                        .map(|rank| (rank, index))
                })
                .collect();
            ranked.sort_unstable();
            return ranked.into_iter().map(|(_, index)| index).collect();
        }
        let query_lower = if trimmed.len() == self.query.len() {
            None
        } else {
            Some(lowercase(&self.query))
        };
        let query_lower = query_lower.as_deref().unwrap_or(&trimmed_lower);
        // Sort by command or content priority, then by content match quality and length.
        let mut ranked: Vec<_> = self
            .choices
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                if c.informational || c.provider_header().is_some() {
                    return None;
                }
                if c.search_only {
                    if trimmed.is_empty() {
                        return self.recents.contains(&c.command).then_some(((2, 0, 0), i));
                    }
                    let is_effect = c.category == "Effect";
                    let name = if is_effect {
                        c.label.strip_prefix("Effect · ").unwrap_or(&c.label)
                    } else {
                        &c.label
                    };
                    let name = lowercase(name);
                    let quality = rank_content_name(&name, &trimmed_lower)?;
                    let priority = if is_effect { 3 } else { 4 };
                    return Some(((priority, quality, name.len()), i));
                }
                let label = rank_lowercase(&c.label, &trimmed_lower);
                if let Some(rank) = label.filter(|&rank| rank <= 2) {
                    return Some(((rank, 0, 0), i));
                }
                // Command ids only match literally; subsequences of ids are noise.
                if lowercase(&c.command).contains(query_lower)
                    || c.aliases
                        .iter()
                        .any(|term| lowercase(term).contains(trimmed_lower.as_ref()))
                {
                    return Some(((2, 0, 0), i));
                }
                label.map(|_| ((5, 0, 0), i))
            })
            .collect();
        let has_content_matches =
            !trimmed.is_empty() && ranked.iter().any(|&(_, i)| self.choices[i].search_only);
        let section = |priority: u32, i: usize| {
            let choice = &self.choices[i];
            // Keep literal command matches together ahead of content matches.
            let priority = if has_content_matches {
                priority.max(2)
            } else {
                0
            };
            (
                priority,
                choice.provider.is_some(),
                choice.provider.as_deref().unwrap_or(&choice.category),
            )
        };
        let mut best = std::collections::HashMap::new();
        for &(r, i) in &ranked {
            let at = best.entry(section(r.0, i)).or_insert((r, i));
            *at = (*at).min((r, i));
        }
        ranked.sort_by_key(|&(r, i)| (best[&section(r.0, i)], r, i));
        let mut indices: Vec<_> = ranked.into_iter().map(|(_, i)| i).collect();
        if trimmed.is_empty() {
            indices.sort_by_key(|&i| {
                self.recents
                    .iter()
                    .position(|id| id == &self.choices[i].command)
                    .unwrap_or(usize::MAX)
            });
        }
        indices
    }
    /// The lit row: the pointer's while it is over one, else the keyboard's.
    pub fn lit(&self) -> Option<usize> {
        self.hover
            .or(self.submenu.map(|menu| menu.parent))
            .or(self.keyed)
    }
    /// A typed query lights its best match; an empty one lights nothing.
    pub fn search(&mut self, q: String) {
        if self.grouped {
            self.search_and_list(q);
            return;
        }
        self.hover = None;
        self.set_query(q);
        self.keyed = if self.query.trim().is_empty() {
            None
        } else if self.has_provider_headers() {
            self.rows()
                .iter()
                .position(|row| matches!(row, PickerRow::Choice(_)))
        } else {
            Some(0)
        };
    }
    /// Changes the query and selects its best displayed result using the same rows.
    pub(crate) fn search_and_list(&mut self, query: String) -> (Vec<PickerRow>, usize) {
        self.hover = None;
        self.submenu = None;
        self.set_query(query);
        let (rows, unlisted) = self.rows_and_unlisted();
        self.keyed = if self.query.is_empty() || (!self.grouped && self.query.trim().is_empty()) {
            None
        } else {
            rows.iter()
                .position(|row| matches!(row, PickerRow::Choice(_)))
        };
        (rows, unlisted)
    }

    fn set_query(&mut self, query: String) {
        if self.query != query {
            self.collapsed_search_providers.clear();
        }
        self.query = query;
    }

    /// The pointer is over `row`, or has left the rows. True if the light moved.
    pub fn point(&mut self, row: Option<usize>) -> bool {
        let before = self.lit();
        let submenu = self.submenu;
        self.hover = row;
        if self.grouped
            && let Some(place) = row
        {
            if self.submenu.is_none_or(|menu| menu.parent != place) {
                self.submenu = match self.rows().get(place) {
                    Some(PickerRow::Category(_)) => Some(Submenu {
                        parent: place,
                        keyed: None,
                        hover: None,
                    }),
                    _ => None,
                };
            }
        }
        before != self.lit() || submenu != self.submenu
    }

    pub fn submenu_choices(&self) -> Vec<usize> {
        let Some(PickerRow::Category(index)) = self
            .submenu
            .and_then(|menu| self.rows().get(menu.parent).copied())
        else {
            return Vec::new();
        };
        let category = &self.choices[index].category;
        self.filtered()
            .into_iter()
            .filter(|&index| &self.choices[index].category == category)
            .collect()
    }

    pub(crate) fn point_submenu(&mut self, row: Option<usize>) -> bool {
        let Some(menu) = &mut self.submenu else {
            return false;
        };
        let before = menu.lit();
        menu.hover = row;
        before != menu.lit()
    }

    pub(crate) fn enter_category(&mut self, place: usize) {
        self.keyed = Some(place);
        self.hover = None;
        self.submenu = Some(Submenu {
            parent: place,
            keyed: Some(0),
            hover: None,
        });
    }

    pub fn navigate(&mut self, key: &str) -> Option<String> {
        if let Some(menu) = self.submenu {
            if matches!(key, "left" | "escape") {
                self.keyed = Some(menu.parent);
                self.hover = None;
                self.submenu = None;
                return None;
            }
            if let Some(lit) = menu.lit() {
                let choices = self.submenu_choices();
                let n = choices.len();
                if lit >= n {
                    return None;
                }
                if key == "enter" {
                    return self.choose(choices[lit]);
                }
                if let Some(to) = match key {
                    "up" => Some((lit + n - 1) % n),
                    "down" => Some((lit + 1) % n),
                    "home" => Some(0),
                    "end" => Some(n - 1),
                    _ => None,
                } {
                    self.submenu = Some(Submenu {
                        keyed: Some(to),
                        hover: None,
                        ..menu
                    });
                    return None;
                }
            }
        }
        let rows = self.rows();
        let n = rows.len();
        let lit = self.lit().filter(|&i| i < n);
        if matches!(key, "right" | "enter")
            && let Some(place) = lit
            && matches!(rows[place], PickerRow::Category(_))
        {
            self.enter_category(place);
            return None;
        }
        let to = match key {
            "escape" => {
                self.open = false;
                None
            }
            "up" if n > 0 => Some(lit.map_or(n - 1, |i| (i + n - 1) % n)),
            "down" if n > 0 => Some(lit.map_or(0, |i| (i + 1) % n)),
            "home" if n > 0 => Some(0),
            "end" if n > 0 => Some(n - 1),
            "left" => lit.and_then(|place| {
                let PickerRow::Choice(index) = rows[place] else {
                    return None;
                };
                let provider = self.choices[index].provider.as_ref()?;
                rows.iter().position(|row| {
                    matches!(row, PickerRow::Provider(i)
                    if self.choices[*i].provider.as_ref() == Some(provider))
                })
            }),
            "enter" => {
                let PickerRow::Choice(index) = rows[lit?] else {
                    return None;
                };
                return self.choose(index);
            }
            _ => None,
        };
        if to.is_some() {
            // The keyboard takes the light; the pointer has it back when it moves.
            self.keyed = to;
            self.hover = None;
            self.submenu = None;
        }
        None
    }

    fn choose(&mut self, index: usize) -> Option<String> {
        let choice = &self.choices[index];
        self.open = choice.stays;
        self.submenu = None;
        Some(choice.command.clone())
    }
}

#[cfg(test)]
mod submenu_tests {
    use super::*;

    fn menu() -> Picker {
        Picker {
            choices: vec![
                Choice::new("Cube", "cube").within("Mesh"),
                Choice::new("Point Light", "point").within("Light"),
                Choice::new("Sphere", "sphere").within("Mesh"),
                Choice::new("Camera", "camera").within("Camera"),
                Choice::new("Spot Light", "spot")
                    .within("Light")
                    .detail("Adjustable spread")
                    .with_aliases(vec!["projector".into()]),
                Choice::new("Import", "import"),
                Choice::new("Other", "other"),
            ],
            grouped: true,
            open: true,
            ..Default::default()
        }
    }

    #[test]
    fn groups_repeated_categories_and_leaves_single_items_direct() {
        assert_eq!(
            menu().rows(),
            [
                PickerRow::Category(0),
                PickerRow::Category(1),
                PickerRow::Choice(3),
                PickerRow::Choice(5),
                PickerRow::Choice(6),
            ]
        );
    }

    #[test]
    fn search_closes_the_flyout_and_matches_all_choice_fields() {
        let mut menu = menu();
        menu.point(Some(0));
        assert!(menu.submenu.is_some());
        for (query, first) in [("spot", 4), ("mesh", 0), ("spread", 4), ("projector", 4)] {
            menu.search(query.into());
            assert!(menu.submenu.is_none());
            assert_eq!(menu.lit_row(), Some(PickerRow::Choice(first)));
            assert!(
                menu.rows()
                    .iter()
                    .all(|row| matches!(row, PickerRow::Choice(_)))
            );
        }
        menu.search(" ".into());
        assert_eq!(menu.rows().len(), menu.choices.len());
        menu.search(String::new());
        assert_eq!(menu.rows()[0], PickerRow::Category(0));
        assert!(menu.lit().is_none());
    }

    #[test]
    fn hovering_switches_categories_and_leaving_the_parent_keeps_the_flyout() {
        let mut menu = menu();
        menu.point(Some(0));
        assert_eq!(menu.submenu_choices(), [0, 2]);
        menu.point(None);
        assert_eq!(menu.lit(), Some(0));
        assert_eq!(menu.submenu_choices(), [0, 2]);
        menu.point_submenu(Some(1));
        assert_eq!(menu.submenu.and_then(Submenu::lit), Some(1));
        menu.point(Some(1));
        assert_eq!(menu.submenu_choices(), [1, 4]);
        assert_eq!(menu.submenu.and_then(Submenu::lit), None);
        menu.point(Some(2));
        assert!(menu.submenu.is_none());
        assert_eq!(menu.navigate("enter").as_deref(), Some("camera"));
    }

    #[test]
    fn keyboard_enters_returns_and_chooses_from_a_flyout() {
        let mut menu = menu();
        menu.navigate("down");
        menu.navigate("right");
        assert_eq!(menu.submenu.and_then(Submenu::lit), Some(0));
        menu.navigate("down");
        assert_eq!(menu.submenu.and_then(Submenu::lit), Some(1));
        menu.navigate("left");
        assert!(menu.submenu.is_none());
        assert_eq!(menu.lit(), Some(0));
        menu.navigate("down");
        menu.navigate("enter");
        assert_eq!(menu.submenu_choices(), [1, 4]);
        menu.navigate("down");
        assert_eq!(menu.navigate("enter").as_deref(), Some("spot"));
        assert!(menu.submenu.is_none());
        assert!(!menu.open);
    }

    #[test]
    fn escape_closes_the_flyout_then_the_parent() {
        let mut menu = menu();
        menu.point(Some(0));
        menu.navigate("escape");
        assert!(menu.submenu.is_none());
        assert!(menu.open);
        assert_eq!(menu.lit(), Some(0));
        menu.navigate("escape");
        assert!(!menu.open);
    }

    #[test]
    fn flyout_touches_the_menu_and_flips_within_the_visible_screen() {
        let screen = Rect {
            x: -100.,
            y: 0.,
            w: 600.,
            h: 400.,
        };
        let mut menu = Rect {
            x: 0.,
            y: 0.,
            w: 180.,
            h: 180.,
        };
        let right = submenu_frame(screen, menu, 150., (180., 90.));
        assert_eq!((right.x, right.y), (180., 60.));
        menu.x = 300.;
        let left = submenu_frame(screen, menu, 60., (180., 90.));
        assert_eq!((left.x, left.y), (120., 0.));
    }
}

#[cfg(test)]
mod composer_tests {
    use super::*;

    #[test]
    fn menu_aligns_its_checked_row_and_stays_attached_at_window_edges() {
        let owner = Rect { x: 100., y: 200., w: 318., h: 540. };
        let anchor = Rect { x: 388., y: 210., w: 24., h: 24. };
        let frame = composer_picker_frame(owner, anchor, (360., 116.), Some(104.));
        assert_eq!(frame.x, owner.x + 8.);
        assert_eq!(frame.w, owner.w - 16.);
        assert_eq!(frame.y + frame.h - 104., anchor.y + anchor.h / 2.);
        let frame = composer_picker_frame(owner, anchor, (156., 116.), Some(30.));
        assert_eq!(frame.y, anchor.y + anchor.h);
        assert_eq!(frame.x + frame.w, owner.x + owner.w - 8.);
        let top = Rect { y: 710., ..anchor };
        let frame = composer_picker_frame(owner, top, (156., 180.), None);
        assert_eq!(frame.y + frame.h, owner.y + owner.h - 8.);
        assert!(frame.y <= top.y);
        let bottom = composer_picker_frame(owner, anchor, (360., 600.), None);
        assert_eq!(bottom.y, owner.y + 8.);
        assert_eq!(bottom.h, owner.h - 16.);
    }
}

#[cfg(test)]
mod palette_layer_tests {
    use super::*;
    #[test]
    fn layer_rows_require_a_trimmed_case_insensitive_name_search() {
        let mut picker = Picker {
            choices: vec![
                Choice::new("Logo", "palette.selectLayer:private-id")
                    .within("Layer")
                    .on_search(),
            ],
            ..Default::default()
        };
        assert!(picker.filtered().is_empty());
        picker.search("  LOG  ".into());
        assert_eq!(picker.filtered(), vec![0]);
        assert_eq!(
            picker.navigate("enter").as_deref(),
            Some("palette.selectLayer:private-id")
        );
        picker.search("private-id".into());
        assert!(picker.filtered().is_empty());
    }

    #[test]
    fn informational_text_is_visible_but_not_a_choice() {
        let mut picker = Picker {
            choices: vec![
                Choice::new("Opus 5.5", "model:opus"),
                Choice {
                    informational: true,
                    ..Choice::new("Finding models", "")
                },
            ],
            ..Default::default()
        };
        assert_eq!(picker.filtered(), vec![0]);
        picker.navigate("end");
        assert_eq!(picker.navigate("enter").as_deref(), Some("model:opus"));
        picker.search("Finding".into());
        assert_eq!(picker.note(), Some("Finding models"));
        assert!(picker.filtered().is_empty());
        assert_eq!(picker.navigate("enter"), None);
    }
}

/// Ported verbatim from Electron's palette-model.ts AFTER_EFFECTS_TERMS.
pub const AFTER_EFFECTS_TERMS: &[(&str, &[&str])] = &[
    ("toggleContinuousRaster", &["Collapse Transformations"]),
    ("toggle3DLayer", &["3D Layer Switch"]),
    ("precompose", &["Nest Layers", "Precompose"]),
    ("releasePrecomp", &["Unprecompose"]),
    ("newNull", &["Null Object"]),
    ("newAdjustment", &["Adjustment Layer"]),
    ("newShape", &["Shape Layer"]),
    ("graph", &["Speed Graph", "Value Graph"]),
    ("easyEase", &["Keyframe Assistant"]),
    ("split", &["Split Layer"]),
    ("groupLayers", &["Nest"]),
    ("compositionSettings", &["Composition Settings"]),
    ("palette", &["Search"]),
];
#[cfg(test)]
mod palette_alias_tests {
    use super::*;
    #[test]
    fn every_electron_alias_finds_the_original_command_with_electron_wording() {
        assert_eq!(AFTER_EFFECTS_TERMS.len(), 13);
        for (command, terms) in AFTER_EFFECTS_TERMS {
            for term in *terms {
                let choice = Choice::new("Original label", *command).with_after_effects_terms();
                let mut picker = Picker {
                    choices: vec![choice],
                    ..Default::default()
                };
                picker.search(term.to_uppercase());
                assert_eq!(picker.filtered(), vec![0], "{term}");
                assert_eq!(
                    picker.choices[0].display_label(term),
                    format!("Original label — {term} in After Effects")
                );
                assert_eq!(picker.navigate("enter").as_deref(), Some(*command));
            }
        }
    }
    #[test]
    fn matching_command_label_keeps_its_wording() {
        let choice = Choice::new("New Null Object", "newNull").with_after_effects_terms();
        assert_eq!(choice.display_label("Null Object"), "New Null Object");
        assert_eq!(choice.display_label(""), "New Null Object");
    }
}

#[cfg(test)]
mod palette_effect_tests {
    use super::*;
    #[test]
    fn effects_search_definition_names_and_preserve_electron_wording() {
        let mut picker = Picker {
            choices: vec![
                Choice::new("Effect · Gaussian Blur", "palette.addEffect")
                    .within("Effect")
                    .on_search(),
            ],
            ..Default::default()
        };
        assert!(picker.filtered().is_empty());
        picker.search("GAUSSIAN".into());
        assert_eq!(picker.filtered(), vec![0]);
        assert_eq!(
            picker.choices[0].display_label("GAUSSIAN"),
            "Effect · Gaussian Blur"
        );
        picker.search("Effect".into());
        assert!(picker.filtered().is_empty());
    }

    #[test]
    fn scattered_letters_of_a_sentence_are_not_a_match() {
        use super::rank;
        assert_eq!(rank("Go to Start", "gtst"), Some(3));
        assert_eq!(rank("Sonnet 5", "snt5"), Some(3));
        assert_eq!(rank("GPT-5.6", "gpt5.6"), Some(3));
        assert_eq!(rank("/model — Choose a model", "model c"), Some(3));
        assert_eq!(rank("/even-levels — Every voice at one steady level", "model c"), None);
        assert_eq!(rank("/clips — Find the most clippable moments in a long recording", "mode"), None);
        // A command is found by its name before another's description.
        assert_eq!(rank("/settings — Open agent connections", "s"), Some(0));
        assert_eq!(rank("/new — Start a new conversation", "s"), Some(1));
    }

    #[test]
    fn effects_precede_layers_and_closer_name_matches_come_first() {
        let mut picker = Picker {
            choices: vec![
                Choice::new("Deep Glow Gradient 1", "layer:gradient")
                    .within("Layer")
                    .on_search(),
                Choice::new("Deep Glow 1", "layer:glow")
                    .within("Layer")
                    .on_search(),
                Choice::new("Effect · Deep Glow Gradient", "effect:gradient")
                    .within("Effect")
                    .on_search(),
                Choice::new("Effect · Deep Glow", "effect:glow")
                    .within("Effect")
                    .on_search(),
            ],
            ..Default::default()
        };
        picker.search("deep glow".into());
        assert_eq!(picker.filtered(), vec![3, 2, 1, 0]);
    }

    #[test]
    fn effect_substrings_precede_other_search_only_prefixes() {
        let mut picker = Picker {
            choices: vec![
                Choice::new("Glowing Borders", "preset:borders")
                    .within("Preset")
                    .on_search(),
                Choice::new("Glow 1", "layer:glow")
                    .within("Layer")
                    .on_search(),
                Choice::new("Effect · Afterglow", "effect:afterglow")
                    .within("Effect")
                    .on_search(),
                Choice::new("Lowglow Settings", "settings"),
                Choice::new("Grid Layout Overview", "overview"),
                Choice::new("Glow Settings", "glowSettings"),
                Choice::new("Adjust Glow", "adjustGlow"),
                Choice::new("Effect · Afterglow · Glow", "effect:word-start")
                    .within("Effect")
                    .on_search(),
            ],
            ..Default::default()
        };
        picker.search("glow".into());
        assert_eq!(picker.filtered(), vec![5, 6, 3, 7, 2, 1, 0, 4]);
    }
}

/// Most recently executed palette commands, newest first.
pub fn remember_command(recents: &mut Vec<String>, command: &str) {
    recents.retain(|id| id != command);
    recents.insert(0, command.to_owned());
    recents.truncate(8);
}
#[cfg(test)]
mod recent_tests {
    use super::*;
    #[test]
    fn recents_are_unique_capped_and_first_only_for_empty_search() {
        let mut recents = vec![];
        for i in 0..10 {
            remember_command(&mut recents, &i.to_string());
        }
        remember_command(&mut recents, "8");
        assert_eq!(recents.len(), 8);
        assert_eq!(&recents[..2], &["8", "9"]);
        let mut picker = Picker {
            choices: vec![Choice::new("Alpha", "a"), Choice::new("Beta", "8")],
            recents,
            ..Default::default()
        };
        assert_eq!(picker.filtered(), vec![1, 0]);
        picker.search("Alpha".into());
        assert_eq!(picker.filtered(), vec![0]);
    }
}

#[cfg(test)]
mod recent_content_tests {
    use super::*;
    #[test]
    fn recent_effects_and_layers_reappear_and_run_without_a_search() {
        let mut picker = Picker {
            choices: vec![
                Choice::new("Command", "command"),
                Choice::new("Effect · Blur", "palette.addEffect:blur")
                    .within("Effect")
                    .on_search(),
                Choice::new("Logo", "palette.selectLayer:logo")
                    .within("Layer")
                    .on_search(),
                Choice::new("Other", "palette.selectLayer:other")
                    .within("Layer")
                    .on_search(),
            ],
            recents: vec![
                "palette.selectLayer:missing".into(),
                "palette.selectLayer:logo".into(),
                "palette.addEffect:blur".into(),
            ],
            ..Default::default()
        };
        for query in ["", "  "] {
            picker.search(query.into());
            assert_eq!(picker.filtered(), vec![2, 1, 0]);
            picker.navigate("down");
            assert_eq!(
                picker.navigate("enter").as_deref(),
                Some("palette.selectLayer:logo")
            );
            picker.navigate("down");
            assert_eq!(
                picker.navigate("enter").as_deref(),
                Some("palette.addEffect:blur")
            );
        }
        picker.search("Other".into());
        assert_eq!(picker.filtered(), vec![3]);
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;

    fn menu() -> Picker {
        let mut picker = Picker {
            choices: vec![
                Choice::new("GPT Sol", "sol")
                    .within("ChatGPT")
                    .checked(true)
                    .for_provider("codex"),
                Choice::new("Opus", "opus")
                    .within("Claude")
                    .checked(false)
                    .for_provider("claude"),
            ],
            open: true,
            ..Default::default()
        };
        picker.open_providers(Default::default());
        picker
    }

    #[test]
    fn rows_and_unlisted_preserves_paging_and_provider_disclosure() {
        let mut picker = menu();
        picker
            .choices
            .push(Choice::new("Read only", "note").on_search());
        for query in ["", "  ", "O", "  OpUs  ", "unmatched"] {
            picker.search(query.to_owned());
            for page in [None, Some(0), Some(1), Some(2), Some(10)] {
                picker.page = page;
                assert_eq!(
                    picker.rows_and_unlisted(),
                    (picker.rows(), picker.unlisted())
                );
            }
        }
        picker.search(String::new());
        picker.page = Some(1);
        assert_eq!(
            picker.rows_and_unlisted(),
            (vec![PickerRow::Provider(0), PickerRow::Choice(0)], 1)
        );
    }

    fn header(label: &str, provider: &str, active: bool) -> Choice {
        Choice::new(label, "agentPick:0")
            .within(label)
            .for_provider(provider)
            .stays(true)
            .checked(active)
    }

    #[test]
    fn a_single_empty_provider_has_a_disclosure_and_status() {
        let mut picker = Picker {
            choices: vec![header("ChatGPT", "codex", true).detail("Finding models…")],
            open: true,
            ..Default::default()
        };
        picker.open_providers(Default::default());
        assert!(picker.has_provider_headers());
        assert!(picker.filtered().is_empty());
        assert_eq!(picker.rows(), vec![PickerRow::Provider(0)]);
        assert!(picker.provider_expanded(0));
        assert_eq!(picker.provider_summary(0), "Finding models…");
        assert_eq!(picker.selected(), None);
        picker.navigate("down");
        assert_eq!(picker.provider_key("enter"), Some(("codex".into(), false)));
        assert_eq!(picker.provider_summary(0), "Finding models…");
        assert_eq!(picker.navigate("enter"), None);
        assert!(picker.open);
        picker.search("ChatGPT".into());
        assert_eq!(picker.rows(), vec![PickerRow::Provider(0)]);
        picker.search("Opus".into());
        assert!(picker.rows().is_empty());
    }

    #[test]
    fn switch_action_has_a_section_and_does_not_count_as_a_model() {
        for command in ["provider:claude", "agentPick:1"] {
            let mut picker = Picker {
                choices: vec![
                    header("Claude", "claude", false),
                    Choice::new("Switch to Claude", command)
                        .within("Claude")
                        .for_provider("claude"),
                ],
                open: true,
                ..Default::default()
            };
            picker.open_providers(Default::default());
            assert_eq!(picker.filtered(), vec![1]);
            assert_eq!(picker.rows(), vec![PickerRow::Provider(0)]);
            assert_eq!(picker.provider_summary(0), "");
            picker.toggle_provider(0, Some(true)).unwrap();
            assert_eq!(
                picker.rows(),
                vec![PickerRow::Provider(0), PickerRow::Choice(1)]
            );
            assert_eq!(picker.provider_summary(0), "");
            picker.search("Switch".into());
            assert_eq!(picker.provider_summary(0), "");
            picker.choices[0].detail = "No models available".into();
            assert_eq!(picker.provider_summary(0), "No models available");
            assert_eq!(picker.navigate("enter").as_deref(), Some(command));
            assert!(!picker.open);
        }
    }

    #[test]
    fn collapsed_summary_prefers_the_selected_model_then_status_then_model_count() {
        let mut picker = Picker {
            choices: vec![
                header("ChatGPT", "codex", true).detail("Finding models…"),
                Choice::new("GPT Sol", "agentPick:1")
                    .for_provider("codex")
                    .checked(true),
                Choice::new("GPT Astra", "agentPick:2")
                    .for_provider("codex")
                    .checked(false),
            ],
            ..Default::default()
        };
        picker.open_providers([("codex".into(), false)].into());
        assert_eq!(picker.provider_summary(0), "GPT Sol");
        picker.choices[1].checked = Some(false);
        assert_eq!(picker.provider_summary(0), "Finding models…");
        picker.choices[0].detail.clear();
        assert_eq!(picker.provider_summary(0), "2");
        picker.search("Astra".into());
        assert_eq!(
            picker.rows(),
            vec![PickerRow::Provider(0), PickerRow::Choice(2)]
        );
        assert_eq!(picker.provider_summary(0), "1");
        picker.toggle_provider(0, Some(false)).unwrap();
        assert_eq!(picker.rows(), vec![PickerRow::Provider(0)]);
        assert_eq!(picker.provider_summary(0), "1");
    }

    #[test]
    fn provider_disclosure_is_preserved_on_reopen_and_catalog_refresh() {
        let mut picker = Picker {
            choices: vec![
                header("ChatGPT", "codex", true),
                header("Claude", "claude", false),
            ],
            open: true,
            ..Default::default()
        };
        picker.open_providers(Default::default());
        assert!(picker.provider_expanded(0));
        assert_eq!(
            picker.toggle_provider(0, None),
            Some(("codex".into(), false))
        );
        let saved = picker.provider_choices.clone();
        picker.open_providers(saved);
        assert!(!picker.provider_expanded(0));

        picker.replace_choices(vec![
            header("Claude", "claude", true).detail("Finding models…"),
            header("ChatGPT", "codex", false),
        ]);
        assert!(picker.provider_expanded(0));
        assert!(!picker.provider_expanded(1));

        picker.replace_choices(vec![
            header("Claude", "claude", false),
            header("ChatGPT", "codex", true),
            Choice::new("GPT Sol", "agentPick:2")
                .for_provider("codex")
                .checked(true),
        ]);
        assert!(!picker.provider_expanded(1));
        assert_eq!(
            picker.rows(),
            vec![PickerRow::Provider(0), PickerRow::Provider(1)]
        );
        assert_eq!(picker.provider_summary(1), "GPT Sol");
        assert!(picker.open);
    }

    #[test]
    fn search_disclosure_can_be_toggled_and_survives_an_unchanged_query() {
        let mut picker = menu();
        picker.search("Opus".into());
        assert_eq!(
            picker.rows(),
            vec![PickerRow::Provider(1), PickerRow::Choice(1)]
        );
        assert_eq!(
            picker.toggle_provider(1, None),
            Some(("claude".into(), false))
        );
        assert_eq!(picker.lit_row(), Some(PickerRow::Provider(1)));
        assert_eq!(picker.rows(), vec![PickerRow::Provider(1)]);
        picker.replace_choices(picker.choices.clone());
        assert_eq!(
            picker.search_and_list("Opus".into()).0,
            vec![PickerRow::Provider(1)]
        );
        assert_eq!(
            picker.toggle_provider(1, None),
            Some(("claude".into(), true))
        );
        assert_eq!(picker.provider_key("left"), Some(("claude".into(), false)));
        picker.search("Opu".into());
        assert!(picker.provider_expanded(1));
        picker.search(String::new());
        assert!(!picker.provider_expanded(1));
        picker.choices.pop();
        assert_eq!(picker.rows(), vec![PickerRow::Choice(0)]);
    }

    #[test]
    fn legacy_providers_group_without_explicit_headers() {
        let mut picker = menu();
        assert_eq!(
            picker.rows(),
            vec![
                PickerRow::Provider(0),
                PickerRow::Choice(0),
                PickerRow::Provider(1)
            ]
        );
        assert_eq!(
            picker.toggle_provider(1, None),
            Some(("claude".into(), true))
        );
        assert_eq!(picker.rows().last(), Some(&PickerRow::Choice(1)));
        assert_eq!(picker.provider_summary(1), "1");
    }

    #[test]
    fn provider_summary_counts_only_matching_rows_during_search() {
        let mut picker = menu();
        picker.choices.extend([
            Choice::new("Sonnet 5.5", "sonnet-5.5")
                .within("Claude")
                .for_provider("claude"),
            Choice::new("Sonnet 5", "sonnet-5")
                .within("Claude")
                .for_provider("claude"),
            Choice::new("Sonnet 4.6", "sonnet-4.6")
                .within("Claude")
                .for_provider("claude"),
        ]);
        assert_eq!(picker.provider_summary(1), "4");
        picker.search("sonnet".into());
        let matched = picker.filtered();
        assert_eq!(matched.len(), 3);
        assert_eq!(picker.provider_summary(matched[0]), "3");
        picker.search(String::new());
        assert_eq!(picker.provider_summary(1), "4");
    }

    #[test]
    fn keyboard_expands_collapses_and_returns_to_the_header() {
        let mut picker = menu();
        picker.navigate("down");
        assert_eq!(picker.lit_row(), Some(PickerRow::Provider(0)));
        picker.navigate("down");
        assert_eq!(picker.lit_row(), Some(PickerRow::Choice(0)));
        picker.navigate("left");
        assert_eq!(picker.lit_row(), Some(PickerRow::Provider(0)));
        assert_eq!(picker.provider_key("left"), Some(("codex".into(), false)));
        assert_eq!(picker.provider_key("right"), Some(("codex".into(), true)));
        assert_eq!(picker.provider_key("enter"), Some(("codex".into(), false)));
        assert_eq!(picker.provider_key("space"), Some(("codex".into(), true)));
        assert!(picker.open);
        picker.navigate("escape");
        assert!(!picker.open);
    }

    #[test]
    fn growing_a_model_menu_keeps_its_bottom_attached_and_inside_the_inset() {
        let owner = Rect {
            x: 0.,
            y: 0.,
            w: 320.,
            h: 500.,
        };
        let anchor = Rect {
            x: 16.,
            y: 10.,
            w: 80.,
            h: 24.,
        };
        let short = model_picker_frame(owner, anchor, (260., 64.));
        let tall = model_picker_frame(owner, anchor, (260., 500.));
        assert_eq!(short.y, 34.);
        assert_eq!(short.y, tall.y);
        assert_eq!(tall.y + tall.h, 492.);
    }

    #[test]
    fn threads_picker_opens_below_and_right_aligned_to_its_header_trigger() {
        let owner = Rect {
            x: 0.,
            y: 0.,
            w: 400.,
            h: 600.,
        };
        let anchor = Rect {
            x: 310.,
            y: 562.,
            w: 80.,
            h: 24.,
        };
        let frame = threads_picker_frame(owner, anchor, (288., 220.), 6.);
        assert_eq!(frame.w, 288.);
        assert_eq!(frame.h, 220.);
        assert_eq!(frame.x + frame.w, 390., "right-aligned with the trigger");
        assert_eq!(frame.y + frame.h, 556., "opens below the header trigger");
    }
}
