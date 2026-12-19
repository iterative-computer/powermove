//! S096. v1.2.0 panels/ShaderPanel.svelte and shader/ShaderEditor.svelte.
//! Source drafts, debounce bursts and revision-bound compile work, without views.
use super::{DocumentStamp, Flight, Ticket};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const WRITE_DEBOUNCE_MS: u64 = 420;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub id: String,
    pub kind: String,
    pub code: String,
    pub locked: bool,
}
pub fn selected_shader<'a>(layers: &'a [Layer], selection: &[String]) -> Option<&'a Layer> {
    selection
        .first()
        .and_then(|id| layers.iter().find(|l| &l.id == id && l.kind == "shader"))
        .or_else(|| layers.iter().find(|l| l.kind == "shader"))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    Stale,
    Busy,
    NotFocused,
    Dirty,
    Rejected(String),
    Locked,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Write {
    pub ticket: Ticket,
    pub stamp: DocumentStamp,
    pub layer_id: String,
    pub code: String,
    pub command: Option<Value>,
    /// All writes in one focus gesture share this ID. Host maps it to one
    /// kernel lease, begins once, steps on writes and commits only at finish.
    pub gesture: Ticket,
    pub finish_gesture: bool,
}
#[derive(Debug)]
pub struct Editor {
    pub layer_id: String,
    pub stamp: DocumentStamp,
    pub draft: String,
    pub focused: bool,
    pub locked: bool,
    pub problem: Option<Problem>,
    written: String,
    due: Option<u64>,
    flight: Flight,
    pending: Option<Write>,
    gesture: Option<Ticket>,
}
impl Editor {
    pub fn new(stamp: DocumentStamp, layer_id: String, code: String, locked: bool) -> Self {
        Self {
            layer_id,
            stamp,
            draft: code.clone(),
            written: code,
            focused: false,
            locked,
            problem: None,
            due: None,
            flight: Flight::default(),
            pending: None,
            gesture: None,
        }
    }
    pub fn focus(&mut self) {
        self.focused = true;
    }
    pub fn input(&mut self, code: String, now: u64) -> Result<(), Problem> {
        if self.locked {
            return Err(Problem::Locked);
        }
        if !self.focused {
            return Err(Problem::NotFocused);
        }
        self.draft = code;
        self.due = Some(now.saturating_add(WRITE_DEBOUNCE_MS));
        Ok(())
    }
    pub fn dirty(&self) -> bool {
        self.draft != self.written
    }
    /// Publication ticks never clobber a focused or rejected/unsaved draft.
    pub fn publication(&mut self, stamp: DocumentStamp, layer: &Layer) -> Result<(), Problem> {
        if stamp.project != self.stamp.project
            || stamp.session != self.stamp.session
            || layer.id != self.layer_id
        {
            return Err(Problem::Stale);
        }
        self.locked = layer.locked;
        if !self.focused && !self.dirty() && self.pending.is_none() {
            self.draft = layer.code.clone();
            self.written = layer.code.clone();
            self.stamp = stamp;
        }
        Ok(())
    }
    /// S096: one live gesture until blur, even across 420 ms source flushes.
    /// `force` is used for blur/unmount/compile; returned work still needs ACK.
    pub fn flush(&mut self, now: u64, force: bool) -> Option<Write> {
        if self.locked && self.dirty() {
            self.problem = Some(Problem::Locked);
            return None;
        }
        if self.flight.current().is_some()
            || (!self.dirty() && (self.focused || self.gesture.is_none()))
            || !force && self.due.is_none_or(|due| now < due)
        {
            return None;
        }
        self.due = None;
        let gesture = *self
            .gesture
            .get_or_insert_with(|| Flight::default().start());
        let write = Write {
            ticket: self.flight.start(),
            stamp: self.stamp.clone(),
            layer_id: self.layer_id.clone(),
            code: self.draft.clone(),
            command: self.dirty().then(
                || json!({"type":"set_content","target":self.layer_id,"patch":{"code":self.draft}}),
            ),
            gesture,
            finish_gesture: !self.focused,
        };
        self.pending = Some(write.clone());
        Some(write)
    }
    /// Only an applied kernel result advances written text/revision. A stale or
    /// rejected command keeps its exact draft for retry/recovery.
    pub fn acknowledged(&mut self, ticket: Ticket, result: Result<DocumentStamp, String>) -> bool {
        if !self.flight.finish(ticket) {
            return false;
        }
        let write = self.pending.take().expect("write paired with flight");
        match result {
            Ok(stamp)
                if stamp.project == write.stamp.project
                    && stamp.session == write.stamp.session
                    && stamp.revision >= write.stamp.revision =>
            {
                self.written = write.code;
                self.stamp = stamp;
                self.problem = None;
                if write.finish_gesture {
                    self.gesture = None;
                }
            }
            Ok(_) => self.problem = Some(Problem::Stale),
            Err(code) => self.problem = Some(Problem::Rejected(code)),
        }
        true
    }
    /// Host must retain this controller until its final flush is acknowledged.
    pub fn blur(&mut self, now: u64) -> Option<Write> {
        self.focused = false;
        self.flush(now, true)
    }
    pub fn can_retire(&self) -> bool {
        !self.dirty() && self.pending.is_none() && self.gesture.is_none()
    }
    pub fn compile(&self) -> Result<CompileInput, Problem> {
        if self.pending.is_some() {
            return Err(Problem::Busy);
        }
        if self.dirty() {
            return Err(Problem::Dirty);
        }
        Ok(CompileInput {
            stamp: self.stamp.clone(),
            layer_id: self.layer_id.clone(),
            code: self.written.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileInput {
    pub stamp: DocumentStamp,
    pub layer_id: String,
    pub code: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compiled {
    pub diagnostics: Vec<Diagnostic>,
    pub uniform_definitions: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stamp() -> DocumentStamp {
        DocumentStamp {
            project: "p".into(),
            session: 1,
            revision: 1,
        }
    }
    fn editor() -> Editor {
        Editor::new(stamp(), "shader".into(), "ab".into(), false)
    }
    #[test]
    fn fallback_uses_only_first_selected_then_first_shader() {
        let layers = vec![
            Layer {
                id: "a".into(),
                kind: "shader".into(),
                code: "a".into(),
                locked: false,
            },
            Layer {
                id: "b".into(),
                kind: "shader".into(),
                code: "b".into(),
                locked: false,
            },
        ];
        assert_eq!(selected_shader(&layers, &["b".into()]).unwrap().id, "b");
        assert_eq!(
            selected_shader(&layers, &["missing".into(), "b".into()])
                .unwrap()
                .id,
            "a"
        );
        assert!(selected_shader(&[], &[]).is_none());
    }
    #[test]
    fn debounce_is_420_ms_and_new_input_restarts_clock() {
        let mut e = editor();
        e.focus();
        e.input("first".into(), 0).unwrap();
        e.input("second".into(), 100).unwrap();
        assert!(e.flush(519, false).is_none());
        let work = e.flush(520, false).unwrap();
        assert_eq!(
            work.command,
            Some(json!({"type":"set_content","target":"shader","patch":{"code":"second"}}))
        );
        assert!(e.flush(999, true).is_none());
    }
    #[test]
    fn writes_wait_for_real_ack_and_do_not_lose_newer_typing() {
        let mut e = editor();
        e.focus();
        e.input("one".into(), 0).unwrap();
        let one = e.flush(420, false).unwrap();
        e.input("two".into(), 421).unwrap();
        let mut next = stamp();
        next.revision = 2;
        e.acknowledged(one.ticket, Ok(next.clone()));
        assert!(e.dirty());
        let two = e.flush(841, false).unwrap();
        assert_eq!(two.stamp, next);
        assert_eq!(two.code, "two");
        assert!(!e.acknowledged(one.ticket, Ok(stamp())));
    }
    #[test]
    fn focused_draft_and_rejected_blur_are_retained() {
        let mut e = editor();
        e.focus();
        e.input("local".into(), 0).unwrap();
        let layer = Layer {
            id: "shader".into(),
            kind: "shader".into(),
            code: "foreign".into(),
            locked: false,
        };
        let mut newer = stamp();
        newer.revision = 2;
        e.publication(newer.clone(), &layer).unwrap();
        assert_eq!(e.draft, "local");
        let write = e.blur(1).unwrap();
        e.acknowledged(write.ticket, Err("stale".into()));
        e.publication(newer, &layer).unwrap();
        assert_eq!(e.draft, "local");
        assert!(!e.can_retire());
    }
    #[test]
    fn no_change_no_write_and_unmount_flushes_immediately() {
        let mut e = editor();
        e.focus();
        assert!(e.blur(0).is_none());
        assert!(e.can_retire());
        e.focus();
        e.input("pending".into(), 1).unwrap();
        let work = e.blur(1).unwrap();
        assert_eq!(work.code, "pending");
        assert!(!e.can_retire());
        e.acknowledged(work.ticket, Ok(stamp()));
        assert!(e.can_retire());
    }
    #[test]
    fn compile_waits_for_flushed_source() {
        let mut e = editor();
        e.focus();
        e.input("new".into(), 0).unwrap();
        assert_eq!(e.compile(), Err(Problem::Dirty));
        let write = e.flush(0, true).unwrap();
        assert_eq!(e.compile(), Err(Problem::Busy));
        e.acknowledged(write.ticket, Ok(stamp()));
        assert_eq!(e.compile().unwrap().code, "new");
    }
    #[test]
    fn one_focus_keeps_one_gesture_across_debounce_flushes_until_blur() {
        let mut e = editor();
        e.focus();
        e.input("one".into(), 0).unwrap();
        let one = e.flush(420, false).unwrap();
        assert!(!one.finish_gesture);
        e.acknowledged(one.ticket, Ok(stamp()));
        e.input("two".into(), 500).unwrap();
        let two = e.flush(920, false).unwrap();
        assert_eq!(two.gesture, one.gesture);
        assert!(!two.finish_gesture);
        e.acknowledged(two.ticket, Ok(stamp()));
        let close = e.blur(921).unwrap();
        assert!(close.command.is_none());
        assert!(close.finish_gesture);
        assert_eq!(close.gesture, one.gesture);
        e.acknowledged(close.ticket, Ok(stamp()));
        assert!(e.can_retire());
    }
    #[test]
    fn locked_input_is_read_only() {
        let mut e = editor();
        e.focus();
        e.locked = true;
        assert_eq!(e.input("lost".into(), 0), Err(Problem::Locked));
        assert_eq!(e.draft, "ab");
    }
}
