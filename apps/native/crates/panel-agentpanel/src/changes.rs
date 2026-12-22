//! The Changes card: what one agent turn changed in the project, as the app
//! reads it from history (`agent_changes`), published with the thread whose
//! turn it was, and the card's actions checked against what was published.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Whether the turn's edits are in the project or were taken back.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Applied,
    Undone,
}
/// What the turn did to a layer.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Added,
    Changed,
    Removed,
}
/// What the viewer is doing for the card: its changes playing, or its
/// Before / After pass on one side.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Review {
    Playing,
    Before,
    After,
}
/// One changed layer.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub layer_id: String,
    pub name: String,
    pub kind: Kind,
    /// The layer's kind (`text`, `video`, …), for its swatch's glyph.
    #[serde(rename = "type")]
    pub layer_type: String,
    /// Its swatch: a `colors.labels.*` name, as the timeline colours it.
    pub label: String,
    /// What changed, in plain words ("Scale 100% → 110%", "Added Blur").
    pub lines: Vec<String>,
    /// Composition seconds it spans.
    pub from: f64,
    pub to: f64,
}
/// One strip in the card's mini timeline.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    pub layer_id: String,
    pub from: f64,
    pub to: f64,
    pub label: String,
    /// The turn added or changed it: ringed in accent.
    pub changed: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub run_id: String,
    /// The turn's undo step, as Edit ▸ Undo names it.
    pub label: String,
    pub rows: Vec<Change>,
    /// The composition's lanes, top first, as the timeline lays them out.
    pub lanes: Vec<Vec<Span>>,
    /// The composition's length in seconds.
    pub duration: f64,
    pub state: State,
    /// This turn's own Undo (or Redo) step can still be taken.
    pub can_undo: bool,
    pub can_redo: bool,
    #[serde(default)]
    pub review: Option<Review>,
}

/// The cards of `thread`'s turns, oldest first: the app's `fact`
/// (`{project, cards}`) for this project, kept to the runs whose work the
/// conversation holds (an archived trace names its run).
pub fn publish<'a>(
    fact: &Value,
    project: &str,
    conversation: impl Iterator<Item = &'a Value>,
) -> Vec<Card> {
    if fact["project"].as_str() != Some(project) {
        return vec![];
    }
    let cards: Vec<Card> = fact["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|card| serde_json::from_value(card.clone()).ok())
        .collect();
    let mut out = vec![];
    for message in conversation {
        let Some(run) = message["runId"].as_str().filter(|_| message["role"] == "trace") else {
            continue;
        };
        if out.iter().any(|c: &Card| c.run_id == run) {
            continue;
        }
        if let Some(card) = cards.iter().find(|c| c.run_id == run) {
            out.push(card.clone());
        }
    }
    out
}

/// A Changes card action, checked against the published cards.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Plays the edited ranges.
    Play { run: String },
    /// Plays the edited ranges as they were before the turn, then as they are.
    Compare { run: String },
    Undo { run: String },
    Redo { run: String },
    /// The pointer is over one of the card's rows (`None`: it left).
    Hover { run: String, layer: Option<String> },
}
impl Action {
    pub fn is_change(kind: &str) -> bool {
        matches!(
            kind,
            "playChanges" | "compareChanges" | "undoTurn" | "redoTurn" | "hoverChange"
        )
    }
    /// `action` (the panel's) against `cards` (what it was shown).
    pub fn read(action: &Value, cards: &[Card]) -> Result<Self> {
        let run = action["runId"]
            .as_str()
            .ok_or(Error::Invalid("changes run"))?
            .to_owned();
        let card = cards
            .iter()
            .find(|c| c.run_id == run)
            .ok_or_else(|| Error::UnknownId(run.clone()))?;
        let applied = card.state == State::Applied && !card.rows.is_empty();
        Ok(match action["type"].as_str().unwrap_or_default() {
            "playChanges" if applied => Self::Play { run },
            "compareChanges" if applied => Self::Compare { run },
            "undoTurn" if card.can_undo && card.state == State::Applied => Self::Undo { run },
            "redoTurn" if card.can_redo && card.state == State::Undone => Self::Redo { run },
            "hoverChange" => {
                let layer = match &action["layerId"] {
                    Value::Null => None,
                    Value::String(id) if card.rows.iter().any(|r| r.layer_id == *id) => {
                        Some(id.clone())
                    }
                    _ => return Err(Error::Invalid("changes layer")),
                };
                Self::Hover { run, layer }
            }
            "playChanges" | "compareChanges" | "undoTurn" | "redoTurn" => return Err(Error::Stale),
            _ => return Err(Error::Invalid("changes action")),
        })
    }
    /// As the app's `agent.changes` command takes it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Play { run } => json!({"type":"play","runId":run}),
            Self::Compare { run } => json!({"type":"compare","runId":run}),
            Self::Undo { run } => json!({"type":"undo","runId":run}),
            Self::Redo { run } => json!({"type":"redo","runId":run}),
            Self::Hover { run, layer } => json!({"type":"hover","runId":run,"layerId":layer}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(run: &str, state: &str, can_undo: bool, can_redo: bool) -> Value {
        json!({"runId":run,"label":"Warm the opening","duration":23.0,"state":state,
            "canUndo":can_undo,"canRedo":can_redo,"review":null,
            "rows":[{"layerId":"wash","name":"Warm wash","kind":"added","type":"solid",
                "label":"violet","lines":["Added Blur"],"from":0.0,"to":3.0}],
            "lanes":[[{"layerId":"wash","from":0.0,"to":3.0,"label":"violet","changed":true}],
                [{"layerId":"clip","from":0.0,"to":23.0,"label":"teal","changed":false}]]})
    }
    fn conversation() -> Vec<Value> {
        vec![
            json!({"role":"user","text":"warm it"}),
            json!({"role":"trace","runId":"run-1","steps":[]}),
            json!({"role":"assistant","text":"Done."}),
            json!({"role":"user","text":"undo the title"}),
            json!({"role":"trace","runId":"run-2","steps":[]}),
        ]
    }

    #[test]
    fn a_thread_shows_the_cards_of_its_own_turns_in_order_and_only_for_its_project() {
        let fact = json!({"project":"p","cards":[card("run-2","applied",true,false),
            card("elsewhere","applied",true,false), card("run-1","undone",false,true),
            {"runId":"run-3","broken":true}]});
        let cards = publish(&fact, "p", conversation().iter());
        assert_eq!(
            cards.iter().map(|c| c.run_id.as_str()).collect::<Vec<_>>(),
            ["run-1", "run-2"],
            "the conversation's order; another thread's run and a malformed card are left out"
        );
        assert_eq!(cards[0].state, State::Undone);
        assert_eq!(cards[1].rows[0].kind, Kind::Added);
        assert_eq!(cards[1].lanes[0][0].changed, true);
        assert!(publish(&fact, "other", conversation().iter()).is_empty());
        let wire = serde_json::to_value(&cards[1]).unwrap();
        assert_eq!(wire["rows"][0]["type"], "solid");
        assert_eq!(wire["canUndo"], true);
    }

    #[test]
    fn actions_name_a_published_card_and_only_what_it_offers() {
        let cards: Vec<Card> = [card("run-1", "undone", false, true), card("run-2", "applied", true, false)]
            .into_iter()
            .map(|c| serde_json::from_value(c).unwrap())
            .collect();
        let read = |v: Value| Action::read(&v, &cards);
        assert_eq!(
            read(json!({"type":"playChanges","runId":"run-2"})),
            Ok(Action::Play { run: "run-2".into() })
        );
        assert_eq!(
            read(json!({"type":"undoTurn","runId":"run-2"})).map(|a| a.to_json()),
            Ok(json!({"type":"undo","runId":"run-2"}))
        );
        assert_eq!(
            read(json!({"type":"redoTurn","runId":"run-1"})),
            Ok(Action::Redo { run: "run-1".into() })
        );
        assert_eq!(
            read(json!({"type":"hoverChange","runId":"run-2","layerId":"wash"})),
            Ok(Action::Hover { run: "run-2".into(), layer: Some("wash".into()) })
        );
        assert_eq!(
            read(json!({"type":"hoverChange","runId":"run-2","layerId":null})).map(|a| a.to_json()),
            Ok(json!({"type":"hover","runId":"run-2","layerId":null}))
        );
        assert_eq!(read(json!({"type":"redoTurn","runId":"run-2"})), Err(Error::Stale), "applied: no Redo");
        assert_eq!(read(json!({"type":"undoTurn","runId":"run-1"})), Err(Error::Stale), "undone: no Undo");
        assert_eq!(read(json!({"type":"playChanges","runId":"run-1"})), Err(Error::Stale), "undone: nothing to play");
        assert_eq!(read(json!({"type":"compareChanges","runId":"run-1"})), Err(Error::Stale));
        assert_eq!(
            read(json!({"type":"hoverChange","runId":"run-2","layerId":"clip"})),
            Err(Error::Invalid("changes layer")),
            "only a layer the card lists"
        );
        assert_eq!(
            read(json!({"type":"undoTurn","runId":"run-9"})),
            Err(Error::UnknownId("run-9".into()))
        );
        assert!(Action::is_change("compareChanges") && !Action::is_change("cutPlay"));
    }
}
