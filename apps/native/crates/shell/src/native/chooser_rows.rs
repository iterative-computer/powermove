//! The Agent composer's two menus as the panel sends them.
/// Where a row of the chooser stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Harness,
    Heading,
    Model,
    Effort,
    Action,
    /// One quiet line in the compact card (signed out, couldn't start).
    Status,
    /// Add a provider…: the "+" tile at the foot of the rail.
    Add,
}
impl Part {
    fn of(kind: &str) -> Option<Self> {
        Some(match kind {
            "harness" => Self::Harness,
            "heading" => Self::Heading,
            "model" => Self::Model,
            "effort" => Self::Effort,
            "action" => Self::Action,
            "status" => Self::Status,
            "add" => Self::Add,
            _ => return None,
        })
    }
}
/// One row as the panel sent it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub part: Option<Part>,
    pub label: String,
    pub detail: String,
    pub icon: Option<String>,
    pub checked: bool,
    pub default: bool,
    pub disabled: bool,
    pub stays: bool,
}
impl Row {
    pub fn choosable(&self) -> bool {
        matches!(self.part, Some(Part::Model | Part::Effort)) && !self.disabled
    }
}
/// `[[label, value], …]` as the panel sends the usage monitor.
fn pairs(list: &serde_json::Value) -> Vec<(String, String)> {
    list.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|f| Some((f[0].as_str()?.to_owned(), f[1].as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}
/// Which of the pill's two menus the panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Menu {
    /// The model picker: the rail and the searchable card of models.
    #[default]
    Models,
    /// The reasoning menu: the model's levels, one short list.
    Effort,
}
/// The menu's rows, from the panel's request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub rows: Vec<Row>,
    pub menu: Menu,
    /// The usage monitor at the model card's foot (Aero's credits, plan and
    /// reset day), as (label, value); none until the backend reports them.
    pub usage: Vec<(String, String)>,
    pub placeholder: String,
}
impl Spec {
    pub fn from_request(input: &serde_json::Value) -> Self {
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
        let rows = input["options"]
            .as_array()
            .map(|options| {
                options
                    .iter()
                    .map(|o| Row {
                        part: o["kind"].as_str().and_then(Part::of),
                        label: text(&o["label"]),
                        detail: text(&o["detail"]),
                        icon: o["icon"].as_str().map(str::to_owned),
                        checked: o["checked"] == true,
                        default: o["default"] == true,
                        disabled: o["disabled"] == true,
                        stays: o["stays"] == true,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            rows,
            menu: if input["menu"] == "effort" {
                Menu::Effort
            } else {
                Menu::Models
            },
            usage: pairs(&input["usage"]),
            placeholder: text(&input["placeholder"]),
        }
    }
    /// The list's rows for `query`, in order. The reasoning menu lists its
    /// levels. The model card: a heading stands only over rows that match; a
    /// disabled heading (a source coming later) shows only while nothing is
    /// searched.
    pub fn listed(&self, query: &str) -> Vec<usize> {
        if self.menu == Menu::Effort {
            return self.of(Part::Effort).map(|(i, _)| i).collect();
        }
        let query = query.trim().to_lowercase();
        let mut out = vec![];
        let mut heading: Option<usize> = None;
        for (i, row) in self.rows.iter().enumerate() {
            match row.part {
                Some(Part::Heading) => {
                    heading = Some(i);
                    if row.disabled && query.is_empty() {
                        out.push(i);
                        heading = None;
                    }
                }
                Some(Part::Model)
                    if query.is_empty() || row.label.to_lowercase().contains(&query) =>
                {
                    out.extend(heading.take());
                    out.push(i);
                }
                _ => {}
            }
        }
        out
    }
    /// The model rows ⌘1…⌘9 choose, in listed order.
    pub fn numbered(&self, query: &str) -> Vec<usize> {
        if self.menu == Menu::Effort {
            return vec![];
        }
        self.listed(query)
            .into_iter()
            .filter(|&i| self.rows[i].part == Some(Part::Model) && !self.rows[i].disabled)
            .take(9)
            .collect()
    }
    /// The listed row the arrows light after `lit`, round the ends. The
    /// reasoning menu's walk starts from the current level.
    pub fn step(&self, query: &str, lit: Option<usize>, up: bool) -> Option<usize> {
        let rows: Vec<usize> =
            self.listed(query).into_iter().filter(|&i| self.rows[i].choosable()).collect();
        let at = lit.or_else(|| self.level()).and_then(|l| rows.iter().position(|&i| i == l));
        let next = match at {
            None if up => rows.len().checked_sub(1)?,
            None => 0,
            Some(p) if up => (p + rows.len() - 1) % rows.len(),
            Some(p) => (p + 1) % rows.len(),
        };
        rows.get(next).copied()
    }
    /// The row Return chooses: the lit one, the current level, or the first.
    pub fn chosen(&self, query: &str, lit: Option<usize>) -> Option<usize> {
        lit.or_else(|| self.level())
            .or_else(|| self.listed(query).into_iter().find(|&i| self.rows[i].choosable()))
    }
    fn level(&self) -> Option<usize> {
        (self.menu == Menu::Effort)
            .then(|| self.of(Part::Effort).find(|(_, r)| r.checked).map(|(i, _)| i))
            .flatten()
    }
    /// The list after `next` is the same list (the same harness chosen): a
    /// model or a level picked in it keeps the list's scroll position.
    pub fn keeps_place(&self, next: &Spec) -> bool {
        let harness = |spec: &Spec| {
            spec.of(Part::Harness)
                .find(|(_, r)| r.checked)
                .map(|(_, r)| r.label.clone())
        };
        harness(self).is_some() && harness(self) == harness(next)
    }
    pub(super) fn of(&self, part: Part) -> impl Iterator<Item = (usize, &Row)> {
        self.rows
            .iter()
            .enumerate()
            .filter(move |(_, r)| r.part == Some(part))
    }
}
