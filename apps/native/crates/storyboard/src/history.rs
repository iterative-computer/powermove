//! Undo and redo. A step is the ops that undo one change; undoing applies
//! them and keeps the ops that redo it. Changes recorded with the same
//! coalescing key in a row (one drag, one burst of typing) make one step, and
//! a step of whole-value restores keeps only the oldest value per target, so a
//! long drag stays one small step. Restores that put a target back at a
//! position all stay, since moving one target shifts the others. The history
//! also knows whether the document still matches what was last saved.
use crate::ops::{Change, Op};
use crate::{Document, Error};

/// The undo and redo stacks of one open storyboard.
#[derive(Clone, Debug)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    limit: usize,
    /// The state at the bottom of the undo stack (0 is the document as opened).
    base: u64,
    /// The last state number handed out.
    last: u64,
    /// The state the file holds.
    saved: Option<u64>,
    /// The key the top step may still grow by.
    open: Option<String>,
}

#[derive(Clone, Debug)]
struct Step {
    /// Ops that undo the step (on the redo stack: ops that redo it).
    ops: Vec<Op>,
    /// The state the document is in when the step is done.
    state: u64,
}

impl Default for History {
    fn default() -> History {
        History::new(500)
    }
}

impl History {
    /// An empty history keeping at most `limit` undo steps; the document as
    /// it is now counts as saved.
    pub fn new(limit: usize) -> History {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: limit.max(1),
            base: 0,
            last: 0,
            saved: Some(0),
            open: None,
        }
    }

    /// Records an applied change as an undo step, or into the top step when
    /// the step before it was recorded with the same `coalesce` key. Changes
    /// to the saved view alone are not steps.
    pub fn record(&mut self, change: &Change, coalesce: Option<&str>) {
        if !change.is_undoable() {
            return;
        }
        self.redo.clear();
        self.last += 1;
        let state = self.last;
        let grows = coalesce.is_some() && coalesce == self.open.as_deref();
        match self.undo.last_mut() {
            Some(top) if grows => {
                let mut ops = change.inverse.clone();
                ops.append(&mut top.ops);
                top.ops = compact(ops);
                top.state = state;
            }
            _ => {
                self.undo.push(Step {
                    ops: change.inverse.clone(),
                    state,
                });
                if self.undo.len() > self.limit {
                    self.base = self.undo.remove(0).state;
                }
            }
        }
        self.open = coalesce.map(str::to_string);
    }

    /// Ends the open step: the next change starts a new one, whatever its key.
    pub fn seal(&mut self) {
        self.open = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undoes the last step; `None` when there is nothing to undo.
    pub fn undo(&mut self, document: &mut Document) -> Result<Option<Change>, Error> {
        self.open = None;
        let Some(step) = self.undo.pop() else {
            return Ok(None);
        };
        match document.apply(&step.ops) {
            Ok(change) => {
                self.redo.push(Step {
                    ops: change.inverse.clone(),
                    state: step.state,
                });
                Ok(Some(change))
            }
            Err(e) => {
                self.undo.push(step);
                Err(e)
            }
        }
    }

    /// Redoes the last undone step; `None` when there is nothing to redo.
    pub fn redo(&mut self, document: &mut Document) -> Result<Option<Change>, Error> {
        self.open = None;
        let Some(step) = self.redo.pop() else {
            return Ok(None);
        };
        match document.apply(&step.ops) {
            Ok(change) => {
                self.undo.push(Step {
                    ops: change.inverse.clone(),
                    state: step.state,
                });
                Ok(Some(change))
            }
            Err(e) => {
                self.redo.push(step);
                Err(e)
            }
        }
    }

    /// Notes that the file now holds the document as it is.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.state());
    }

    /// Whether the document differs from what was last saved.
    pub fn is_dirty(&self) -> bool {
        self.saved != Some(self.state())
    }

    /// Forgets every step, keeping the saved marker's meaning.
    pub fn clear(&mut self) {
        let dirty = self.is_dirty();
        self.undo.clear();
        self.redo.clear();
        self.open = None;
        self.last += 1;
        self.base = self.last;
        self.saved = (!dirty).then_some(self.base);
    }

    fn state(&self) -> u64 {
        self.undo.last().map_or(self.base, |step| step.state)
    }
}

/// Drops restores a later restore of the same target overwrites, when every
/// op restores a whole value. A restore at a position always stays, since
/// moving its target shifts the others.
fn compact(ops: Vec<Op>) -> Vec<Op> {
    let restores = ops.iter().all(|op| {
        matches!(
            op,
            Op::Resize { .. }
                | Op::Put { .. }
                | Op::Thread { .. }
                | Op::Anchor { .. }
                | Op::Resolve { .. }
                | Op::Rename { .. }
                | Op::Model { .. }
                | Op::View { .. }
        )
    });
    if !restores {
        return ops;
    }
    let mut kept: Vec<Op> = Vec::with_capacity(ops.len());
    for op in ops.into_iter().rev() {
        if !kept.iter().any(|later| covers(later, &op)) {
            kept.push(op);
        }
    }
    kept.reverse();
    kept
}

/// Whether applying `later` after `earlier` leaves nothing of `earlier`.
/// Nothing covers a put or thread at a position: the others it shifted stay
/// shifted.
fn covers(later: &Op, earlier: &Op) -> bool {
    match (later, earlier) {
        (
            Op::Put { element: a, .. },
            Op::Put {
                element: b,
                index: None,
            },
        ) => a.id == b.id,
        (Op::Put { element, .. }, Op::Resize { id, .. }) => element.id == *id,
        (Op::Resize { id: a, .. }, Op::Resize { id: b, .. }) => a == b,
        (
            Op::Thread { comment: a, .. },
            Op::Thread {
                comment: b,
                index: None,
            },
        ) => a.id == b.id,
        (
            Op::Thread {
                comment: thread, ..
            },
            Op::Anchor { comment, .. } | Op::Resolve { comment, .. },
        ) => thread.id == *comment,
        (Op::Anchor { comment: a, .. }, Op::Anchor { comment: b, .. }) => a == b,
        (Op::Resolve { comment: a, .. }, Op::Resolve { comment: b, .. }) => a == b,
        (Op::Rename { .. }, Op::Rename { .. })
        | (Op::Model { .. }, Op::Model { .. })
        | (Op::View { .. }, Op::View { .. }) => true,
        _ => false,
    }
}
