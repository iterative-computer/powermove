//! The Agent panel's Changes card (`pm_panel_agentpanel::changes`): what
//! each agent turn changed, read from history as See Changes reads it
//! ([`crate::see_changes`]), and the card's actions.
//!
//! - Play Changes plays the edited ranges one after another, and the
//!   playhead goes back to where it was.
//! - Before / After plays them as they were before the turn, inside a
//!   gesture holding the turn's "before" document (as Review Cuts' Before: it
//!   is cancelled when that pass ends, so it never reaches history or the
//!   saved project), then plays them again as they are.
//! - Undo and Redo take the turn's own step back and forth
//!   ([`Controller::take_back_turn`]); a card offers each only while its
//!   step is still in history.
//! - A row under the pointer rings its layer on the timeline.
use crate::{see_changes::Before, session::Controller};
use gpui::{AppContext, Context};
use pm_kernel::{Call, Caller, GestureCall, HistoryCall, KernelHandle, Published, Reply, Request, Writer, WriteBody};
use pm_panel_agentpanel::changes::{Card, Change, Kind, Review, Span, State as Shown};
use pm_protocol::clock::TransportCommand;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Ranges this close play as one.
const JOIN: f64 = 0.5;
/// A passage stops this short of the composition's end, so its stop (not
/// the end of the run) closes it.
const END: f64 = 0.05;
/// Cards kept for one document.
const KEPT: usize = 16;
/// Lanes a card's mini timeline shows.
const LANES: usize = 8;

/// The Controller's cards and the pass the viewer is playing for one.
#[derive(Default)]
pub struct State {
    project: String,
    document: u64,
    cards: Vec<Card>,
    revision: u64,
    pass: Option<Pass>,
    /// A pass ended between frames: the panel hears at the next one.
    dirty: bool,
    /// Before's gesture is being opened (off the main thread).
    opening: bool,
    /// Something that would end or seal it came while it was being opened:
    /// it is cancelled as soon as it opens.
    abandoned: bool,
    /// The agent runs seen running at the last look.
    running: BTreeSet<String>,
    /// Cards whose Undo or Redo is history's Redo ([`Standing::by_redo`]).
    by_redo: HashSet<String>,
    /// The document and history the cards were last asked about.
    probed: Option<(u64, pm_kernel::HistorySummary)>,
}

/// Before's gesture: it holds the project as it was before a turn (or a
/// cut restored), never to reach history.
pub(crate) struct Held {
    project: String,
    gesture: u64,
}

/// Play Changes or Before / After, in progress.
struct Pass {
    run: String,
    side: Review,
    /// Passages still to play on this side.
    ranges: VecDeque<[f64; 2]>,
    /// Before / After: the passages After plays once Before is done.
    after: Vec<[f64; 2]>,
    /// Before's gesture, holding the turn's "before" document.
    gesture: Option<Held>,
    back_to: f64,
    /// The current passage's run was seen going: a stop now is the person's.
    started: bool,
}

impl State {
    /// `{revision, project, cards}` for the Agent panel (`agentChanges`).
    pub fn fact(&self) -> Value {
        let cards: Vec<Value> = self
            .cards
            .iter()
            .map(|card| {
                let mut card = card.clone();
                card.review = self
                    .pass
                    .as_ref()
                    .filter(|pass| pass.run == card.run_id)
                    .map(|pass| pass.side);
                serde_json::to_value(card).unwrap_or(Value::Null)
            })
            .collect();
        json!({"revision": self.revision, "project": self.project, "cards": cards})
    }
    fn card_mut(&mut self, run: &str) -> Option<&mut Card> {
        self.cards.iter_mut().find(|card| card.run_id == run)
    }
}

/// The open composition's lanes, top first, as the timeline lays them out:
/// each strip's layer, span and swatch.
#[derive(Clone, Debug, Default)]
pub struct Lanes {
    lanes: Vec<Vec<(String, f64, f64, String)>>,
    labels: HashMap<String, String>,
    duration: f64,
}

/// A layer's swatch as the timeline colours it: its label colour when the
/// timeline colours clips by label, else its kind's.
fn swatch(kind: &str, definition: Option<&str>, label: Option<&str>, by_label: bool) -> String {
    label
        .filter(|label| by_label && pm_design::Labels::NAMES.contains(label))
        .map_or_else(|| pm_panel_timeline::render::Label::for_layer(kind, definition).name().to_owned(), str::to_owned)
}

pub fn lanes(model: &pm_panel_timeline::TimelineModel) -> Lanes {
    let layout = pm_panel_timeline::tracks::layout(&model.index, &model.reveal);
    let by_label = model.chrome.label_color_mode;
    let labels: HashMap<String, String> = model
        .index
        .layers
        .iter()
        .map(|l| (l.id.clone(), swatch(&l.kind, l.definition.as_deref(), l.label_color.as_deref(), by_label)))
        .collect();
    let lanes = layout
        .display_order()
        .into_iter()
        .map(|(area, lane)| {
            layout
                .items
                .iter()
                .filter(|i| i.area == area && i.lane == lane && i.depth == 0)
                .map(|i| {
                    let label = labels.get(&i.id).cloned().unwrap_or_else(|| "gray".into());
                    (i.id.clone(), i.from, i.from + i.duration, label)
                })
                .collect::<Vec<_>>()
        })
        .filter(|lane| !lane.is_empty())
        .collect();
    Lanes {
        lanes,
        labels,
        duration: model.index.duration,
    }
}

fn seconds(v: &Value) -> f64 {
    v.as_f64().filter(|s| s.is_finite()).unwrap_or(0.)
}
/// A writer's step label without the history's "Agent · " prefix.
fn turn_label(label: &str) -> String {
    let label = label.trim();
    label.strip_prefix("Agent · ").unwrap_or(label).to_owned()
}

/// Run `run`'s card: the layers of the open composition (`layers`) the
/// turn added or changed, read against `before`, and those it removed, in
/// time order; and its lanes with those strips marked. `None` when it
/// changed nothing in this composition.
pub fn card(run: &str, label: &str, layers: &[Value], before: &Before, lanes: &Lanes) -> Option<Card> {
    let review = crate::see_changes::build(layers, Some(before));
    let by_id: HashMap<&str, &Value> = layers
        .iter()
        .filter_map(|l| Some((l["id"].as_str()?, l)))
        .collect();
    let row = |l: &Value, kind: Kind, lines: Vec<String>| {
        let id = l["id"].as_str().unwrap_or_default();
        let layer_type = l["type"].as_str().unwrap_or("layer").to_owned();
        let from = seconds(&l["from"]);
        Change {
            layer_id: id.to_owned(),
            name: l["name"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .map_or_else(|| layer_type.clone(), str::to_owned),
            kind,
            label: lanes.labels.get(id).cloned().unwrap_or_else(|| {
                swatch(&layer_type, l["d"]["definition"].as_str(), None, false)
            }),
            layer_type,
            lines,
            from,
            to: from + seconds(&l["dur"]),
        }
    };
    let mut rows: Vec<Change> = review
        .marks
        .iter()
        .filter(|mark| {
            !matches!(mark.treatment, pm_panel_timeline::changes::Treatment::Added)
                || !before.others.contains(&mark.layer)
        })
        .filter_map(|mark| {
            let l = by_id.get(mark.layer.as_str())?;
            Some(match mark.treatment {
                pm_panel_timeline::changes::Treatment::Added => {
                    // What it was added with: its effects, by name.
                    let lines = crate::see_changes::differences(&json!({}), &json!({"fx": l["fx"]}));
                    row(l, Kind::Added, lines)
                }
                pm_panel_timeline::changes::Treatment::Changed => {
                    row(l, Kind::Changed, mark.lines.clone())
                }
            })
        })
        .collect();
    // Removed: a layer it touched that is gone, and not cut into pieces
    // (its media is not on the timeline any more).
    let media: HashSet<&Value> = layers
        .iter()
        .map(|l| &l["d"]["asset"])
        .filter(|a| !a.is_null())
        .collect();
    let mut removed: Vec<&Value> = before
        .layers
        .iter()
        .filter(|(id, l)| {
            !by_id.contains_key(id.as_str())
                && (before.touched.is_empty() || before.touched.contains(id.as_str()))
                && (l["d"]["asset"].is_null() || !media.contains(&l["d"]["asset"]))
        })
        .map(|(_, l)| l)
        .collect();
    removed.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    rows.extend(removed.into_iter().map(|l| row(l, Kind::Removed, vec![])));
    if rows.is_empty() {
        return None;
    }
    rows.sort_by(|a, b| a.from.total_cmp(&b.from).then_with(|| a.name.cmp(&b.name)));
    let changed: HashSet<&str> = rows.iter().map(|r| r.layer_id.as_str()).collect();
    // Every lane while they fit; else the lanes with a change, then the top.
    let keep: HashSet<usize> = if lanes.lanes.len() <= LANES {
        (0..lanes.lanes.len()).collect()
    } else {
        let marked = (0..lanes.lanes.len())
            .filter(|i| lanes.lanes[*i].iter().any(|(id, ..)| changed.contains(id.as_str())));
        marked.chain(0..lanes.lanes.len()).fold(HashSet::new(), |mut keep, i| {
            if keep.len() < LANES {
                keep.insert(i);
            }
            keep
        })
    };
    let lanes_shown = lanes
        .lanes
        .iter()
        .enumerate()
        .filter(|(i, _)| keep.contains(i))
        .map(|(_, lane)| {
            lane.iter()
                .map(|(id, from, to, label)| Span {
                    layer_id: id.clone(),
                    from: *from,
                    to: *to,
                    label: label.clone(),
                    changed: changed.contains(id.as_str()),
                })
                .collect()
        })
        .collect();
    let duration = rows.iter().map(|r| r.to).fold(lanes.duration, f64::max);
    Some(Card {
        run_id: run.to_owned(),
        label: turn_label(label),
        rows,
        lanes: lanes_shown,
        duration,
        state: Shown::Applied,
        can_undo: true,
        can_redo: false,
        review: None,
    })
}

/// The passages a pass plays: `spans` inside the composition (each
/// stopping short of its end), in order, those that meet or nearly meet
/// joined.
pub fn passages(mut spans: Vec<[f64; 2]>, duration: f64) -> Vec<[f64; 2]> {
    let end = (duration - END).max(0.);
    spans = spans
        .into_iter()
        .map(|[a, b]| [a.clamp(0., end), b.clamp(0., end)])
        .filter(|[a, b]| b - a > 1e-3)
        .collect();
    spans.sort_by(|x, y| x[0].total_cmp(&y[0]));
    let mut out: Vec<[f64; 2]> = vec![];
    for [a, b] in spans {
        match out.last_mut() {
            Some(last) if a - last[1] < JOIN => last[1] = last[1].max(b),
            _ => out.push([a, b]),
        }
    }
    out
}

/// How a card stands, read from its run's frames ([`standing`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Standing {
    /// The run's edits are in the project.
    pub applied: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// The card's Undo or Redo is history's Redo: ordinary Undo took its
    /// last step back, and that step is the next Redo.
    pub by_redo: bool,
    /// The frame whose writers the card's Undo or Redo takes back.
    pub settle: Option<usize>,
}

/// How run `frames` (newest first, [`pm_mcp::app_host::RunFrame`]) stand
/// in `history` now. The newest frame whose step holds says whether the
/// run's edits are in. A frame whose step a newer one's took back comes
/// back unattributed when ordinary Undo takes that newer step back (taking
/// a turn back leaves history no writer of the steps it took), so it holds
/// while history is as deep as it was. Its own writers take it back while
/// their steps hold; otherwise the card's step can only come back by
/// Redo, which the card offers while it is the next Redo.
pub(crate) fn standing(
    frames: &[pm_mcp::app_host::RunFrame],
    holds: impl Fn(&[Writer]) -> bool,
    history: &pm_kernel::HistorySummary,
) -> Standing {
    let applied_now = history.applied;
    let mut own = false;
    let at = frames.iter().enumerate().position(|(i, f)| {
        own = holds(&f.writers);
        own || (i > 0 && f.depth.is_some_and(|depth| depth <= applied_now))
    });
    let Some(at) = at else { return Standing::default() };
    let frame = &frames[at];
    if own {
        return Standing {
            applied: frame.applied,
            can_undo: frame.applied,
            can_redo: !frame.applied,
            by_redo: false,
            settle: Some(at),
        };
    }
    let by_redo = at.checked_sub(1).map(|newer| &frames[newer]).is_some_and(|newer| {
        newer.depth == Some(applied_now + 1) && history.redo_label.as_deref() == Some(newer.label.as_str())
    });
    Standing {
        applied: frame.applied,
        can_undo: by_redo && frame.applied,
        can_redo: by_redo && !frame.applied,
        by_redo,
        settle: None,
    }
}

/// The runs that were running and no longer are: each one's own end.
pub(crate) fn ended(before: &BTreeSet<String>, now: &BTreeSet<String>) -> Vec<String> {
    before.difference(now).cloned().collect()
}

/// Whether `call` would end, seal or write over the Before preview: every
/// edit and history call but the reads. Selection, memory and media
/// admission leave it.
pub(crate) fn ends_preview(call: &Call) -> bool {
    match call {
        Call::History(HistoryCall::TurnBefore { .. } | HistoryCall::TurnHolds { .. } | HistoryCall::Selected) => false,
        Call::History(_)
        | Call::Edit(_)
        | Call::Gesture(_)
        | Call::Restore { .. }
        | Call::TakeShared { .. }
        | Call::TakeBranch { .. }
        | Call::Transact { .. }
        | Call::TransactWithSelection { .. } => true,
        Call::Workspace(w) => !matches!(w, pm_kernel::WorkspaceCall::Get),
        _ => false,
    }
}

/// Before's gesture, as history would name it should a seal take it.
const BEFORE: &str = "Before";

/// Run `run`'s card read from the kernel: against the project as it was
/// before its `writers`' first step, less the layers other runs added
/// meanwhile (`order`: every run's writers in the order each first wrote).
#[allow(clippy::too_many_arguments)]
pub(crate) fn read_card(
    kernel: &KernelHandle,
    project: &str,
    p: &Published,
    run: &str,
    label: &str,
    writers: &[Writer],
    order: &[(String, Writer)],
    lanes: &Lanes,
) -> Option<Card> {
    let comp = p.snapshot.render_comp();
    let layers = crate::see_changes::layers(p);
    let mut before = crate::see_changes::read_before(kernel, project, &comp, writers)?;
    let first = order.iter().position(|(id, _)| id == run).unwrap_or(order.len());
    let sequence: Vec<(Writer, bool)> = order[first..].iter().map(|(id, w)| (*w, id == run)).collect();
    before.others = crate::see_changes::others_added(kernel, project, &comp, &layers, &sequence);
    card(run, label, &layers, &before, lanes)
}

/// Whether `writers` still have steps applied in history.
pub(crate) fn holds(kernel: &KernelHandle, project: &str, writers: &[Writer]) -> bool {
    if writers.is_empty() {
        return false;
    }
    let call = Call::History(HistoryCall::TurnHolds {
        writers: writers.to_vec(),
    });
    let answer = kernel.call(project, Request::new(Caller::native(), call)).wait();
    matches!(answer, Some(Ok(ack)) if matches!(ack.reply, Reply::Bool(true)))
}

/// Opens a gesture holding the project as it was before `writers`' turn.
/// Cancelled ([`release_before`]), nothing of it stays.
pub(crate) fn hold_before(kernel: &KernelHandle, p: &Published, project: &str, writers: &[Writer]) -> Result<Held, String> {
    let read = kernel
        .call(
            project,
            Request::new(Caller::native(), Call::History(HistoryCall::TurnBefore { writers: writers.to_vec() })),
        )
        .wait()
        .and_then(Result::ok)
        .map(|ack| ack.reply);
    let Some(Reply::Workspace(answer)) = read else {
        return Err("The project is busy.".into());
    };
    let answer = pm_model::Node::from_value(answer, p.revision());
    let before = answer
        .get("before")
        .filter(|n| !matches!(n.kind(), pm_model::NodeKind::Null))
        .ok_or("This turn's edits are no longer in the project.")?;
    let ops = pm_model::ops::diff_node_ops(p.snapshot.root(), Some(before));
    hold(kernel, project, WriteBody::Ops(ops), "This turn can't be shown as it was.")
}

/// Opens a "Before" gesture writing `body` as a writer of its own: the
/// project as it was, for a preview. Cancelled ([`release_before`]),
/// nothing of it stays. `failed`: what is said when `body` doesn't apply.
pub(crate) fn hold(kernel: &KernelHandle, project: &str, body: WriteBody, failed: &str) -> Result<Held, String> {
    let call = |call: Call| {
        kernel
            .call(project, Request::new(Caller::native(), call))
            .wait()
            .and_then(Result::ok)
            .map(|ack| ack.reply)
    };
    let Some(Reply::Gesture(gesture)) = call(Call::Gesture(GestureCall::Preview {
        label: BEFORE.into(),
    })) else {
        return Err("The project is busy.".into());
    };
    match call(Call::Gesture(GestureCall::Step {
        gesture,
        body,
        replace: true,
    })) {
        Some(reply) if !matches!(reply, Reply::Throw(_)) => Ok(Held {
            project: project.to_owned(),
            gesture,
        }),
        _ => {
            call(Call::Gesture(GestureCall::Cancel { gesture }));
            Err(failed.into())
        }
    }
}

/// `open` as the person made it: without what is only looked at ([`hold`]),
/// also while that is just being cancelled.
pub(crate) fn own_edit(open: Arc<Published>) -> Arc<Published> {
    let looked_at = open.entry.as_ref().is_some_and(|entry| entry.label == BEFORE);
    match open.entry_before.clone().filter(|_| looked_at) {
        Some(snapshot) => Arc::new(Published { snapshot, entry: None, entry_before: None, ..(*open).clone() }),
        None => open,
    }
}

/// Ends Before's gesture: cancelled, nothing of it stays. The cancel is
/// sent now, so it runs before any call sent after it (a save's seal); the
/// answer is awaited off the main thread. Should a seal no guard saw have
/// taken the gesture into history first, that step is undone while it is
/// still the latest.
pub(crate) fn release_before(kernel: &KernelHandle, held: Held) -> std::thread::JoinHandle<()> {
    let cancel = kernel.call(
        &held.project,
        Request::new(Caller::native(), Call::Gesture(GestureCall::Cancel { gesture: held.gesture })),
    );
    let kernel = kernel.clone();
    std::thread::spawn(move || {
        drop(cancel.wait());
        let sealed = kernel
            .published(&held.project)
            .is_some_and(|p| p.entry.is_none() && p.history.undo_label.as_deref() == Some(BEFORE));
        if sealed {
            drop(kernel.call(&held.project, Request::new(Caller::native(), HistoryCall::Undo)).wait());
        }
    })
}

impl Controller {
    fn open_document(&self) -> Option<(String, u64)> {
        let project = self.session.as_ref()?.project.clone();
        let document = self.kernel.published(&project)?.snapshot.doc_id;
        Some((project, document))
    }

    /// Every agent run stopped: the latest run's card, unless its own end
    /// (`ended`, [`Self::agent_runs_seen`]) already built it. A run that
    /// started and ended between two looks is caught here.
    pub(crate) fn agent_turn_ended(&mut self, ended: &[String], cx: &mut Context<Self>) {
        let Some((project, document)) = self.open_document() else {
            return;
        };
        if let Some(run) = self.mcp.latest_builtin_run(&project, document)
            && !ended.contains(&run)
        {
            self.build_change_card(run, cx);
        }
    }

    /// Reads what run `run` changed off the main thread and adds its card.
    fn build_change_card(&mut self, run: String, cx: &mut Context<Self>) {
        let (Some(p), Some((project, document))) = (self.published.clone(), self.open_document()) else {
            return;
        };
        if p.snapshot.doc_id != document {
            return;
        }
        let Some(turn) = self.mcp.run_turn(&project, document, &run) else {
            return;
        };
        let writers: Vec<Writer> = turn.writers.iter().map(|(w, _)| *w).collect();
        let label = turn.writers.last().map(|(_, l)| l.clone()).unwrap_or_default();
        self.mcp.note_run_depth(&project, document, &run, p.history.applied);
        let lanes = self
            .builtins
            .timeline
            .as_ref()
            .map(|t| lanes(&t.read(cx).model()))
            .unwrap_or_default();
        let order = self.mcp.writer_order(&project, document);
        let kernel = self.kernel.clone();
        let read_project = project.clone();
        let work = cx.background_spawn(async move {
            read_card(&kernel, &read_project, &p, &run, &label, &writers, &order, &lanes)
        });
        cx.spawn(async move |this, cx| {
            let Some(card) = work.await else { return };
            let _ = this.update(cx, |c, cx| {
                if c.open_document() != Some((project.clone(), document)) {
                    return;
                }
                let state = &mut c.agent_changes;
                if (state.project.as_str(), state.document) != (project.as_str(), document) {
                    c.end_changes_pass();
                    c.agent_changes.cards.clear();
                    c.agent_changes.project = project;
                    c.agent_changes.document = document;
                }
                let cards = &mut c.agent_changes.cards;
                cards.retain(|old| old.run_id != card.run_id);
                cards.push(card);
                let over = cards.len().saturating_sub(KEPT);
                cards.drain(..over);
                c.agent_changes.revision += 1;
                c.update_builtins(cx);
            });
        })
        .detach();
    }

    /// A publication: a document that is no longer the cards' drops them, and
    /// an Undo or Redo in history asks each card whether its step still holds.
    pub(crate) fn follow_change_cards(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.published.clone() else { return };
        if self.agent_changes.cards.is_empty() {
            return;
        }
        if self.open_document() != Some((self.agent_changes.project.clone(), self.agent_changes.document))
            || p.snapshot.doc_id != self.agent_changes.document
        {
            self.end_changes_pass();
            self.agent_changes.cards.clear();
            self.agent_changes.revision += 1;
            self.update_builtins(cx);
            return;
        }
        let navigated = p.changes.iter().any(|c| {
            c.doc_id == p.snapshot.doc_id
                && matches!(c.cause, pm_kernel::ChangeCause::Undo { .. } | pm_kernel::ChangeCause::Redo { .. })
        });
        // The undone step stays in `changes` for many publications.
        if navigated && self.agent_changes.probed != Some((p.snapshot.doc_id, p.history.clone())) {
            self.probe_change_cards(cx);
        }
    }

    /// Asks history, off the main thread, which cards' Undo or Redo step
    /// still holds.
    fn probe_change_cards(&mut self, cx: &mut Context<Self>) {
        let (project, document) = (self.agent_changes.project.clone(), self.agent_changes.document);
        let Some(history) = self.kernel.published(&project).map(|p| p.history.clone()) else {
            return;
        };
        self.agent_changes.probed = Some((document, history.clone()));
        let asks: Vec<(String, Vec<pm_mcp::app_host::RunFrame>)> = self
            .agent_changes
            .cards
            .iter()
            .map(|card| (card.run_id.clone(), self.mcp.run_frames(&project, document, &card.run_id)))
            .collect();
        let kernel = self.kernel.clone();
        let read_project = project.clone();
        let work = cx.background_spawn(async move {
            asks.into_iter()
                .map(|(run, frames)| {
                    let now = standing(&frames, |writers| holds(&kernel, &read_project, writers), &history);
                    (run, now)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let held = work.await;
            let _ = this.update(cx, |c, cx| {
                let state = &mut c.agent_changes;
                if (state.project.as_str(), state.document) != (project.as_str(), document) {
                    return;
                }
                let mut moved = false;
                for (run, standing) in held {
                    c.mcp.settle_run(&project, document, &run, standing.settle);
                    if standing.by_redo {
                        c.agent_changes.by_redo.insert(run.clone());
                    } else {
                        c.agent_changes.by_redo.remove(&run);
                    }
                    let Some(card) = c.agent_changes.card_mut(&run) else { continue };
                    let shown = if standing.applied { Shown::Applied } else { Shown::Undone };
                    let now = (shown, standing.can_undo, standing.can_redo);
                    moved |= (card.state, card.can_undo, card.can_redo) != now;
                    (card.state, card.can_undo, card.can_redo) = now;
                }
                let state = &mut c.agent_changes;
                if moved {
                    state.revision += 1;
                    c.update_builtins(cx);
                }
            });
        })
        .detach();
    }

    /// Run `run`'s Undo or Redo settled: its card reads as the history
    /// holds it now.
    pub(crate) fn change_card_settled(&mut self, run: &str, cx: &mut Context<Self>) {
        let Some((project, document)) = self.open_document() else { return };
        let undone = self.mcp.run_undone(&project, document, run).is_some();
        let Some(card) = self.agent_changes.card_mut(run) else { return };
        card.state = if undone { Shown::Undone } else { Shown::Applied };
        if undone && self.agent_changes.pass.as_ref().is_some_and(|p| p.run == run) {
            self.end_changes_pass();
        }
        self.agent_changes.revision += 1;
        self.probe_change_cards(cx);
        self.update_builtins(cx);
    }

    /// An `agent.changes` action (`pm_panel_agentpanel::changes::Action`).
    pub(crate) fn changes_action(&mut self, action: &Value, cx: &mut Context<Self>) {
        let run = action["runId"].as_str().unwrap_or_default().to_owned();
        match action["type"].as_str().unwrap_or_default() {
            "hover" => {
                let layer = action["layerId"].as_str().map(str::to_owned);
                if let Some(timeline) = &self.builtins.timeline {
                    timeline.update(cx, |t, cx| t.focus_layer(layer, cx));
                }
            }
            "undo" | "redo" if self.agent_changes.by_redo.contains(&run) => {
                self.call(Call::History(HistoryCall::Redo), cx);
            }
            "undo" => self.take_back_turn(Some(run), false, cx),
            "redo" => self.take_back_turn(Some(run), true, cx),
            "play" => {
                let toggled = self.agent_changes.pass.as_ref().is_some_and(|p| p.run == run && p.side == Review::Playing);
                self.end_changes_pass();
                if !toggled {
                    let ranges = self.change_passages(&run);
                    self.start_changes_pass(run, Review::Playing, ranges.clone(), vec![], None);
                }
                self.update_builtins(cx);
            }
            "compare" => {
                let toggled = self.agent_changes.pass.as_ref().is_some_and(|p| p.run == run && p.side != Review::Playing);
                self.end_changes_pass();
                if toggled {
                    self.update_builtins(cx);
                    return;
                }
                let (Some(p), Some((project, document))) = (self.published.clone(), self.open_document()) else {
                    return;
                };
                let Some(turn) = self.mcp.run_turn(&project, document, &run) else {
                    return;
                };
                let writers: Vec<Writer> = turn.writers.iter().map(|(w, _)| *w).collect();
                let ranges = self.change_passages(&run);
                if ranges.is_empty() {
                    return;
                }
                let kernel = self.kernel.clone();
                self.agent_changes.opening = true;
                self.agent_changes.abandoned = false;
                let held = cx.background_spawn(async move { hold_before(&kernel, &p, &project, &writers) });
                cx.spawn(async move |this, cx| {
                    let held = held.await;
                    let _ = this.update(cx, |c, cx| {
                        c.agent_changes.opening = false;
                        match held {
                            Ok(held) if std::mem::take(&mut c.agent_changes.abandoned) => {
                                release_before(&c.kernel, held);
                            }
                            Ok(held) => {
                                c.start_changes_pass(run, Review::Before, ranges.clone(), ranges, Some(held));
                            }
                            Err(e) => c.message = e,
                        }
                        c.update_builtins(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    /// Where run `run`'s changed layers sit now (those it removed, where
    /// they were), as passages to play.
    fn change_passages(&self, run: &str) -> Vec<[f64; 2]> {
        let Some(card) = self.agent_changes.cards.iter().find(|c| c.run_id == run) else {
            return vec![];
        };
        let now: HashMap<String, [f64; 2]> = self
            .published
            .as_deref()
            .map(crate::see_changes::layers)
            .unwrap_or_default()
            .iter()
            .filter_map(|l| {
                let from = seconds(&l["from"]);
                Some((l["id"].as_str()?.to_owned(), [from, from + seconds(&l["dur"])]))
            })
            .collect();
        let spans = card
            .rows
            .iter()
            .map(|r| now.get(&r.layer_id).copied().unwrap_or([r.from, r.to]))
            .collect();
        passages(spans, self.duration())
    }

    fn start_changes_pass(
        &mut self,
        run: String,
        side: Review,
        ranges: Vec<[f64; 2]>,
        after: Vec<[f64; 2]>,
        gesture: Option<Held>,
    ) {
        let label = self
            .agent_changes
            .cards
            .iter()
            .find(|c| c.run_id == run)
            .map(|c| c.label.clone())
            .unwrap_or_default();
        self.agent_changes.pass = Some(Pass {
            run,
            side,
            ranges: ranges.into(),
            after,
            gesture,
            back_to: self.time(),
            started: false,
        });
        self.agent_changes.revision += 1;
        if side != Review::Playing {
            self.message = format!("Before · {label}");
        }
        if !self.next_change_passage() {
            self.end_changes_pass();
        }
    }

    /// Plays the pass's next passage; false when none is left.
    fn next_change_passage(&mut self) -> bool {
        let Some(pass) = &mut self.agent_changes.pass else {
            return false;
        };
        let Some([from, to]) = pass.ranges.pop_front() else {
            return false;
        };
        pass.started = false;
        self.play_passage(from, to);
        true
    }

    /// A passage reached its stop (`play_range::watch_run`): the next one
    /// plays, Before turns to After, or the pass ends where it began.
    pub(crate) fn changes_passage_done(&mut self) {
        if self.agent_changes.pass.is_none() || self.next_change_passage() {
            return;
        }
        let Some(pass) = &mut self.agent_changes.pass else { return };
        if pass.side == Review::Before {
            let gesture = pass.gesture.take();
            pass.side = Review::After;
            pass.ranges = std::mem::take(&mut pass.after).into();
            self.cancel_before(gesture);
            let label = self.agent_changes.cards.iter().find(|c| Some(&c.run_id) == self.agent_changes.pass.as_ref().map(|p| &p.run)).map(|c| c.label.clone()).unwrap_or_default();
            self.message = format!("After · {label}");
            self.agent_changes.dirty = true;
            if self.next_change_passage() {
                return;
            }
        }
        let back = self.agent_changes.pass.as_ref().map(|p| p.back_to);
        self.end_changes_pass();
        if let Some(back) = back {
            self.seek(back);
        }
    }

    /// Each display tick: a pass whose run stopped short of its passage's
    /// stop (the person paused) ends there.
    pub(crate) fn watch_changes_pass(&mut self, running: bool) {
        let Some(pass) = &mut self.agent_changes.pass else { return };
        if running {
            pass.started = true;
        } else if pass.started {
            self.end_changes_pass();
        }
    }

    /// Ends the pass in progress: Before's gesture is cancelled (nothing of it
    /// stays).
    pub(crate) fn end_changes_pass(&mut self) {
        let Some(mut pass) = self.agent_changes.pass.take() else { return };
        if self.running() {
            self.transport(TransportCommand::Pause);
        }
        self.cancel_before(pass.gesture.take());
        if self.message.starts_with("Before · ") || self.message.starts_with("After · ") {
            self.message.clear();
        }
        self.agent_changes.revision += 1;
        self.agent_changes.dirty = true;
    }

    fn cancel_before(&self, gesture: Option<Held>) {
        if let Some(held) = gesture {
            release_before(&self.kernel, held);
        }
    }

    /// Before / After (and Review Cuts' Before) is ended before anything that would seal, undo, redo
    /// or write over its "before" document (`ends_preview`): a save, Undo,
    /// an edit. Its gesture is cancelled first, so the project is as it was
    /// when that runs, and the rollback never reaches history or a file.
    /// Review Cuts' Before is ended the same way.
    pub(crate) fn end_before_preview(&mut self) {
        if self.agent_changes.opening {
            self.agent_changes.abandoned = true;
        }
        if self.agent_changes.pass.as_ref().is_some_and(|p| p.gesture.is_some()) {
            self.end_changes_pass();
        }
        self.end_cut_before();
        self.fix_preview.end(&self.kernel);
    }

    /// The agent runs running now (`None`: not known this frame): each run
    /// seen running before and not now ended, and its card is built from
    /// its own end, whatever other run goes on or starts.
    pub(crate) fn agent_runs_seen(&mut self, now: Option<BTreeSet<String>>, cx: &mut Context<Self>) -> Vec<String> {
        let Some(now) = now else { return vec![] };
        let gone = ended(&self.agent_changes.running, &now);
        self.agent_changes.running = now;
        for run in &gone {
            self.build_change_card(run.clone(), cx);
        }
        gone
    }

    pub(crate) fn agent_runs_watched(&self) -> bool {
        !self.agent_changes.running.is_empty()
    }

    /// After a display tick: a pass that moved on between frames is told to
    /// the panel.
    pub(crate) fn flush_change_cards(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.agent_changes.dirty) {
            self.agent_changes.revision += 1;
            self.update_builtins(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lanes() -> Lanes {
        let lane = |spans: &[(&str, f64, f64, &str)]| {
            spans
                .iter()
                .map(|(id, a, b, l)| (id.to_string(), *a, *b, l.to_string()))
                .collect::<Vec<_>>()
        };
        Lanes {
            lanes: vec![
                lane(&[("title", 20., 23., "blue")]),
                lane(&[("wash", 0., 3., "violet")]),
                lane(&[("c1", 0., 10., "teal"), ("c2", 10., 23., "teal")]),
            ],
            labels: [("title", "blue"), ("wash", "violet"), ("c1", "teal"), ("c2", "teal")]
                .into_iter()
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .collect(),
            duration: 23.,
        }
    }

    #[test]
    fn a_card_lists_what_the_turn_added_changed_and_removed_in_time_order() {
        let before = Before {
            layers: [
                ("c1", json!({"id":"c1","type":"video","name":"IMG_1","from":0,"dur":10,"d":{"asset":"m1","gain":1}})),
                ("c2", json!({"id":"c2","type":"video","name":"IMG_2","from":10,"dur":13,"d":{"asset":"m2"}})),
                ("old", json!({"id":"old","type":"text","name":"Old title","from":5,"dur":2})),
            ]
            .into_iter()
            .map(|(id, l)| (id.to_owned(), l))
            .collect(),
            touched: ["c1", "old", "title", "wash"].into_iter().map(str::to_owned).collect(),
            others: HashSet::new(),
        };
        let layers = vec![
            json!({"id":"title","type":"text","name":"Charge anywhere.","from":20,"dur":3}),
            json!({"id":"wash","type":"solid","name":"Warm wash","from":0,"dur":3,
                "fx":[{"id":"f1","type":"blur","name":"blur"}]}),
            json!({"id":"c1","type":"video","name":"IMG_1","from":0,"dur":10,"d":{"asset":"m1","gain":0.5}}),
            json!({"id":"c2","type":"video","name":"IMG_2","from":10,"dur":13,"d":{"asset":"m2"}}),
        ];
        let card = card("run-1", "Agent · Warm the opening", &layers, &before, &lanes()).unwrap();
        assert_eq!(card.label, "Warm the opening", "the history's prefix goes");
        let rows: Vec<_> = card
            .rows
            .iter()
            .map(|r| (r.layer_id.as_str(), r.kind, r.label.as_str(), r.from, r.to))
            .collect();
        assert_eq!(
            rows,
            [
                ("c1", Kind::Changed, "teal", 0., 10.),
                ("wash", Kind::Added, "violet", 0., 3.),
                ("old", Kind::Removed, "blue", 5., 7.),
                ("title", Kind::Added, "blue", 20., 23.),
            ]
        );
        assert_eq!(card.rows[1].lines, ["Added Blur"], "added, with its effect");
        assert_eq!(card.rows[0].lines, ["Gain 0 dB → −6.02 dB"]);
        assert!(card.rows.iter().all(|r| r.layer_id != "c2"), "untouched stays out");
        let marked: Vec<Vec<bool>> = card.lanes.iter().map(|l| l.iter().map(|s| s.changed).collect()).collect();
        assert_eq!(marked, [vec![true], vec![true], vec![true, false]]);
        assert_eq!((card.state, card.can_undo, card.can_redo), (Shown::Applied, true, false));
        let untouched = Before {
            layers: [("c2".to_owned(), layers[3].clone())].into_iter().collect(),
            touched: ["c2".to_owned()].into_iter().collect(),
            others: HashSet::new(),
        };
        assert!(
            super::card("run-1", "x", &layers[3..], &untouched, &lanes()).is_none(),
            "a turn that changed nothing here has no card"
        );
    }

    #[test]
    fn a_cut_piece_is_not_a_removed_layer_and_many_lanes_keep_the_changed_ones() {
        let before = Before {
            layers: [("v", json!({"id":"v","type":"video","name":"Take","from":0,"dur":8,"d":{"asset":"m"}}))]
                .into_iter()
                .map(|(id, l)| (id.to_owned(), l))
                .collect(),
            touched: ["v"].into_iter().map(str::to_owned).collect(),
            others: HashSet::new(),
        };
        let layers = vec![
            json!({"id":"v1","type":"video","name":"Take","from":0,"dur":3,"d":{"asset":"m"}}),
            json!({"id":"v2","type":"video","name":"Take","from":3,"dur":3,"d":{"asset":"m"},
                "p":{"scale":{"v":[110,110],"kf":[],"expr":null}}}),
        ];
        let mut many = Lanes::default();
        for i in 0..12 {
            many.lanes.push(vec![(format!("x{i}"), 0., 1., "gray".into())]);
        }
        many.lanes.push(vec![("v2".into(), 3., 6., "teal".into())]);
        let card = card("r", "Punch in", &layers, &before, &many).unwrap();
        assert_eq!(card.rows.len(), 1, "the clip it cut is not gone: {:?}", card.rows);
        assert_eq!(card.rows[0].layer_id, "v2");
        assert_eq!(card.lanes.len(), LANES);
        assert!(card.lanes.last().unwrap()[0].changed, "the changed lane is kept, in its place");
    }

    #[test]
    fn passages_join_nearby_ranges_and_stop_short_of_the_end() {
        assert_eq!(
            passages(vec![[20., 23.], [0., 3.], [0., 3.], [3.2, 4.], [-1., 0.]], 23.),
            [[0., 4.], [20., 23. - END]]
        );
        assert!(passages(vec![[30., 40.]], 23.).is_empty(), "past the end plays nothing");
    }
}
