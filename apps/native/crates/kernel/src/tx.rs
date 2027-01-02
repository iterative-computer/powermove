//! Transactions (plan v6 §3.2.1): one state machine with today's semantics.
//!
//! A [`Project`] is one open project inside the kernel actor: its
//! [`DocumentStore`], its single **open entry** (today's `pending` history
//! entry) and the transaction bookkeeping around it. Every write API of the
//! v1–3 contract is modelled as a [`Call`] and answered in **its own form**
//! ([`Reply`]), as C-MATRIX's write-admission table records it:
//!
//! | Today | Here |
//! |---|---|
//! | `history.do(label, fn)` | [`HistoryCall::Do`] (native body) or `Begin` + writes + `Commit`/`Rollback` (realm-run callback) |
//! | `history.begin/commit/cancel` | [`HistoryCall::Begin`]/[`Commit`](HistoryCall::Commit)/[`Cancel`](HistoryCall::Cancel) |
//! | `history.external` | [`HistoryCall::External`]; undo runs the closure through a [`Continuation`] |
//! | `history.undo/redo` | [`HistoryCall::Undo`]/[`Redo`](HistoryCall::Redo) |
//! | `edit.begin/dispatch/apply/mutate/commit/cancel` | [`EditCall`] (returns [`EditResult`], `bool`, or a throw, as today) |
//! | `EditGestureAPI` command mode, native drags | [`GestureCall`] (joinable gesture lease streaming provisional steps) |
//! | `workspace.mutate` | [`WorkspaceCall::Mutate`] |
//! | MCP / UI / agent edits | [`Call::Transact`] (optional expected revision) |
//! | `PM.proj` raw writes, touches (write barrier flush) | [`Call::DirectWrite`] |
//!
//! # The rules (and the rule that picked each)
//!
//! * **Short transactions never wait.** The actor runs one call at a time,
//!   so a short transaction *is* the writer lease: it stages, validates,
//!   publishes and replies before the next call runs. If an entry is open
//!   (any owner, any realm), the write applies immediately and **folds** into
//!   it; the ack says `folded: Some(entry)` (§3.2.1 "today's nesting is
//!   kept"; D10 queueing is not implemented, as decided).
//! * **One open entry per project, nesting by depth**, exactly as
//!   `history.begin` nests today. `edit.begin` and gestures open a **lease**
//!   inside it; `edit.begin` throws while another live source edit exists.
//! * **Cancel never removes an acknowledged write.** `edit.cancel`, a
//!   gesture cancel and `history.do`'s throw path revert only the lease
//!   owner's operations, newest first, each only if its after-image still
//!   holds (a [`Probe`] per operation, checked against the staged tree).
//!   Foreign writes folded in are split into their own history entry. If any
//!   owner inverse conflicts (overlapping values, a create/delete the foreign
//!   writer depends on, or an ambiguous index identity), nothing is reverted:
//!   the entry is kept whole
//!   and the reply carries [`Notice::CommitWithNotice`]. Rule: S5's choice,
//!   "the simplest implementation that satisfies the invariant", favouring
//!   keeping work.
//! * **`history.cancel` keeps the edits and drops the entry**, as today.
//! * **Owner failure seals.** When a realm generation fails
//!   ([`Call::RealmFailed`]), its open entry is recorded whole (owner and
//!   foreign operations; every applied write was acknowledged when it
//!   returned), later calls from that generation are refused
//!   ([`KernelError::StaleGeneration`], they were never acknowledged), and
//!   its external entries become undo barriers.
//! * **Txids.** Calls may carry `txid`; with the caller's realm and
//!   generation it forms a [`TxId`]. A retry returns the stored [`Ack`]
//!   without running again; [`Call::QueryTx`] answers a lost acknowledgement.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use pm_model::patch::{Patch, PathPart};
use pm_model::{Document, JsString, Node, NodeKind, Op, Value};

use crate::commands::Origin;
use crate::document::{Applied, ChangeCause, DocumentStore, Snapshot, Step, WriteBody};
use crate::error::TransactionError;
use crate::history::ExternalRef;
use crate::project_fonts::RestoredFonts;
use crate::selection::Selection;

/// The native realm (shell, native UI, MCP and agents running in Rust).
pub const NATIVE_REALM: u32 = 0;

/// A writer: a realm and its generation (a restarted realm gets a new one).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Writer {
    pub realm: u32,
    pub generation: u32,
}

/// Who a rollback belongs to that could not leave history with the edits it
/// takes back: nobody, so undoing an agent's turn does not undo it too.
const ROLLED_BACK: Writer = Writer {
    realm: u32::MAX,
    generation: 0,
};

/// Who is calling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Caller {
    pub writer: Writer,
    /// The origin edits from this caller carry (lock policy, provenance).
    pub origin: Origin,
}

impl Caller {
    /// The native UI.
    pub fn native() -> Caller {
        Caller {
            writer: Writer {
                realm: NATIVE_REALM,
                generation: 1,
            },
            origin: Origin::Interface,
        }
    }

    pub fn realm(realm: u32, generation: u32, origin: Origin) -> Caller {
        Caller {
            writer: Writer { realm, generation },
            origin,
        }
    }
}

/// `(realm, generation, txid)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TxId {
    pub realm: u32,
    pub generation: u32,
    pub txid: u64,
}

/// One call into a project.
#[derive(Clone, Debug)]
pub struct Request {
    pub caller: Caller,
    /// Optional transaction id for retry dedupe and lost-ack recovery.
    pub txid: Option<u64>,
    /// Pins all call kinds, including selection and gesture lifecycle, to one
    /// document lifetime. A reused project/layer ID grants no authority.
    pub expected_document: Option<u64>,
    /// Outside-history workers must not race a newer revision or an open edit.
    pub outside_revision: Option<u64>,
    /// The caller answers a change it was told of (an extension keeping
    /// something in step with the project): the edit joins the step it
    /// follows instead of becoming one. As its own step it would trap Undo:
    /// taking it back is a change too, and the answer puts it back.
    pub follows: bool,
    pub call: Call,
}

/// How much a person can do in a project they are only looking at: a watcher's
/// side of it, or their own while that shows. Agents go on in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Looks {
    /// Nothing at all.
    Still,
    /// Pick layers and keys.
    Around,
}
impl Looks {
    pub(crate) fn refuses(self, request: &Request) -> bool {
        matches!(request.caller.origin, Origin::Interface | Origin::Extension)
            // It keeps something in step with a change that was let in.
            && !request.follows
            && !(self == Looks::Around && matches!(request.call, Call::Selection(_)))
            && request.call.acts()
    }
}

impl Request {
    pub fn new(caller: Caller, call: impl Into<Call>) -> Request {
        Request {
            caller,
            txid: None,
            expected_document: None,
            outside_revision: None,
            follows: false,
            call: call.into(),
        }
    }

    pub fn following(mut self, follows: bool) -> Request {
        self.follows = follows;
        self
    }

    pub fn outside_revision(mut self, revision: u64) -> Request {
        self.outside_revision = Some(revision);
        self
    }

    pub fn with_document(mut self, document: u64) -> Request {
        self.expected_document = Some(document);
        self
    }

    pub fn with_txid(mut self, txid: u64) -> Request {
        self.txid = Some(txid);
        self
    }
}

/// From one branch of a project to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crossing {
    pub from: BranchAt,
    pub to: BranchAt,
}
/// A branch, and the version it is at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchAt {
    pub branch: String,
    pub version: String,
}
/// What a branch becomes with another merged into it.
#[derive(Clone, Debug)]
pub struct Merged {
    pub project: Value,
    pub fonts: Option<RestoredFonts>,
    pub label: String,
}
#[derive(Clone, Debug)]
pub enum Call {
    Extension(crate::extensions::ExtensionCall),
    History(HistoryCall),
    Edit(EditCall),
    Gesture(GestureCall),
    Workspace(WorkspaceCall),
    Memory(crate::MemoryCall),
    AdmitMedia(crate::MediaAdmission),
    Selection(SelectionCall),
    /// Validated whole-document restore; never folds across an open entry.
    Restore {
        project: Value,
        label: String,
        /// The fonts it was set in, for a version of the project itself;
        /// `None` leaves the project's as they are.
        fonts: Option<RestoredFonts>,
        expected_revision: u64,
        expected_document: u64,
    },
    /// [`Call::Restore`] of what people who share the project made of it: it
    /// brings the originals its versions of media are, which a restore
    /// leaves as they are here.
    TakeShared {
        /// Of the project this file is ([`crate::Kernel::file_project`]), and
        /// no other: one saved as another file since isn't theirs.
        /// `None`: whichever is open.
        file_project: Option<String>,
        project: Value,
        label: String,
        fonts: Option<RestoredFonts>,
        expected_revision: u64,
        expected_document: u64,
    },
    /// [`Call::TakeShared`] of another branch of the project. It is no step:
    /// each branch has its own, and those of the one it goes to are there
    /// again as long as nothing changed there since.
    TakeBranch {
        file_project: String,
        project: Value,
        fonts: Option<RestoredFonts>,
        crossing: Crossing,
        /// What is merged into that branch right away, as a step of its own.
        merged: Option<Merged>,
        expected_revision: u64,
        expected_document: u64,
    },
    /// Looks again for the originals of the document's media versions that
    /// weren't on this Mac. Changes nothing else.
    FindOriginals,
    /// A short native edit (UI, MCP, agents): one step, or folded.
    Transact {
        label: Option<String>,
        body: WriteBody,
        /// Refuse with `Stale` unless the document is at this revision.
        expected_revision: Option<u64>,
    },
    /// A document command and its resulting Interface selection, in one history step.
    TransactWithSelection {
        label: Option<String>,
        body: WriteBody,
        expected_revision: Option<u64>,
        selection: SelectionCall,
    },
    /// The write barrier's flush of direct `PM.proj` writes (per-path last
    /// writer wins plus validation). Never an undo step of its own; folds
    /// into an open entry, as today's snapshot diff picks it up.
    DirectWrite {
        ops: Vec<Op>,
    },
    /// Composition navigation, validated on the actor. Declines during an edit;
    /// publishes without adding an undo step, like main Comps.open.
    OpenComposition {
        comp_id: String,
        document: u64,
    },
    /// Clears stale persisted `"missing": true` flags on effects and transitions
    /// whose provider is now registered (matching Electron's hydrate pass).
    ReconcileMissingDefinitions {
        effects: BTreeSet<String>,
        builtin_effects: BTreeSet<String>,
        transitions: BTreeSet<String>,
    },
    /// Lost acknowledgement: the stored ack of `txid`, if any.
    QueryTx {
        txid: TxId,
    },
    /// The caller's realm generation crashed, hung or was disposed.
    RealmFailed,
    /// A realm finished running an external closure the kernel asked for.
    ExternalDone {
        ticket: u64,
        ok: bool,
        message: Option<String>,
    },
}
impl Call {
    /// Answers from the history and changes nothing, so there is nothing to
    /// publish.
    pub(crate) fn only_reads(&self) -> bool {
        matches!(
            self,
            Call::History(
                HistoryCall::Mark
                    | HistoryCall::TurnBefore { .. }
                    | HistoryCall::TurnHolds { .. }
                    | HistoryCall::Selected
            )
        )
    }
    /// Changes the project or its history, what is picked in it, or which
    /// composition is open: what a person can't do while they only look
    /// ([`Looks`]). Not what ends an edit begun before that, what the host does
    /// by itself, or what others who share the project did.
    pub(crate) fn acts(&self) -> bool {
        match self {
            Call::Edit(call) => matches!(
                call,
                EditCall::Begin { .. }
                    | EditCall::Dispatch { .. }
                    | EditCall::Apply { .. }
                    | EditCall::Mutate { .. }
                    | EditCall::MutateBegin { .. }
            ),
            Call::Gesture(call) => matches!(
                call,
                GestureCall::Begin { .. } | GestureCall::Preview { .. } | GestureCall::Step { .. }
            ),
            Call::History(call) => !matches!(
                call,
                HistoryCall::AgentTurn { .. }
                    | HistoryCall::Commit { .. }
                    | HistoryCall::Cancel
                    | HistoryCall::Rollback
                    | HistoryCall::Seal
                    | HistoryCall::Lapse
            ) && !self.only_reads(),
            Call::Memory(_)
            | Call::AdmitMedia(_)
            | Call::Selection(_)
            | Call::Restore { .. }
            | Call::TakeBranch { .. }
            | Call::Transact { .. }
            | Call::TransactWithSelection { .. }
            | Call::DirectWrite { .. }
            | Call::OpenComposition { .. } => true,
            // How the panels stand is the app's, and no edit.
            Call::Workspace(_)
            | Call::Extension(_)
            | Call::TakeShared { .. }
            | Call::FindOriginals
            | Call::ReconcileMissingDefinitions { .. }
            | Call::QueryTx { .. }
            | Call::RealmFailed
            | Call::ExternalDone { .. } => false,
        }
    }
}

/// Opaque actor/document-bound history position. Foreign edits prevent squash.
#[derive(Clone, Debug)]
pub struct ActorHistoryMark {
    document: u64,
    writer: Writer,
    serial: u64,
    mark: crate::HistoryMark,
}

impl ActorHistoryMark {
    pub fn writer(&self) -> Writer {
        self.writer
    }
}

#[derive(Clone, Debug)]
pub enum SelectionCall {
    /// Explicit user navigation. Command results belong in TransactWithSelection
    /// or inside an open document gesture.
    User(Box<SelectionCall>),
    /// Changes layers, keys and channel together; user() records one navigation step.
    Batch(Vec<SelectionCall>),
    /// Live gesture feedback or document-driven selection, without history.
    Preview(Vec<SelectionCall>),
    /// Record the completed gesture against its original Interface selection.
    FinishGesture {
        document: u64,
        before: Selection,
    },
    Layers {
        ids: Vec<String>,
        add: bool,
    },
    ToggleLayer(String),
    Keys(Vec<String>),
    /// Keys as picked on their layers, `(layer, key)` (key ids may repeat
    /// across layers).
    LayerKeys(Vec<(String, String)>),
    Channel(Option<String>),
    Clear,
}
impl SelectionCall {
    pub fn user(self) -> Self {
        Self::User(Box::new(self))
    }
}
impl From<SelectionCall> for Call {
    fn from(value: SelectionCall) -> Self {
        Self::Selection(value)
    }
}

#[derive(Clone, Debug)]
pub enum HistoryCall {
    /// Explicit navigation record; suppressed inside an entry or after undo.
    Selection {
        before: Selection,
        after: Selection,
    },
    Mark,
    /// MCP run lifecycle; no document mutation.
    AgentTurn {
        active: bool,
    },
    Squash {
        mark: ActorHistoryMark,
        label: String,
        expected_revision: u64,
    },
    /// Probe-check every segment of one writer's turn. With keep_mine=false
    /// a conflict returns a confirmation fact without changing the document.
    UndoWriter {
        writer: Writer,
        keep_mine: bool,
        label: String,
    },
    /// A run that reconnected can have several writers. Probe the entire
    /// run in history order and commit all allowed inverses in one edit.
    UndoWriters {
        writers: Vec<Writer>,
        keep_mine: bool,
        label: String,
    },
    /// Takes back what the mark's writer changed since it, around the edits
    /// others made meanwhile; what they changed over it stays theirs.
    UndoSince {
        mark: ActorHistoryMark,
        label: String,
    },
    /// What a turn's writers changed, read from history: `{before, paths}`,
    /// the document as it was before the oldest step of theirs still applied
    /// (`null` when none is), and the paths their steps wrote, oldest first.
    /// Reads only; no history or document change.
    TurnBefore {
        writers: Vec<Writer>,
    },
    /// Whether any step of these writers is still applied
    /// ([`Reply::Bool`]). Reads only.
    TurnHolds {
        writers: Vec<Writer>,
    },
    /// What is selected once every call before this one is done
    /// ([`Reply::Selection`]). Reads only.
    Selected,
    /// Group this writer's segments without crossing another writer's entry.
    SquashSegments {
        mark: ActorHistoryMark,
        label: String,
        expected_revision: u64,
    },
    /// `history.do` with a native body: atomic, nests into an open entry.
    Do {
        label: String,
        body: WriteBody,
    },
    Begin {
        label: String,
    },
    Commit {
        label: Option<String>,
    },
    /// Drops the pending entry, keeps the edits.
    Cancel,
    /// Closes the open entry as one undo step whoever still holds it (a
    /// save, close or quit that cannot wait for an edit whose owner never
    /// ends it). An agent's or extension's structural edit that is applying
    /// is waited for, at most [`UNDO_WAIT_LIMIT`]. `false` when nothing was
    /// open or nothing changed.
    Seal,
    /// `history.do`'s throw path (the realm-run callback threw): reverts the
    /// entry owner's operations (selectively) and closes the entry.
    Rollback,
    External {
        label: String,
        handle: u64,
        bytes: usize,
        cleanup: bool,
    },
    Undo,
    Redo,
    /// The editor's Undo command. `seal_left_open`: the person is neither
    /// dragging nor typing, so an edit still open is one its owner left
    /// open; it is sealed first and is the step undone. Decided here, when
    /// the call runs, not from a publication the editor read earlier.
    EditorUndo {
        seal_left_open: bool,
    },
    /// The kernel's own: history calls waiting longer than their limit end
    /// the edit they wait for (see [`Project::wait_deadline`]).
    #[doc(hidden)]
    Lapse,
    /// `PM.hist.undoIfTop(id)`.
    UndoIfTop {
        entry: u64,
    },
    /// `PM.hist.clear()`.
    Clear,
}

#[derive(Clone, Debug)]
pub enum EditCall {
    Begin {
        label: String,
    },
    Dispatch {
        body: WriteBody,
    },
    Apply {
        body: WriteBody,
        base_revision: Option<u64>,
        label: Option<String>,
    },
    /// `edit.mutate`: the operations the realm's structural action produced.
    Mutate {
        label: String,
        ops: Vec<Op>,
    },
    Commit {
        label: Option<String>,
    },
    Cancel,
    /// `edit.mutate` whose action a realm runs: opens a lease on the entry
    /// ([`Reply::Mutation`]). What the realm writes until it finishes or
    /// aborts is that lease's, so an edit inside another takes back only its
    /// own writes.
    MutateBegin {
        label: String,
    },
    /// The action returned: its last writes, then the lease ends (the
    /// outermost one closes the entry as one step).
    MutateFinish {
        lease: u64,
        ops: Vec<Op>,
        label: Option<String>,
    },
    /// The action threw: reverts what the realm wrote since the lease began.
    MutateAbort {
        lease: u64,
    },
}

#[derive(Clone, Debug)]
pub enum GestureCall {
    Begin {
        label: String,
    },
    /// A gesture that only shows the project another way for a while (the
    /// project before an agent's turn) and is always cancelled: work brought
    /// back after a crash is never what it showed.
    Preview {
        label: String,
    },
    /// A provisional step. `replace`: supersede the previous step (from-start
    /// semantics for relative drags); otherwise accumulate.
    Step {
        gesture: u64,
        body: WriteBody,
        replace: bool,
    },
    Commit {
        gesture: u64,
    },
    Cancel {
        gesture: u64,
    },
    /// Ends the gestures panels left open: those with no step for `idle`,
    /// kept as letting go keeps them. An open gesture holds back imports and
    /// project-wide edits, and a panel whose release never arrived (its
    /// pointer left the window, its code was replaced) holds one for good.
    /// The app's own gestures and a [`Preview`](Self::Preview) stay.
    /// [`Reply::Bool`]: whether any ended.
    Settle {
        idle: std::time::Duration,
    },
}

#[derive(Clone, Debug)]
pub enum WorkspaceCall {
    Get,
    /// `workspace.mutate`: the workspace after the realm's callback ran.
    /// `threw`: the callback threw after writing (partial writes are kept,
    /// and the throw is returned, as today).
    Mutate {
        next: Value,
        threw: Option<String>,
    },
    /// Writes `next` only while the workspace still equals `expected` (what
    /// the caller read), so another writer between that read and this write
    /// is never overwritten. Replies with the workspace as it now stands,
    /// which equals `next` only when the swap applied.
    Replace {
        expected: Value,
        next: Value,
    },
}

macro_rules! into_call {
    ($t:ty, $v:ident) => {
        impl From<$t> for Call {
            fn from(c: $t) -> Call {
                Call::$v(c)
            }
        }
    };
}
into_call!(HistoryCall, History);
into_call!(EditCall, Edit);
into_call!(GestureCall, Gesture);
into_call!(WorkspaceCall, Workspace);

/// `EditResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct EditResult {
    pub ok: bool,
    pub message: Option<String>,
    pub revision: u64,
}

/// Run an external closure in its realm, then send [`Call::ExternalDone`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Continuation {
    pub ticket: u64,
    pub handle: u64,
    pub direction: Direction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Undo,
    Redo,
}

/// A call's answer, in the form the API returns today.
#[derive(Clone, Debug)]
pub enum Reply {
    Activation(u64),
    Export(crate::extensions::ExportJob),
    /// `undefined`.
    Unit,
    Mark(ActorHistoryMark),
    Selection(crate::Selection),
    Bool(bool),
    /// `history.begin`: the before snapshot (`null` inside a scoped entry).
    Before(Option<Snapshot>),
    /// `history.external`: the entry id (`null` when refused).
    Entry(Option<u64>),
    Edit(EditResult),
    /// A short native edit or `history.do`: the revision, and whether the
    /// document changed.
    Applied {
        revision: u64,
        changed: bool,
    },
    /// The caller's realm runs the closure inline, then reports.
    Continuation(Continuation),
    Workspace(Value),
    Memory {
        entry: Option<Value>,
        total: usize,
        sequence: u64,
    },
    /// A gesture opened.
    Gesture(u64),
    /// A realm's structural edit opened: its lease.
    Mutation(u64),
    /// `QueryTx`.
    Ack(Option<Box<Ack>>),
    /// A throw where today throws.
    Throw(KernelError),
}

/// What a change is labelled that puts another branch in the project
/// ([`Call::TakeBranch`]).
pub const SWITCHED: &str = "Switch";

/// Something the user should hear about.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// A cancel could not revert without removing acknowledged work; the
    /// whole entry was kept (undoable).
    CommitWithNotice { label: String, reason: String },
    /// A cancel reverted the owner; folded foreign writes became their own
    /// entry.
    ForeignSplit { label: String, writes: usize },
    /// A failed realm's open entry was sealed into history.
    Sealed { label: String, writes: usize },
    /// Undo stopped at an entry whose realm is gone.
    Barrier { label: String },
    /// The edit is applied but its journal write failed (disk full, I/O
    /// error): it is not crash-safe until the next successful write.
    NotDurable { message: String },
}

/// Errors returned as throws (or refusals) in the caller's API form.
#[derive(Clone, Debug, PartialEq)]
pub enum KernelError {
    Transaction(TransactionError),
    /// `edit.begin` while a source edit is live.
    SourceEditActive,
    /// The calling realm generation failed; nothing from it is admitted.
    StaleGeneration,
    /// An external closure threw, or its realm stopped.
    ExternalFailed(String),
    /// `workspace.mutate`'s callback threw (its partial writes are kept).
    Callback(String),
    /// A direct write was refused; `resync` holds the authority's value at
    /// each refused path (`None`: it no longer exists).
    DirectWrite {
        message: String,
        resync: Vec<(Vec<PathPart>, Option<Value>)>,
    },
    UnknownTicket,
    NoSuchGesture,
    Guard(String),
}

impl std::fmt::Display for KernelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KernelError::Transaction(e) => e.fmt(f),
            KernelError::SourceEditActive => f.write_str("A source edit is already active"),
            KernelError::StaleGeneration => {
                f.write_str("This extension was restarted; the call was not applied")
            }
            KernelError::ExternalFailed(m) => write!(f, "{m}"),
            KernelError::Callback(m) => write!(f, "{m}"),
            KernelError::DirectWrite { message, .. } => f.write_str(message),
            KernelError::UnknownTicket => f.write_str("Unknown continuation"),
            KernelError::Guard(message) => f.write_str(message),
            KernelError::NoSuchGesture => f.write_str("That drag is not in progress"),
        }
    }
}

impl From<TransactionError> for KernelError {
    fn from(e: TransactionError) -> Self {
        KernelError::Transaction(e)
    }
}

/// The acknowledgement of one call.
#[derive(Clone, Debug)]
pub struct Ack {
    pub txid: Option<TxId>,
    /// The document revision after the call.
    pub revision: u64,
    /// The open entry the call's write folded into.
    pub folded: Option<u64>,
    pub notice: Option<Notice>,
    pub reply: Reply,
}

/// Messages the kernel sends to realms (delivered by the actor).
#[derive(Clone, Debug, PartialEq)]
pub enum RealmMessage {
    /// Run an external undo/redo closure, then send [`Call::ExternalDone`].
    RunExternal {
        writer: Writer,
        continuation: Continuation,
    },
    /// An external entry retired; run its cleanup closure.
    Cleanup { writer: Writer, handle: u64 },
}

/// What [`Project::handle`] produced.
#[derive(Debug)]
pub struct Handled {
    /// `None`: the reply is deferred until an external closure finishes in
    /// another realm (`deferred` names the ticket).
    pub reply: Option<Ack>,
    pub deferred: Option<u64>,
    /// Deferred replies this call resolved: `(ticket, ack)`.
    pub resolved: Vec<(u64, Ack)>,
}

impl Handled {
    fn reply(ack: Ack) -> Handled {
        Handled {
            reply: Some(ack),
            deferred: None,
            resolved: Vec::new(),
        }
    }
}

/// An operation's after-image, checked before its inverse may apply.
#[derive(Clone, Debug)]
enum Probe {
    Path {
        path: Vec<PathPart>,
        node: Option<Node>,
    },
    Element {
        array: Vec<PathPart>,
        id: JsString,
        node: Option<Node>,
    },
    Order {
        array: Vec<PathPart>,
        ids: Vec<JsString>,
    },
}

/// One write applied while the entry was open.
#[derive(Clone, Debug)]
struct EntryOp {
    after_root: Option<Node>,
    writer: Writer,
    label: String,
    origin: Origin,
    /// Undo/redo applied while the entry was open (today's snapshot diff
    /// includes them; a cancel neither reverts nor splits them).
    navigation: bool,
    forward: Vec<Op>,
    inverse: Vec<Op>,
    scopes: Vec<Vec<PathPart>>,
    probes: Vec<Probe>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeaseKind {
    Edit,
    Gesture,
    /// A realm-run `edit.mutate`; these nest.
    Mutation,
}

#[derive(Clone, Debug)]
struct Lease {
    id: u64,
    kind: LeaseKind,
    owner: Writer,
    label: String,
    origin: Origin,
    /// Index into `ops` where the lease began.
    start: usize,
    selection: Selection,
    /// The previous provisional step (index into `ops`), for `replace`.
    last_step: Option<usize>,
    /// When it began or last took a step ([`GestureCall::Settle`]).
    touched: std::time::Instant,
}

/// How long a panel's gesture goes without a step before its next one ends it.
const LEFT_OPEN: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Debug)]
struct OpenEntry {
    id: u64,
    label: String,
    origin: Origin,
    owner: Writer,
    /// One element per open `begin`/lease (today's `depth`), so a failed
    /// realm's nesting can be released.
    holders: Vec<Writer>,
    /// Opened by `edit.begin` or a gesture (`history.begin` inside returns
    /// `null`, as a scoped pending entry had no snapshot).
    scoped: bool,
    before: Arc<Document>,
    before_selection: Selection,
    base_token: u64,
    ops: Vec<EntryOp>,
    leases: Vec<Lease>,
    rebased: bool,
    /// Opened by a follow-up ([`Request::follows`]).
    follows: bool,
}

/// What a selective cancel reverts.
#[derive(Clone, Copy, Debug)]
enum Scope {
    /// A lease's owner operations since it began.
    Lease(u64),
    /// Everything this writer wrote into the entry (`history.do` threw).
    Writer(Writer),
}

/// Retained acknowledgements per project.
const MAX_ACKS: usize = 4096;

/// A structural edit finished after its entry was closed under it (a
/// `history.do` inside it threw, or the realm closed the entry itself).
const MUTATION_CLOSED: &str =
    "This edit was closed before it finished; its last changes were not applied";

impl OpenEntry {
    /// Releases one level held by `writer` (or, if it holds none, the
    /// newest level: today's depth counter had no owner).
    fn release(&mut self, writer: Writer) {
        match self.holders.iter().rposition(|h| *h == writer) {
            Some(i) => {
                self.holders.remove(i);
            }
            None => {
                self.holders.pop();
            }
        }
    }
}

/// One open project inside the kernel.
pub struct Project {
    pub(crate) store: DocumentStore,
    entry: Option<OpenEntry>,
    acks: HashMap<TxId, Ack>,
    ack_order: VecDeque<TxId>,
    dead: HashSet<Writer>,
    workspace: Value,
    composition_selections: HashMap<String, Vec<String>>,
    next_id: u64,
    mutation_serial: u64,
    mutations: VecDeque<(u64, Writer)>,
    record_writers: HashMap<u64, Writer>,
    /// The running call's [`Request::follows`].
    follows: bool,
    /// Every writer that ran an agent turn (each turn has its own). Undo and
    /// Redo by anyone else step over a run of one turn's steps as one step.
    turn_writers: HashSet<Writer>,
    /// History-only finalization waits for the person's current entry to end.
    pending_squashes: HashMap<Writer, (ActorHistoryMark, String)>,
    /// Undo, Redo and Seal calls that arrived while another writer's edit
    /// was applying (PM-718), in arrival order; they run when it has ended,
    /// or when they have waited `wait_limit` and it was ended for them.
    waiting: VecDeque<Waiting>,
    wait_limit: std::time::Duration,
    /// Writers whose edit was ended for a waiting call: their writes are
    /// refused until they finish, abort or begin an edit again.
    lapsed: HashSet<Writer>,
    /// The last [`GestureCall::Preview`].
    preview: Option<u64>,
    /// The ticket a waiting call already answers to, reused by the deferred
    /// step it runs (an external undo in another realm).
    reuse_ticket: Option<u64>,
    /// Continuations waiting for a realm: ticket → (waiting caller, inline).
    tickets: HashMap<u64, Ticket>,
    outbox: Vec<RealmMessage>,
    notices: Vec<Notice>,
    extensions: crate::extensions::Extensions,
    /// The notes `MemoryCall::Clear` deleted, and from which document.
    cleared_notes: Option<(u64, Value)>,
}

/// How long Undo, Redo and Seal wait for another writer's structural edit
/// before it is ended for them (aborted: its writes reverted whole, or kept
/// whole as a step when they can't be). Below the editor's 3 s wait before
/// a save, so a save always finishes.
pub const UNDO_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// A history call held until another writer's edit has finished applying.
#[derive(Clone, Debug)]
struct Waiting {
    ticket: u64,
    caller: Caller,
    txid: Option<u64>,
    call: HistoryCall,
    since: std::time::Instant,
}

/// The same press again: collapsed into the one already waiting.
fn same_press(a: &HistoryCall, b: &HistoryCall) -> bool {
    match (a, b) {
        (HistoryCall::UndoIfTop { entry: x }, HistoryCall::UndoIfTop { entry: y }) => x == y,
        (HistoryCall::EditorUndo { .. }, HistoryCall::EditorUndo { .. }) => true,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

#[derive(Clone, Debug)]
struct Ticket {
    external: ExternalRef,
    label: String,
    /// The caller's realm runs the closure itself (the reply to
    /// `ExternalDone` is the result); otherwise the undo caller's reply is
    /// deferred until then.
    inline: bool,
    txid: Option<TxId>,
}

impl Project {
    pub fn new(store: DocumentStore) -> Project {
        Project {
            store,
            entry: None,
            acks: HashMap::new(),
            ack_order: VecDeque::new(),
            dead: HashSet::new(),
            workspace: Value::Null,
            composition_selections: HashMap::new(),
            next_id: 1,
            mutation_serial: 0,
            mutations: VecDeque::new(),
            record_writers: HashMap::new(),
            follows: false,
            turn_writers: HashSet::new(),
            pending_squashes: HashMap::new(),
            waiting: VecDeque::new(),
            wait_limit: UNDO_WAIT_LIMIT,
            lapsed: HashSet::new(),
            preview: None,
            reuse_ticket: None,
            tickets: HashMap::new(),
            outbox: Vec::new(),
            notices: Vec::new(),
            extensions: Default::default(),
            cleared_notes: None,
        }
    }

    pub fn store(&self) -> &DocumentStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut DocumentStore {
        &mut self.store
    }

    pub fn workspace(&self) -> &Value {
        &self.workspace
    }

    pub fn set_workspace(&mut self, workspace: Value) {
        self.workspace = workspace;
    }

    /// The open entry: `(id, label, depth)` (the "gesture open" indicator).
    pub fn open_entry(&self) -> Option<(u64, &str, u32)> {
        self.entry
            .as_ref()
            .map(|e| (e.id, e.label.as_str(), e.holders.len() as u32))
    }

    /// Whether a live source edit (`edit.begin`) is open.
    pub fn source_edit_live(&self) -> bool {
        self.entry
            .as_ref()
            .is_some_and(|e| e.leases.iter().any(|l| l.kind == LeaseKind::Edit))
    }

    /// Messages for realms produced since the last call.
    pub fn take_outbox(&mut self) -> Vec<RealmMessage> {
        std::mem::take(&mut self.outbox)
    }

    pub(crate) fn push_notice(&mut self, notice: Notice) {
        self.notices.push(notice);
    }

    /// Notices produced since the last call.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    fn next(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn revision(&self) -> u64 {
        self.store.revision()
    }

    /// Runs one call. The single entry point of the transaction layer.
    pub fn handle(&mut self, request: Request) -> Handled {
        let Request {
            caller,
            txid,
            expected_document,
            outside_revision,
            follows,
            call,
        } = request;
        self.follows = follows && caller.origin == Origin::Extension;
        if outside_revision.is_some_and(|r| r != self.revision() || (self.entry.is_some() && !matches!(&call, Call::Transact {body,..} if self.independent_composition(body)))) {
            return Handled::reply(self.ack(
                None,
                None,
                None,
                Reply::Throw(KernelError::Guard(
                    "The project changed or has an open edit".into(),
                )),
            ));
        }
        if expected_document.is_some_and(|document| document != self.store.doc_id()) {
            return Handled::reply(self.ack(
                None,
                None,
                None,
                Reply::Throw(KernelError::Guard(
                    "The document was closed or replaced; the request was not applied".into(),
                )),
            ));
        }
        let txid = txid.map(|txid| TxId {
            realm: caller.writer.realm,
            generation: caller.writer.generation,
            txid,
        });
        if let Call::QueryTx { txid } = &call {
            let ack = self.acks.get(txid).cloned().map(Box::new);
            return Handled::reply(self.ack(None, None, None, Reply::Ack(ack)));
        }
        if let Some(key) = txid
            && let Some(ack) = self.acks.get(&key)
        {
            return Handled::reply(ack.clone());
        }
        if self.dead.contains(&caller.writer) {
            return Handled::reply(self.ack(
                txid,
                None,
                None,
                Reply::Throw(KernelError::StaleGeneration),
            ));
        }
        if let Call::History(
            history @ (HistoryCall::Undo
            | HistoryCall::Redo
            | HistoryCall::UndoIfTop { .. }
            | HistoryCall::EditorUndo { .. }
            | HistoryCall::Seal),
        ) = &call
            && (self.held_back(caller.writer)
                || self
                    .waiting
                    .iter()
                    .any(|w| w.caller.writer == caller.writer))
        {
            // Never inside another writer's edit that is still applying: it
            // is not yet a step, and the step below it is not the one meant.
            // The call runs, after this writer's earlier ones, once that edit
            // has ended. The same press again while one waits adds nothing.
            if self
                .waiting
                .iter()
                .rev()
                .find(|w| w.caller.writer == caller.writer)
                .is_some_and(|w| same_press(&w.call, history))
            {
                return Handled::reply(self.ack(txid, None, None, Reply::Bool(false)));
            }
            let ticket = self.next();
            self.waiting.push_back(Waiting {
                ticket,
                caller,
                txid: txid.map(|t| t.txid),
                call: history.clone(),
                since: std::time::Instant::now(),
            });
            return Handled {
                reply: None,
                deferred: Some(ticket),
                resolved: Vec::new(),
            };
        }
        if self.lapsed.contains(&caller.writer) {
            match &call {
                Call::Edit(
                    EditCall::MutateBegin { .. }
                    | EditCall::MutateFinish { .. }
                    | EditCall::MutateAbort { .. },
                ) => {
                    self.lapsed.remove(&caller.writer);
                }
                Call::Transact { .. }
                | Call::TransactWithSelection { .. }
                | Call::DirectWrite { .. } => {
                    return Handled::reply(self.ack(
                        txid,
                        None,
                        None,
                        Reply::Throw(KernelError::Guard(
                            "This edit was ended because Undo waited too long for it; nothing more of it was applied".into(),
                        )),
                    ));
                }
                _ => {}
            }
        }
        let tracks_mutation = !matches!(
            &call,
            Call::Selection(_)
                | Call::Workspace(_)
                | Call::Memory(_)
                | Call::ReconcileMissingDefinitions { .. }
                | Call::FindOriginals
                | Call::History(HistoryCall::Mark | HistoryCall::TurnBefore { .. })
        ) && !call.only_reads();
        let before_revision = self.revision();
        let before_history =
            tracks_mutation.then(|| (self.store.history_mark(), self.store.history().applied()));
        let handled = match call {
            Call::Extension(call) => {
                let reply = self.extension(caller, call);
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::Selection(selection) => {
                let before = match &selection {
                    SelectionCall::FinishGesture { document, before }
                        if *document == self.store.doc_id() =>
                    {
                        Some(before.clone())
                    }
                    SelectionCall::FinishGesture { .. } | SelectionCall::Preview(_) => None,
                    SelectionCall::User(_) => Some(self.store.selection().clone()),
                    _ => None,
                };
                let reply = self.select(selection);
                if caller.origin == Origin::Interface
                    && self.entry.is_none()
                    && !matches!(reply, Reply::Throw(_))
                    && let Some(before) = before
                {
                    self.store
                        .kernel_selection(before, self.store.selection().clone());
                }
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::Restore {
                project,
                label,
                fonts,
                expected_revision,
                expected_document,
            } => {
                let expected = (expected_document, expected_revision);
                let reply = self.replace((project, fonts), &label, expected, caller.origin, false);
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::TakeShared {
                file_project: _,
                project,
                label,
                fonts,
                expected_revision,
                expected_document,
            } => {
                let expected = (expected_document, expected_revision);
                let reply = self.replace((project, fonts), &label, expected, caller.origin, true);
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::TakeBranch {
                file_project: _,
                project,
                fonts,
                crossing,
                merged,
                expected_revision,
                expected_document,
            } => {
                let expected = (expected_document, expected_revision);
                let steps = self.store.steps();
                let mut reply = self.replace((project, fonts), SWITCHED, expected, caller.origin, true);
                if let Reply::Applied { changed, .. } = &mut reply {
                    self.store.cross(steps, crossing);
                    if let Some(Merged { project, fonts, label }) = merged {
                        let expected = (expected_document, self.revision());
                        reply = self.replace((project, fonts), &label, expected, caller.origin, true);
                    } else {
                        *changed = true;
                    }
                }
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::History(h) => self.history(caller, txid, h),
            Call::Edit(e) => Handled::reply(self.edit(caller, txid, e)),
            Call::Gesture(g) => Handled::reply(self.gesture(caller, txid, g)),
            Call::Workspace(w) => Handled::reply(self.workspace_call(txid, w)),
            Call::AdmitMedia(admission) => {
                let reply = if expected_document.is_none() || self.entry.is_some() {
                    Reply::Throw(KernelError::Guard(
                        "Media admission requires its document identity and a closed edit".into(),
                    ))
                } else {
                    match self.store.admit_media(admission, caller.origin) {
                        Ok(commit) => Reply::Applied {
                            revision: self.revision(),
                            changed: commit.is_some(),
                        },
                        Err(error) => Reply::Throw(error.into()),
                    }
                };
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::Memory(call) => {
                let reply = if expected_document.is_none() {
                    Reply::Throw(KernelError::Guard(
                        "Memory metadata requires its document identity".into(),
                    ))
                } else {
                    self.memory(caller, call)
                };
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::Transact {
                label,
                body,
                expected_revision,
            } => Handled::reply(self.transact(caller, txid, label, body, expected_revision)),
            Call::TransactWithSelection {
                label,
                body,
                expected_revision,
                selection,
            } => {
                let before = self.store.selection().clone();
                let ack = self.transact(caller, txid, label, body, expected_revision);
                if matches!(ack.reply, Reply::Applied { .. }) {
                    self.select(selection);
                    if caller.origin == Origin::Interface
                        && self.entry.is_none()
                        && matches!(ack.reply, Reply::Applied { changed: true, .. })
                    {
                        self.store.kernel_document_selection(before);
                    }
                }
                Handled::reply(ack)
            }
            Call::OpenComposition { comp_id, document } => {
                let ack = self.open_composition(caller, txid, comp_id, document);
                Handled::reply(ack)
            }
            // The kernel looks once this returns.
            Call::FindOriginals => {
                let reply = Reply::Applied {
                    revision: self.revision(),
                    changed: false,
                };
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::ReconcileMissingDefinitions {
                effects,
                builtin_effects,
                transitions,
            } => {
                let reply = if self.entry.is_some() {
                    Reply::Applied {
                        revision: self.revision(),
                        changed: false,
                    }
                } else {
                    match self.store.reconcile_missing_definitions(
                        &effects,
                        &builtin_effects,
                        &transitions,
                    ) {
                        Ok(changed) => Reply::Applied {
                            revision: self.revision(),
                            changed,
                        },
                        Err(error) => Reply::Throw(error.into()),
                    }
                };
                Handled::reply(self.ack(txid, None, None, reply))
            }
            Call::DirectWrite { ops } => Handled::reply(self.direct_write(caller, txid, ops)),
            Call::RealmFailed => self.realm_failed(caller, txid),
            Call::ExternalDone {
                ticket,
                ok,
                message,
            } => self.external_done(txid, ticket, ok, message),
            Call::QueryTx { .. } => unreachable!("answered above"),
        };
        if let Some((before_mark, before_cursor)) = before_history
            && (before_revision != self.revision()
                || before_mark != self.store.history_mark()
                || before_cursor != self.store.history().applied())
        {
            if before_mark != self.store.history_mark() {
                if let Some(record) = self.store.history().peek_undo() {
                    // Do not reattribute an existing foreign entry after undo.
                    self.record_writers
                        .entry(record.id)
                        .or_insert(caller.writer);
                }
            }
            self.mutation_serial += 1;
            self.mutations
                .push_back((self.mutation_serial, caller.writer));
            if self.mutations.len() > 4096 {
                self.mutations.pop_front();
            }
        }
        if self.entry.is_none() && !self.pending_squashes.is_empty() {
            let pending = std::mem::take(&mut self.pending_squashes);
            let mut pending: Vec<_> = pending.into_values().collect();
            pending.sort_by_key(|(mark, _)| std::cmp::Reverse(mark.serial));
            for (mark, label) in pending {
                self.squash_turn(&mark, &label);
            }
        }
        let mut handled = handled;
        self.run_waiting(&mut handled);
        self.collect_retired();
        if let (Some(key), Some(ack)) = (txid, &handled.reply) {
            self.remember(key, ack.clone());
        }
        for (_, ack) in &handled.resolved {
            if let Some(key) = ack.txid {
                self.remember(key, ack.clone());
            }
        }
        if let Some(notice) = handled.reply.as_ref().and_then(|a| a.notice.clone()) {
            self.notices.push(notice);
        }
        handled
    }

    /// Whether `writer`'s history calls wait: another writer's structural
    /// edit (an agent's or extension's mutation lease) is applying, and
    /// `writer` is not inside one of its own (an extension's `undoIfTop`
    /// within its own `mutate` goes through, as today).
    fn held_back(&self, writer: Writer) -> bool {
        self.entry.as_ref().is_some_and(|e| {
            let live = |l: &&Lease| l.kind == LeaseKind::Mutation;
            e.leases.iter().filter(live).any(|l| l.owner != writer)
                && !e.leases.iter().filter(live).any(|l| l.owner == writer)
        })
    }

    /// Whether a history command waits for another writer's edit (the
    /// editor says Undo is waiting).
    pub fn history_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Tests and hosts: how long a history call waits before the edit it
    /// waits for is ended ([`UNDO_WAIT_LIMIT`] by default).
    pub fn set_wait_limit(&mut self, limit: std::time::Duration) {
        self.wait_limit = limit;
    }

    /// When the oldest waiting history call has waited its limit: the host
    /// then sends [`HistoryCall::Lapse`].
    pub fn wait_deadline(&self) -> Option<std::time::Instant> {
        let since = self.waiting.iter().map(|w| w.since).min()?;
        Some(since + self.wait_limit)
    }

    /// The oldest waiting call has waited its limit: the edits holding it
    /// back are aborted, newest first. Each is reverted whole or, when its
    /// writes can't be (another writer built on them), kept whole as a step
    /// with a notice; never half. Their writers' later writes are refused.
    fn lapse(&mut self) {
        if self
            .wait_deadline()
            .is_none_or(|at| std::time::Instant::now() < at)
        {
            return;
        }
        let writer = self
            .waiting
            .iter()
            .min_by_key(|w| w.since)
            .expect("waiting")
            .caller
            .writer;
        let leases: Vec<(u64, Writer)> = self
            .entry
            .iter()
            .flat_map(|e| e.leases.iter())
            .filter(|l| l.kind == LeaseKind::Mutation && l.owner != writer)
            .map(|l| (l.id, l.owner))
            .collect();
        for (id, owner) in leases.into_iter().rev() {
            if let Some(notice) = self.cancel_scope(Scope::Lease(id)) {
                self.notices.push(notice);
            }
            self.lapsed.insert(owner);
        }
        // Nothing left to end (only this writer's own order holds the rest):
        // the limit starts again rather than firing on every turn.
        let now = std::time::Instant::now();
        for w in &mut self.waiting {
            w.since = now;
        }
    }

    /// Runs each waiting history call that nothing holds back any more, in
    /// arrival order, as its own call (a writer's calls stay in their
    /// order); their answers resolve the tickets they waited on.
    fn run_waiting(&mut self, handled: &mut Handled) {
        if self.waiting.is_empty() {
            return;
        }
        let mut kept: VecDeque<Waiting> = VecDeque::new();
        for waiting in std::mem::take(&mut self.waiting) {
            let writer = waiting.caller.writer;
            if self.held_back(writer) || kept.iter().any(|k| k.caller.writer == writer) {
                kept.push_back(waiting);
                continue;
            }
            let Waiting {
                ticket,
                caller,
                txid,
                call,
                ..
            } = waiting;
            let mut request = Request::new(caller, call);
            if let Some(txid) = txid {
                request = request.with_txid(txid);
            }
            self.reuse_ticket = Some(ticket);
            let ran = self.handle(request);
            self.reuse_ticket = None;
            handled.resolved.extend(ran.resolved);
            if let Some(ack) = ran.reply {
                handled.resolved.push((ticket, ack));
            }
        }
        // Undo, Redo and Seal never open an edit, so none waits anew while
        // these run.
        debug_assert!(self.waiting.is_empty());
        self.waiting = kept;
    }

    fn squash_turn(&mut self, mark: &ActorHistoryMark, label: &str) -> Option<u64> {
        if mark.document != self.store.doc_id() {
            return None;
        }
        let owned = self
            .record_writers
            .iter()
            .filter_map(|(id, owner)| (*owner == mark.writer).then_some(*id))
            .collect();
        let ids = self.store.squash_segments(&mark.mark, &owned, label)?;
        for id in &ids {
            self.record_writers.insert(*id, mark.writer);
        }
        ids.last().copied()
    }

    fn memory(&mut self, caller: Caller, call: crate::MemoryCall) -> Reply {
        use crate::MemoryCall;
        let Some(root) = self.store.root() else {
            return Reply::Throw(TransactionError::NoDocument.into());
        };
        if matches!(call, MemoryCall::Clear | MemoryCall::RestoreCleared) {
            return self.clear_notes(caller, matches!(call, MemoryCall::Clear));
        }
        let fields = crate::memory_metadata::fields(root);
        let planned: Result<(Value, Option<Value>), String> = (|| match call {
            MemoryCall::Mutate {
                expected,
                operation,
                now,
                id,
            } => {
                if root.get("memory").map(Node::to_value) != expected {
                    return Err("Project notes changed; read them again before editing".into());
                }
                let author = if caller.origin == Origin::Interface {
                    "user"
                } else {
                    "agent"
                };
                pm_model::memory::apply(
                    &fields,
                    &operation,
                    &pm_model::memory::Context { now, id, author },
                )
                .map_err(str::to_owned)
            }
            MemoryCall::SetEnabled { expected, enabled } => {
                if caller.origin != Origin::Interface {
                    return Err("Only the user can change project memory access".into());
                }
                if root.get("memoryEnabled").map(Node::to_value) != expected {
                    return Err("Project memory access changed; read it again".into());
                }
                let mut next = fields;
                if enabled {
                    next.as_object_mut().unwrap().remove("memoryEnabled");
                } else {
                    next.as_object_mut()
                        .unwrap()
                        .insert("memoryEnabled", Value::Bool(false));
                }
                Ok((next, None))
            }
            MemoryCall::Clear | MemoryCall::RestoreCleared => unreachable!("handled above"),
        })();
        match planned {
            Err(message) => Reply::Throw(KernelError::Guard(message)),
            Ok((next, entry)) => {
                let total = next
                    .get("memory")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                match self.store.publish_memory(next) {
                    Ok(()) => Reply::Memory {
                        entry,
                        total,
                        sequence: self.store.metadata_revision(),
                    },
                    Err(error) => Reply::Throw(error.into()),
                }
            }
        }
    }

    /// Deletes the project's notes, or puts back the ones just deleted. Not an
    /// Undo step: the file keeps those, and the text would stay in it.
    fn clear_notes(&mut self, caller: Caller, clear: bool) -> Reply {
        use crate::memory_metadata::{fields, has_notes, without_notes};
        let refuse = |why: &str| Reply::Throw(KernelError::Guard(why.into()));
        if caller.origin != Origin::Interface {
            return refuse("Only the user can delete project notes");
        }
        let document = self.store.doc_id();
        let Some(root) = self.store.root() else {
            return Reply::Throw(TransactionError::NoDocument.into());
        };
        let (present, current) = (has_notes(root), fields(root));
        let next = if clear {
            if !present {
                return refuse("This project has no notes");
            }
            without_notes(&current)
        } else {
            match &self.cleared_notes {
                Some((from, notes)) if *from == document && !present => notes.clone(),
                _ => return refuse("There are no deleted notes to put back"),
            }
        };
        if let Err(error) = self.store.publish_memory(next) {
            return Reply::Throw(error.into());
        }
        self.cleared_notes = clear.then_some((document, current));
        // Unlike a kept note, this has to reach the file: the project is edited.
        self.store.note_outside_write();
        Reply::Memory {
            entry: None,
            total: 0,
            sequence: self.store.metadata_revision(),
        }
    }

    fn select(&mut self, call: SelectionCall) -> Reply {
        let missing = match &call {
            SelectionCall::Layers { ids, .. } => {
                ids.iter().any(|id| !self.store.has_open_layer(id))
            }
            SelectionCall::ToggleLayer(id) => !self.store.has_open_layer(id),
            _ => false,
        };
        if missing {
            return Reply::Throw(KernelError::Guard(
                "Select existing layer IDs; no selection was changed".into(),
            ));
        }
        match call {
            SelectionCall::Layers { ids, add } => self.store.select_layers(ids, add),
            SelectionCall::ToggleLayer(id) => self.store.toggle_layer(&id),
            SelectionCall::Keys(ids) => self.store.select_keys(ids),
            SelectionCall::LayerKeys(pairs) => self.store.select_layer_keys(pairs),
            SelectionCall::Channel(channel) => self.store.set_selected_channel(channel),
            SelectionCall::Clear => self.store.clear_selection(),
            SelectionCall::Batch(calls) | SelectionCall::Preview(calls) => {
                let before = self.store.selection().clone();
                for call in calls {
                    let reply = self.select(call);
                    if matches!(reply, Reply::Throw(_)) {
                        self.store.set_selection(before);
                        return reply;
                    }
                }
            }
            SelectionCall::User(call) => return self.select(*call),
            SelectionCall::FinishGesture { .. } => {}
        }
        Reply::Selection(self.store.selection().clone())
    }

    pub(crate) fn collect_retired(&mut self) {
        for retired in self.store.take_retired() {
            self.outbox.push(RealmMessage::Cleanup {
                writer: Writer {
                    realm: retired.realm,
                    generation: retired.generation,
                },
                handle: retired.handle,
            });
        }
    }

    /// The kernel adds storage notices after transaction planning. Lost-ack
    /// queries and retries must retain that final outcome as well.
    pub(crate) fn retain_final_acks(&mut self, handled: &Handled) {
        for ack in handled
            .reply
            .iter()
            .chain(handled.resolved.iter().map(|(_, ack)| ack))
        {
            if let Some(key) = ack.txid
                && let Some(retained) = self.acks.get_mut(&key)
            {
                *retained = ack.clone();
            }
        }
    }

    fn remember(&mut self, key: TxId, ack: Ack) {
        if self.acks.insert(key, ack).is_none() {
            self.ack_order.push_back(key);
            while self.ack_order.len() > MAX_ACKS {
                if let Some(old) = self.ack_order.pop_front() {
                    self.acks.remove(&old);
                }
            }
        }
    }

    fn ack(
        &self,
        txid: Option<TxId>,
        folded: Option<u64>,
        notice: Option<Notice>,
        reply: Reply,
    ) -> Ack {
        Ack {
            txid,
            revision: self.revision(),
            folded,
            notice,
            reply,
        }
    }


    /// Applies one short write: folds into the open entry, or records it as
    /// its own step. Returns `(changed, folded)`.
    fn write(
        &mut self,
        writer: Writer,
        origin: Origin,
        label: &str,
        body: &WriteBody,
        record: bool,
    ) -> Result<(bool, Option<u64>), TransactionError> {
        let entry_id = self.entry.as_ref().map(|e| e.id);
        let before = self.store.current().clone();
        let before_selection = self.store.selection().clone();
        crate::fault_injection::hit(crate::fault_injection::Stage::BeforeApply);
        let applied = self.store.kernel_apply(
            body,
            origin,
            ChangeCause::Write {
                label: label.to_owned(),
                origin,
                entry: entry_id,
            },
        )?;
        let Some(applied) = applied else {
            return Ok((false, entry_id));
        };
        crate::fault_injection::hit(crate::fault_injection::Stage::AfterApply);
        if self.entry.is_some() {
            self.fold(writer, origin, label, applied, false);
            return Ok((true, entry_id));
        }
        if record && !(self.follows && !self.store.kernel_follows_a_step()) {
            self.store.kernel_record(
                label.to_owned(),
                origin,
                applied.forward,
                applied.inverse,
                &before,
                applied.scopes,
            );
            if origin == Origin::Interface {
                self.store.kernel_document_selection(before_selection);
            }
            if self.follows {
                self.join_follow_up();
            }
            crate::fault_injection::hit(crate::fault_injection::Stage::AfterRecord);
        } else {
            self.store.kernel_outside_write();
        }
        Ok((true, None))
    }

    /// The follow-up just recorded becomes part of the step it follows,
    /// which stays its writer's.
    fn join_follow_up(&mut self) {
        if let Some((old, new)) = self.store.kernel_join_follow_up()
            && let Some(owner) = self.record_writers.remove(&old)
        {
            self.record_writers.insert(new, owner);
        }
    }

    fn fold(
        &mut self,
        writer: Writer,
        origin: Origin,
        label: &str,
        applied: Applied,
        navigation: bool,
    ) -> usize {
        let root = self.store.current().root().cloned();
        let probes = probes(root.as_ref(), &applied.forward, &applied.scopes);
        let entry = self.entry.as_mut().expect("open entry");
        entry.ops.push(EntryOp {
            after_root: root,
            writer,
            label: label.to_owned(),
            origin,
            navigation,
            forward: applied.forward,
            inverse: applied.inverse,
            scopes: applied.scopes,
            probes,
        });
        entry.ops.len() - 1
    }

    fn open(&mut self, owner: Writer, label: &str, origin: Origin, scoped: bool) -> u64 {
        let id = self.next();
        self.entry = Some(OpenEntry {
            id,
            label: label.to_owned(),
            origin,
            owner,
            holders: vec![owner],
            scoped,
            before: self.store.current().clone(),
            before_selection: self.store.selection().clone(),
            base_token: self.store.kernel_state_token(),
            ops: Vec::new(),
            leases: Vec::new(),
            rebased: false,
            follows: self.follows,
        });
        id
    }

    /// Records an entry's operations as one step (if they changed
    /// anything overall). Returns whether a record was pushed.
    fn record_ops(
        &mut self,
        label: String,
        origin: Origin,
        before: &Document,
        ops: Vec<EntryOp>,
        rebased: bool,
    ) -> bool {
        let preserved = self.store.root().and_then(|current| {
            crate::memory_metadata::preserve(before, current).expect("valid owned metadata")
        });
        let before = preserved.as_ref().unwrap_or(before);
        if rebased {
            let after = self.store.current();
            let forward = pm_model::ops::diff_node_ops(before.root(), after.root());
            let inverse = pm_model::ops::diff_node_ops(after.root(), before.root());
            if forward.is_empty() {
                return false;
            }
            let scopes = forward
                .iter()
                .chain(&inverse)
                .map(|o| o.path().to_vec())
                .collect();
            self.store
                .kernel_record(label, origin, forward, inverse, before, scopes);
            return true;
        }
        if ops.is_empty() {
            return false;
        }
        let scopes: Vec<Vec<PathPart>> = ops.iter().flat_map(|o| o.scopes.clone()).collect();
        if !crate::document::scopes_changed(
            before.root(),
            self.store.current().root(),
            scopes.clone(),
        ) {
            return false; // net unchanged: today's commit compares snapshots
        }
        let forward: Vec<Op> = ops.iter().flat_map(|o| o.forward.iter().cloned()).collect();
        let inverse: Vec<Op> = ops
            .iter()
            .rev()
            .flat_map(|o| o.inverse.iter().cloned())
            .collect();
        self.store
            .kernel_record(label, origin, forward, inverse, before, scopes);
        true
    }

    /// Closes the open entry as one step. `true` when a record was pushed.
    fn close_entry(&mut self, label: Option<String>) -> bool {
        let Some(entry) = self.entry.take() else {
            return false;
        };
        let has_navigation = entry.ops.iter().any(|op| op.navigation);
        let label = label.unwrap_or(entry.label);
        // Only the follow-up's own writes join: an edit someone else made
        // meanwhile keeps a step.
        let follows = entry.follows && entry.ops.iter().all(|op| op.writer == entry.owner);
        if follows && !self.store.kernel_follows_a_step() {
            if !entry.ops.is_empty() {
                self.store.kernel_outside_write();
            }
            return false;
        }
        let recorded =
            self.record_ops(label, entry.origin, &entry.before, entry.ops, entry.rebased);
        if recorded && entry.origin == Origin::Interface {
            self.store.kernel_document_selection(entry.before_selection);
        }
        if recorded && follows {
            self.join_follow_up();
        }
        if !recorded
            && !has_navigation
            && crate::memory_metadata::same_composition(
                entry.before.root(),
                self.store.root(),
                same_node,
            )
        {
            self.store.kernel_restore_state_token(entry.base_token);
        }
        recorded
    }

    /// Reverts `owner`'s operations at `ops[start..]` if every inverse still
    /// validates. `Ok(n)`: n writes reverted (and removed from the entry);
    /// `Err(reason)`: conflict, nothing changed.
    fn revert_owner(&mut self, owner: Writer, start: usize, label: &str) -> Result<usize, String> {
        let entry = self.entry.as_ref().expect("open entry");
        let owned: Vec<usize> = (start..entry.ops.len())
            .filter(|&i| entry.ops[i].writer == owner && !entry.ops[i].navigation)
            .collect();
        if owned.is_empty() {
            return Ok(0);
        }
        let revision = self.revision() + 1;
        let mut root = self.store.current().root().cloned();
        let mut ops = Vec::new();
        for &i in owned.iter().rev() {
            let op = &entry.ops[i];
            let mapped: Result<Vec<_>, _> = op
                .probes
                .iter()
                .map(|p| rebase_probe(op.after_root.as_ref(), root.as_ref(), p))
                .collect();
            if !mapped?.iter().all(|p| probe_holds(root.as_ref(), p)) {
                return Err("another writer changed what this edit changed".into());
            }
            // Rebase each inverse against the tree at this operation's
            // after-image. Update the source in parallel for multi-op batches.
            let mut source = op.after_root.clone();
            for inv in &op.inverse {
                let mapped = rebase_op(source.as_ref(), root.as_ref(), inv)?;
                source = crate::document::apply_one(source, inv, revision)
                    .map_err(|e| e.to_string())?
                    .0;
                root = crate::document::apply_one(root, &mapped, revision)
                    .map_err(|e| e.to_string())?
                    .0;
                ops.push(mapped);
            }
        }
        let document = Document::from_root(root, revision);
        crate::document::validate(&document, &ops).map_err(|e| e.to_string())?;
        self.store.kernel_publish(
            document,
            ops,
            ChangeCause::Revert {
                label: label.to_owned(),
            },
        );
        let entry = self.entry.as_mut().expect("open entry");
        entry.rebased = true;
        let n = owned.len();
        for &i in owned.iter().rev() {
            entry.ops.remove(i);
        }
        Ok(n)
    }

    /// The selective cancel of a lease (or, `lease == None`, of the entry
    /// owner for `history.do`'s throw path). Closes the lease and lowers the
    /// depth; when the entry closes, folded foreign writes become their own
    /// entry. Returns the notice, if any.
    fn cancel_scope(&mut self, scope: Scope) -> Option<Notice> {
        let entry = self.entry.as_ref()?;
        let (owner, start, label, selection, lease) = match scope {
            Scope::Lease(id) => {
                let l = entry.leases.iter().find(|l| l.id == id)?;
                (
                    l.owner,
                    l.start,
                    l.label.clone(),
                    Some(l.selection.clone()),
                    Some(id),
                )
            }
            Scope::Writer(writer) => (writer, 0, entry.label.clone(), None, None),
        };
        let outcome = self.revert_owner(owner, start, &label);
        let entry = self.entry.as_mut().expect("open entry");
        match lease {
            Some(id) => {
                entry.leases.retain(|l| l.id != id);
                entry.release(owner);
            }
            None => {
                // `rollback` resets the depth, as today.
                entry.holders.clear();
                entry.leases.clear();
            }
        }
        let closing = entry.holders.is_empty();
        match outcome {
            Err(reason) => {
                if closing {
                    let entry = self.entry.take().expect("open entry");
                    let label = entry.label.clone();
                    self.record_ops(
                        label.clone(),
                        entry.origin,
                        &entry.before,
                        entry.ops,
                        entry.rebased,
                    );
                    return Some(Notice::CommitWithNotice { label, reason });
                }
                Some(Notice::CommitWithNotice { label, reason })
            }
            Ok(_) => {
                if let Some(selection) = selection {
                    self.store.set_selection(selection);
                }
                if !closing {
                    return None;
                }
                let entry = self.entry.take().expect("open entry");
                let has_navigation = entry.ops.iter().any(|op| op.navigation);
                let kept: Vec<EntryOp> = entry.ops.into_iter().filter(|o| !o.navigation).collect();
                let writes = kept.len();
                if writes == 0 {
                    if !has_navigation
                        && crate::memory_metadata::same_composition(
                            entry.before.root(),
                            self.store.root(),
                            same_node,
                        )
                    {
                        self.store.kernel_restore_state_token(entry.base_token);
                    }
                    return None;
                }
                let split_label = kept
                    .iter()
                    .find(|o| o.writer != owner)
                    .map_or_else(|| entry.label.clone(), |o| o.label.clone());
                let recorded = self.record_ops(
                    split_label.clone(),
                    kept[0].origin,
                    &entry.before,
                    kept,
                    entry.rebased,
                );
                recorded.then_some(Notice::ForeignSplit {
                    label: split_label,
                    writes,
                })
            }
        }
    }


    fn history(&mut self, caller: Caller, txid: Option<TxId>, call: HistoryCall) -> Handled {
        let writer = caller.writer;
        let reply = match call {
            HistoryCall::Selection { before, after } => Reply::Entry(
                if caller.origin == Origin::Interface && self.entry.is_none() {
                    self.store.kernel_selection(before, after)
                } else {
                    None
                },
            ),
            HistoryCall::AgentTurn { active } => {
                if active {
                    self.turn_writers.insert(writer);
                }
                Reply::Unit
            }
            HistoryCall::Mark => Reply::Mark(ActorHistoryMark {
                document: self.store.doc_id(),
                writer,
                serial: self.mutation_serial,
                mark: self.store.history_mark(),
            }),
            HistoryCall::Squash {
                mark,
                label,
                expected_revision,
            } => {
                let valid = self.entry.is_none()
                    && self.revision() == expected_revision
                    && mark.document == self.store.doc_id()
                    && mark.writer == writer
                    && mark.serial <= self.mutation_serial
                    && self
                        .mutations
                        .front()
                        .is_none_or(|(serial, _)| mark.serial + 1 >= *serial)
                    && self
                        .mutations
                        .iter()
                        .all(|(serial, actor)| *serial <= mark.serial || *actor == writer);
                Reply::Entry(if valid {
                    self.store.squash_since(&mark.mark, &label)
                } else {
                    None
                })
            }
            HistoryCall::UndoWriter {
                writer: target,
                keep_mine,
                label,
            } => self.undo_writers(caller, &[target], keep_mine, &label, None),
            HistoryCall::UndoWriters {
                writers,
                keep_mine,
                label,
            } => self.undo_writers(caller, &writers, keep_mine, &label, None),
            HistoryCall::UndoSince { mark, label } => {
                if mark.document == self.store.doc_id() && mark.writer == writer {
                    self.undo_writers(caller, &[writer], true, &label, Some(&mark.mark))
                } else {
                    Reply::Throw(KernelError::Guard("That history position is gone".into()))
                }
            }
            HistoryCall::TurnBefore { writers } => self.turn_before(&writers),
            HistoryCall::Selected => Reply::Selection(self.store.selection().clone()),
            HistoryCall::TurnHolds { writers } => {
                let history = self.store.history();
                let applied = &history.records()[..history.applied()];
                Reply::Bool(applied.iter().any(|r| self.wrote(r, &writers)))
            }
            HistoryCall::SquashSegments {
                mark,
                label,
                expected_revision,
            } => {
                let valid = self.revision() == expected_revision
                    && mark.document == self.store.doc_id()
                    && mark.writer == writer;
                let entry = if !valid {
                    None
                } else if self.entry.is_some() {
                    // Do not close, fold into or wait on the person's drag.
                    // The actor finalizes it after commit/cancel in handle().
                    self.pending_squashes.insert(writer, (mark, label));
                    None
                } else {
                    self.squash_turn(&mark, &label)
                };
                Reply::Entry(entry)
            }
            HistoryCall::Do { label, body } => {
                match self.write(writer, caller.origin, &label, &body, true) {
                    Ok((changed, folded)) => {
                        return Handled::reply(self.ack(
                            txid,
                            folded,
                            None,
                            Reply::Applied {
                                revision: self.revision(),
                                changed,
                            },
                        ));
                    }
                    Err(e) => Reply::Throw(e.into()),
                }
            }
            HistoryCall::Begin { label } => match &mut self.entry {
                Some(entry) => {
                    entry.holders.push(writer);
                    let before = (!entry.scoped).then(|| Snapshot {
                        doc_id: self.store.doc_id(),
                        revision: entry.before.revision(),
                        document: entry.before.clone(),
                    });
                    Reply::Before(before)
                }
                None => {
                    self.open(writer, &label, caller.origin, false);
                    Reply::Before(Some(self.store.snapshot()))
                }
            },
            HistoryCall::Commit { label } => Reply::Bool(self.commit(writer, label)),
            HistoryCall::Cancel => {
                // Keeps the edits; drops the entry (no rollback).
                self.entry = None;
                Reply::Unit
            }
            HistoryCall::Seal => Reply::Bool(self.close_entry(None)),
            HistoryCall::Rollback => {
                let notice = self.cancel_scope(Scope::Writer(writer));
                self.entry = None;
                return Handled::reply(self.ack(txid, None, notice, Reply::Bool(true)));
            }
            HistoryCall::External {
                label,
                handle,
                bytes,
                cleanup,
            } => {
                let external = ExternalRef {
                    realm: writer.realm,
                    generation: writer.generation,
                    handle,
                    cleanup,
                };
                let label = if label.is_empty() {
                    "Interface change".to_owned()
                } else {
                    label
                };
                Reply::Entry(Some(self.store.kernel_push_external(
                    label,
                    caller.origin,
                    external,
                    bytes,
                )))
            }
            HistoryCall::Undo => return self.step(caller, txid, Direction::Undo),
            HistoryCall::EditorUndo { seal_left_open } => {
                if seal_left_open {
                    self.close_entry(None);
                }
                return self.history(caller, txid, HistoryCall::Undo);
            }
            HistoryCall::Lapse => {
                self.lapse();
                Reply::Unit
            }
            HistoryCall::Redo => return self.step(caller, txid, Direction::Redo),
            HistoryCall::UndoIfTop { entry } => {
                if self.store.history().peek_undo().map(|r| r.id)
                    != Some(self.store.history().current_id(entry))
                {
                    Reply::Bool(false)
                } else {
                    return self.step(caller, txid, Direction::Undo);
                }
            }
            HistoryCall::Clear => {
                self.store.kernel_clear();
                Reply::Unit
            }
        };
        Handled::reply(self.ack(txid, None, None, reply))
    }

    /// `record` is a document step one of `writers` made.
    fn wrote(&self, record: &crate::history::HistoryRecord, writers: &[Writer]) -> bool {
        record.is_document()
            && self
                .record_writers
                .get(&record.id)
                .is_some_and(|w| writers.contains(w))
    }

    /// [`HistoryCall::TurnBefore`]: the applied records from the oldest one
    /// `targets` wrote are undone on a copy of the document, newest first;
    /// with the ids of the layers `targets`' own records added, removed or
    /// changed (`layers`).
    fn turn_before(&self, targets: &[Writer]) -> Reply {
        let history = self.store.history();
        let records = &history.records()[..history.applied()];
        let owned = |r: &crate::history::HistoryRecord| self.wrote(r, targets);
        let Some(first) = records.iter().position(owned) else {
            return Reply::Workspace(Value::Null);
        };
        let mut before = self.store.current().root().cloned();
        let mut touched = BTreeSet::new();
        for (step, record) in records[first..].iter().rev().enumerate() {
            // Each record is undone as its own revision: the layers it
            // changed are the ones that revision stamps.
            let revision = self.revision() + 1 + step as u64;
            let after = owned(record).then(|| before.clone());
            for op in record.inverse.iter() {
                match crate::document::apply_one(before, &op, revision) {
                    Ok((node, _)) => before = node,
                    Err(e) => return Reply::Throw(KernelError::Guard(e.to_string())),
                }
            }
            if let Some(after) = after {
                let was: Vec<(&str, &Node)> = layers_by_id(before.as_ref());
                let ids: HashSet<&str> = was.iter().map(|(id, _)| *id).collect();
                touched.extend(was.iter().filter(|(_, l)| l.rev() == revision).map(|(id, _)| id.to_string()));
                touched.extend(
                    layers_by_id(after.as_ref())
                        .into_iter()
                        .filter(|(id, _)| !ids.contains(id))
                        .map(|(id, _)| id.to_owned()),
                );
            }
        }
        Reply::Workspace(Value::Object(
            [
                ("before".into(), before.map_or(Value::Null, |n| n.to_value())),
                (
                    "layers".into(),
                    Value::Array(touched.into_iter().map(|id| Value::String(id.into())).collect::<Vec<_>>().into()),
                ),
            ]
            .into_iter()
            .collect(),
        ))
    }

    fn undo_writers(
        &mut self,
        caller: Caller,
        targets: &[Writer],
        keep_mine: bool,
        label: &str,
        since: Option<&crate::HistoryMark>,
    ) -> Reply {
        if self.entry.is_some() {
            return Reply::Throw(KernelError::Guard(
                "Finish the active edit before Undo Agent Turn".into(),
            ));
        }
        let history = self.store.history();
        let Some(from) = since.map_or(Some(0), |mark| history.position(mark)) else {
            return Reply::Throw(KernelError::Guard("That history position is gone".into()));
        };
        let records = history.records()[..history.applied()].to_vec();
        let records = records.get(from..).unwrap_or_default();
        let revision = self.revision() + 1;
        let mut historical = self.store.current().root().cloned();
        let mut current = historical.clone();
        let mut inverse = Vec::new();
        let mut conflicts = 0;
        let mut blocked: Vec<Op> = Vec::new();
        let outcome: Result<(), String> = (|| {
            for record in records.iter().rev() {
                let after = historical.clone();
                // Reconstruct after-images from the linear history even when
                // the target turn has user entries between its segments.
                for op in record.inverse.iter() {
                    historical = crate::document::apply_one(historical, &op, revision)
                        .map_err(|e| e.to_string())?
                        .0;
                }
                if !self
                    .record_writers
                    .get(&record.id)
                    .is_some_and(|writer| targets.contains(writer))
                {
                    continue;
                }
                let forward = record.forward.to_vec();
                let guards = probes(after.as_ref(), &forward, &[]);
                let mapped = guards
                    .iter()
                    .map(|p| rebase_probe(after.as_ref(), current.as_ref(), p))
                    .collect::<Result<Vec<_>, _>>()?;
                let allowed: Vec<_> = forward
                    .iter()
                    .zip(&mapped)
                    .map(|(op, probe)| {
                        probe_holds(current.as_ref(), probe)
                            && !blocked.iter().any(|bad| undo_atoms_overlap(op, bad))
                    })
                    .collect();
                for (op, allowed) in forward.iter().zip(&allowed) {
                    if !allowed {
                        conflicts += 1;
                        blocked.push(op.clone());
                    }
                }
                let mut source = after;
                for op in record.inverse.iter() {
                    let relevant: Vec<_> = forward
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| undo_atoms_overlap(f, &op))
                        .map(|(i, _)| i)
                        .collect();
                    let apply = !relevant.is_empty() && relevant.iter().all(|i| allowed[*i]);
                    let rebased = if apply {
                        Some(rebase_op(source.as_ref(), current.as_ref(), &op)?)
                    } else {
                        None
                    };
                    source = crate::document::apply_one(source, &op, revision)
                        .map_err(|e| e.to_string())?
                        .0;
                    if let Some(mapped) = rebased {
                        current = crate::document::apply_one(current, &mapped, revision)
                            .map_err(|e| e.to_string())?
                            .0;
                        inverse.push(mapped);
                    }
                }
            }
            let document = Document::from_root(current.clone(), revision);
            crate::document::validate(&document, &inverse).map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(error) = outcome {
            return Reply::Throw(KernelError::Guard(error));
        }
        if conflicts > 0 && !keep_mine {
            return Reply::Workspace(Value::Object(
                [
                    ("status".into(), Value::from("confirmation_required")),
                    ("conflicts".into(), Value::Number(conflicts as f64)),
                    ("confirm".into(), Value::from("Keep Mine and Undo Rest")),
                ]
                .into_iter()
                .collect(),
            ));
        }
        match self.write(
            caller.writer,
            Origin::Interface,
            label,
            &WriteBody::Ops(inverse),
            true,
        ) {
            Ok((changed, _)) => {
                if let Some(mark) = since
                    && changed
                {
                    self.settle_rollback(targets, &records, mark, conflicts > 0);
                }
                let undone: HashSet<u64> = records.iter().map(|r| r.id).collect();
                self.record_writers
                    .retain(|id, owner| !(targets.contains(owner) && undone.contains(id)));
                if since.is_some() && conflicts > 0 {
                    // The person changed some of it since, and theirs stays.
                    return Reply::Workspace(Value::Object(
                        [
                            ("status".into(), Value::from("partly_undone")),
                            ("conflicts".into(), Value::Number(conflicts as f64)),
                        ]
                        .into_iter()
                        .collect(),
                    ));
                }
                Reply::Applied {
                    revision: self.revision(),
                    changed,
                }
            }
            Err(error) => Reply::Throw(error.into()),
        }
    }

    /// After a rollback from `mark` was recorded over `records`: what it took
    /// back must not come back, neither with the person's Undo nor with an
    /// Undo of the agent's turn. Edits one other person made meanwhile become
    /// their one step, without the edits rolled back around them; otherwise
    /// the rollback stays a step of its own that belongs to nobody.
    fn settle_rollback(
        &mut self,
        targets: &[Writer],
        records: &[crate::history::HistoryRecord],
        mark: &crate::HistoryMark,
        partly: bool,
    ) {
        let theirs: Vec<_> = records
            .iter()
            .filter(|r| {
                self.record_writers
                    .get(&r.id)
                    .is_none_or(|owner| !targets.contains(owner))
            })
            .collect();
        let owner = theirs
            .first()
            .and_then(|r| self.record_writers.get(&r.id).copied());
        let one = owner.filter(|w| {
            !partly && theirs.iter().all(|r| self.record_writers.get(&r.id) == Some(w))
        });
        if let (Some(owner), Some(last)) = (one, theirs.last())
            && let Some(id) =
                self.store
                    .squash_since_as(mark, &last.label.to_string(), Some(last.origin))
        {
            self.record_writers.insert(id, owner);
        } else if let Some(record) = self.store.history().peek_undo() {
            self.record_writers.insert(record.id, ROLLED_BACK);
        }
    }

    /// `history.commit`: `false` unless the outermost commit recorded a step.
    fn commit(&mut self, writer: Writer, label: Option<String>) -> bool {
        let Some(entry) = &mut self.entry else {
            return false;
        };
        entry.release(writer);
        if !entry.holders.is_empty() {
            return false;
        }
        self.close_entry(label)
    }

    /// How many records the next Undo or Redo by `caller` takes: the run of
    /// one agent turn's steps next to the cursor, whole (PM-718). An agent's
    /// in-progress turn is many steps until its end squashes them into one;
    /// the person's Undo takes back what the turn did so far, never one tool
    /// call of it, and never steps around it. The turn's own Undo stays one
    /// step at a time.
    fn turn_run(&self, caller: Writer, direction: Direction) -> usize {
        let history = self.store.history();
        let records = history.records();
        let at = history.applied();
        let owner = |i: usize| {
            let record = &records[i];
            self.record_writers
                .get(&record.id)
                .filter(|w| **w != caller && self.turn_writers.contains(w) && record.is_document())
                .copied()
        };
        let (first, rest): (Option<usize>, Box<dyn Iterator<Item = usize>>) = match direction {
            Direction::Undo => (at.checked_sub(1), Box::new((0..at.saturating_sub(1)).rev())),
            Direction::Redo => (
                (at < records.len()).then_some(at),
                Box::new(at + 1..records.len()),
            ),
        };
        let Some(writer) = first.and_then(owner) else {
            return 1;
        };
        1 + rest.take_while(|&i| owner(i) == Some(writer)).count()
    }

    fn step(&mut self, caller: Caller, txid: Option<TxId>, direction: Direction) -> Handled {
        for _ in 1..self.turn_run(caller.writer, direction) {
            let earlier = match direction {
                Direction::Undo => self.store.kernel_undo(),
                Direction::Redo => self.store.kernel_redo(),
            };
            if let (
                Ok(Step::Document {
                    ops,
                    reverse,
                    label,
                }),
                true,
            ) = (earlier, self.entry.is_some())
            {
                let applied = Applied {
                    scopes: ops.iter().map(|o| o.path().to_vec()).collect(),
                    forward: ops.to_vec(),
                    inverse: reverse.to_vec(),
                };
                self.fold(caller.writer, caller.origin, &label, applied, true);
            }
        }
        let result = match direction {
            Direction::Undo => self.store.kernel_undo(),
            Direction::Redo => self.store.kernel_redo(),
        };
        match result {
            Err(TransactionError::NothingToUndo | TransactionError::NothingToRedo) => {
                Handled::reply(self.ack(txid, None, None, Reply::Bool(false)))
            }
            Err(e) => Handled::reply(self.ack(txid, None, None, Reply::Throw(e.into()))),
            Ok(Step::Selection) => Handled::reply(self.ack(txid, None, None, Reply::Bool(true))),
            Ok(Step::Document {
                ops,
                reverse,
                label,
            }) => {
                let folded = self.entry.as_ref().map(|e| e.id);
                if folded.is_some() {
                    // Today's pending snapshot diff includes the undo.
                    let applied = Applied {
                        scopes: ops.iter().map(|o| o.path().to_vec()).collect(),
                        forward: ops.to_vec(),
                        inverse: reverse.to_vec(),
                    };
                    self.fold(caller.writer, caller.origin, &label, applied, true);
                }
                Handled::reply(self.ack(txid, folded, None, Reply::Bool(true)))
            }
            Ok(Step::External { external, label }) => {
                let owner = Writer {
                    realm: external.realm,
                    generation: external.generation,
                };
                if self.dead.contains(&owner) {
                    // Barrier: the closure is gone; the cursor stays.
                    self.store.kernel_unstep(direction == Direction::Undo);
                    return Handled::reply(self.ack(
                        txid,
                        None,
                        Some(Notice::Barrier { label }),
                        Reply::Bool(false),
                    ));
                }
                let ticket = self.reuse_ticket.take().unwrap_or_else(|| self.next());
                let continuation = Continuation {
                    ticket,
                    handle: external.handle,
                    direction,
                };
                let inline = caller.writer == owner;
                self.tickets.insert(
                    ticket,
                    Ticket {
                        external,
                        label,
                        inline,
                        txid,
                    },
                );
                if inline {
                    // The realm is blocked in its own synchronous undo: run
                    // the handle inline, then report (continuation).
                    return Handled::reply(self.ack(
                        txid,
                        None,
                        None,
                        Reply::Continuation(continuation),
                    ));
                }
                self.outbox.push(RealmMessage::RunExternal {
                    writer: owner,
                    continuation,
                });
                Handled {
                    reply: None,
                    deferred: Some(ticket),
                    resolved: Vec::new(),
                }
            }
        }
    }

    fn external_done(
        &mut self,
        txid: Option<TxId>,
        ticket: u64,
        ok: bool,
        message: Option<String>,
    ) -> Handled {
        let Some(t) = self.tickets.remove(&ticket) else {
            return Handled::reply(self.ack(
                txid,
                None,
                None,
                Reply::Throw(KernelError::UnknownTicket),
            ));
        };
        // The cursor already moved (as `idx--` ran before `entry.undo()`).
        let result = if ok {
            Reply::Bool(true)
        } else {
            Reply::Throw(KernelError::ExternalFailed(
                message.unwrap_or_else(|| format!("Undo of “{}” failed", t.label)),
            ))
        };
        if t.inline {
            return Handled::reply(self.ack(txid, None, None, result));
        }
        let resolved = self.ack(t.txid, None, None, result);
        Handled {
            reply: Some(self.ack(txid, None, None, Reply::Unit)),
            deferred: None,
            resolved: vec![(ticket, resolved)],
        }
    }


    fn edit_ok(&self, txid: Option<TxId>, folded: Option<u64>, message: &str) -> Ack {
        self.ack(
            txid,
            folded,
            None,
            Reply::Edit(EditResult {
                ok: true,
                message: Some(message.to_owned()),
                revision: self.revision(),
            }),
        )
    }

    fn edit_fail(&self, txid: Option<TxId>, message: impl Into<String>) -> Ack {
        self.ack(
            txid,
            None,
            None,
            Reply::Edit(EditResult {
                ok: false,
                message: Some(message.into()),
                revision: self.revision(),
            }),
        )
    }

    fn live_lease(&self) -> Option<&Lease> {
        self.entry
            .as_ref()?
            .leases
            .iter()
            .rev()
            .find(|l| l.kind == LeaseKind::Edit)
    }

    fn open_lease(&mut self, caller: Caller, kind: LeaseKind, label: &str) -> u64 {
        match &mut self.entry {
            Some(entry) => entry.holders.push(caller.writer),
            None => {
                // A realm's `history.begin` inside its own structural edit
                // still reads the before snapshot.
                let scoped = kind != LeaseKind::Mutation;
                self.open(caller.writer, label, caller.origin, scoped);
            }
        }
        let id = self.next();
        let selection = self.store.selection().clone();
        let entry = self.entry.as_mut().expect("open");
        entry.leases.push(Lease {
            id,
            kind,
            owner: caller.writer,
            label: label.to_owned(),
            origin: caller.origin,
            start: entry.ops.len(),
            selection,
            last_step: None,
            touched: std::time::Instant::now(),
        });
        id
    }

    /// Ends a lease successfully; closes the entry at depth 0. `true` when a
    /// record was pushed.
    fn end_lease(&mut self, id: u64, label: Option<String>) -> bool {
        let Some(entry) = &mut self.entry else {
            return false;
        };
        let owner = entry.leases.iter().find(|l| l.id == id).map(|l| l.owner);
        entry.leases.retain(|l| l.id != id);
        if let Some(owner) = owner {
            entry.release(owner);
        }
        if !entry.holders.is_empty() {
            return false;
        }
        self.close_entry(label)
    }

    fn edit(&mut self, caller: Caller, txid: Option<TxId>, call: EditCall) -> Ack {
        match call {
            EditCall::Begin { label } => {
                if self.live_lease().is_some() {
                    return self.ack(
                        txid,
                        None,
                        None,
                        Reply::Throw(KernelError::SourceEditActive),
                    );
                }
                let label = if label.is_empty() {
                    "Edit source".to_owned()
                } else {
                    label
                };
                self.open_lease(caller, LeaseKind::Edit, &label);
                self.ack(txid, self.entry.as_ref().map(|e| e.id), None, Reply::Unit)
            }
            EditCall::Dispatch { body } => {
                let (label, origin) = match self.live_lease() {
                    Some(l) => (Some(l.label.clone()), l.origin),
                    None => (None, caller.origin),
                };
                self.edit_apply(Caller { origin, ..caller }, txid, body, None, label)
            }
            EditCall::Apply {
                body,
                base_revision,
                label,
            } => self.edit_apply(caller, txid, body, base_revision, label),
            EditCall::Mutate { label, ops } => {
                if self.live_lease().is_some() {
                    return self.edit_fail(
                        txid,
                        "Finish the active source edit before changing structure",
                    );
                }
                if ops.iter().any(|op| !structural_path(op.path())) {
                    return self.edit_fail(
                        txid,
                        "Structural edits may only change the project layer tree",
                    );
                }
                let label = if label.is_empty() {
                    "Edit source".to_owned()
                } else {
                    label
                };
                match self.write(
                    caller.writer,
                    caller.origin,
                    &label,
                    &WriteBody::Ops(ops),
                    true,
                ) {
                    Ok((false, folded)) => self.edit_ok(txid, folded, "No source changes"),
                    Ok((true, folded)) => self.edit_ok(txid, folded, &label),
                    Err(e) => self.edit_fail(txid, e.to_string()),
                }
            }
            EditCall::Commit { label } => {
                let Some(lease) = self.live_lease().cloned() else {
                    return self.edit_fail(txid, "No source edit is active");
                };
                let entry_id = self.entry.as_ref().map(|e| e.id);
                let changed = self.entry.as_ref().is_some_and(|e| {
                    e.ops[lease.start.min(e.ops.len())..]
                        .iter()
                        .any(|o| !o.navigation)
                });
                let label = label.unwrap_or_else(|| lease.label.clone());
                let recorded = self.end_lease(lease.id, Some(label.clone()));
                let message = if changed || recorded {
                    label.as_str()
                } else {
                    "No source changes"
                };
                self.edit_ok(txid, entry_id, message)
            }
            EditCall::Cancel => {
                let Some(lease) = self.live_lease().map(|l| l.id) else {
                    return self.ack(txid, None, None, Reply::Bool(false));
                };
                let notice = self.cancel_scope(Scope::Lease(lease));
                self.ack(txid, None, notice, Reply::Bool(true))
            }
            EditCall::MutateBegin { label } => {
                let id = self.open_lease(caller, LeaseKind::Mutation, &label);
                self.ack(
                    txid,
                    self.entry.as_ref().map(|e| e.id),
                    None,
                    Reply::Mutation(id),
                )
            }
            EditCall::MutateFinish { lease, ops, label } => {
                if !self.mutation(lease, caller.writer) {
                    return self.edit_fail(txid, MUTATION_CLOSED);
                }
                let written = self.direct_write(caller, None, ops);
                if let Reply::Throw(error) = written.reply {
                    let notice = self.cancel_scope(Scope::Lease(lease));
                    let mut ack = self.edit_fail(txid, error.to_string());
                    ack.notice = notice;
                    return ack;
                }
                let entry = self.entry.as_ref().map(|e| e.id);
                self.end_lease(lease, label);
                self.edit_ok(txid, entry, "")
            }
            EditCall::MutateAbort { lease } => {
                if !self.mutation(lease, caller.writer) {
                    return self.ack(txid, None, None, Reply::Bool(false));
                }
                let notice = self.cancel_scope(Scope::Lease(lease));
                self.ack(txid, None, notice, Reply::Bool(true))
            }
        }
    }

    /// Whether `owner`'s structural edit `id` is still open. An edit begun
    /// inside it that never finished or aborted (its realm lost the reply)
    /// is reverted first: left open it would hold the entry forever.
    fn mutation(&mut self, id: u64, owner: Writer) -> bool {
        let mine = |l: &Lease| l.kind == LeaseKind::Mutation && l.owner == owner;
        let Some(entry) = &self.entry else {
            return false;
        };
        let Some(at) = entry.leases.iter().position(|l| l.id == id && mine(l)) else {
            return false;
        };
        let inside: Vec<u64> = entry.leases[at + 1..]
            .iter()
            .filter(|l| mine(l))
            .map(|l| l.id)
            .collect();
        for id in inside.into_iter().rev() {
            self.cancel_scope(Scope::Lease(id));
        }
        true
    }

    fn edit_apply(
        &mut self,
        caller: Caller,
        txid: Option<TxId>,
        body: WriteBody,
        base_revision: Option<u64>,
        label: Option<String>,
    ) -> Ack {
        if body.is_empty() {
            return self.edit_fail(txid, "No source edits supplied");
        }
        if let Some(base) = base_revision
            && base != self.revision()
        {
            return self.edit_fail(
                txid,
                format!(
                    "Project changed: expected revision {base}, found {}",
                    self.revision()
                ),
            );
        }
        // Today's pass message: "Source updated" inside a live edit, else
        // the label or "Source updated" (notices are the adapter's).
        let live = self.live_lease().is_some();
        let message = match (&label, live) {
            (Some(l), false) => l.clone(),
            _ => "Source updated".to_owned(),
        };
        let label = label.unwrap_or_else(|| "Edit source".to_owned());
        match self.write(caller.writer, caller.origin, &label, &body, true) {
            Ok((_, folded)) => self.edit_ok(txid, folded, &message),
            // Atomic: a failed batch applied nothing, so there is nothing to
            // roll back (today's rollback of the whole pending entry would
            // remove acknowledged writes; the kernel never does).
            Err(e) => self.edit_fail(txid, e.to_string()),
        }
    }


    fn gesture(&mut self, caller: Caller, txid: Option<TxId>, call: GestureCall) -> Ack {
        match call {
            GestureCall::Preview { label } => {
                let ack = self.gesture(caller, txid, GestureCall::Begin { label });
                if let Reply::Gesture(id) = ack.reply {
                    self.preview = Some(id);
                }
                ack
            }
            GestureCall::Begin { label } => {
                // A panel's new drag means its last one is over, even if
                // its release never arrived.
                self.settle_gestures(LEFT_OPEN, Some(caller.writer));
                let id = self.open_lease(caller, LeaseKind::Gesture, &label);
                self.ack(
                    txid,
                    self.entry.as_ref().map(|e| e.id),
                    None,
                    Reply::Gesture(id),
                )
            }
            GestureCall::Step {
                gesture,
                body,
                replace,
            } => {
                let Some(lease) = self.gesture_lease(gesture, caller.writer) else {
                    return self.ack(txid, None, None, Reply::Throw(KernelError::NoSuchGesture));
                };
                match self.gesture_step(caller, &lease, &body, replace) {
                    Ok(()) => self.ack(
                        txid,
                        self.entry.as_ref().map(|e| e.id),
                        None,
                        Reply::Applied {
                            revision: self.revision(),
                            changed: true,
                        },
                    ),
                    Err(e) => self.ack(txid, None, None, Reply::Throw(e.into())),
                }
            }
            GestureCall::Commit { gesture } => {
                let Some(lease) = self.gesture_lease(gesture, caller.writer) else {
                    return self.ack(txid, None, None, Reply::Throw(KernelError::NoSuchGesture));
                };
                let recorded = self.end_lease(lease.id, None);
                self.ack(txid, None, None, Reply::Bool(recorded))
            }
            GestureCall::Cancel { gesture } => {
                let Some(lease) = self.gesture_lease(gesture, caller.writer) else {
                    return self.ack(txid, None, None, Reply::Throw(KernelError::NoSuchGesture));
                };
                let notice = self.cancel_scope(Scope::Lease(lease.id));
                self.ack(txid, None, notice, Reply::Bool(true))
            }
            GestureCall::Settle { idle } => {
                let ended = self.settle_gestures(idle, None);
                self.ack(txid, None, None, Reply::Bool(ended))
            }
        }
    }

    /// Ends panels' gestures that took no step for `idle` (`of`: only this
    /// writer's), each kept. Whether any ended.
    fn settle_gestures(&mut self, idle: std::time::Duration, of: Option<Writer>) -> bool {
        let left: Vec<u64> = self
            .entry
            .iter()
            .flat_map(|e| e.leases.iter())
            .filter(|l| {
                l.kind == LeaseKind::Gesture
                    && l.owner.realm != NATIVE_REALM
                    && of.is_none_or(|writer| l.owner == writer)
                    && self.preview != Some(l.id)
                    && l.touched.elapsed() >= idle
            })
            .map(|l| l.id)
            .collect();
        for id in left.iter().rev() {
            self.end_lease(*id, None);
        }
        !left.is_empty()
    }

    /// Whether what the project shows is a [`GestureCall::Preview`].
    pub(crate) fn previewing(&self) -> bool {
        self.preview.is_some_and(|id| {
            self.entry
                .as_ref()
                .is_some_and(|e| e.leases.iter().any(|l| l.id == id))
        })
    }

    fn gesture_lease(&self, id: u64, owner: Writer) -> Option<Lease> {
        self.entry
            .as_ref()?
            .leases
            .iter()
            .find(|l| l.id == id && l.kind == LeaseKind::Gesture && l.owner == owner)
            .cloned()
    }

    fn gesture_step(
        &mut self,
        caller: Caller,
        lease: &Lease,
        body: &WriteBody,
        replace: bool,
    ) -> Result<(), TransactionError> {
        let entry_id = self.entry.as_ref().map(|e| e.id);
        let cause = ChangeCause::Write {
            label: lease.label.clone(),
            origin: lease.origin,
            entry: entry_id,
        };
        // Supersede the previous step only while it is still the newest
        // write and its after-images hold; otherwise accumulate (a foreign
        // write landed in between and must not be clobbered).
        let previous = replace.then_some(lease.last_step).flatten().filter(|&i| {
            let entry = self.entry.as_ref().expect("open");
            i + 1 == entry.ops.len() && {
                let root = self.store.current().root().cloned();
                entry.ops[i]
                    .probes
                    .iter()
                    .all(|p| probe_holds(root.as_ref(), p))
            }
        });
        let applied = match previous {
            Some(i) => {
                let prev_inverse = self.entry.as_ref().expect("open").ops[i].inverse.clone();
                let applied =
                    self.store
                        .kernel_replace(&prev_inverse, body, lease.origin, cause)?;
                self.entry.as_mut().expect("open").ops.remove(i);
                applied
            }
            None => self.store.kernel_apply(body, lease.origin, cause)?,
        };
        let index = applied
            .map(|applied| self.fold(caller.writer, lease.origin, &lease.label, applied, false));
        let entry = self.entry.as_mut().expect("open");
        if let Some(l) = entry.leases.iter_mut().find(|l| l.id == lease.id) {
            l.last_step = index;
            l.touched = std::time::Instant::now();
        }
        Ok(())
    }

    /// The whole document for another, in one step. `shared`: with the
    /// originals its versions of media are.
    fn replace(
        &mut self,
        (project, fonts): (Value, Option<RestoredFonts>),
        label: &str,
        expected: (u64, u64),
        origin: Origin,
        shared: bool,
    ) -> Reply {
        if self.entry.is_some() || expected != (self.store.doc_id(), self.revision()) {
            return Reply::Throw(KernelError::Guard(
                "Project changed or an edit is open; all work was preserved".into(),
            ));
        }
        if shared && let Err(error) = self.store.take_versions(&project) {
            return Reply::Throw(error.into());
        }
        let arriving = self.store.arriving();
        self.store.set_arriving(arriving && !shared);
        match self.store.restore_project(project, label, origin, fonts) {
            Ok(commit) => {
                if arriving && shared {
                    // It is what the file is opened with: nothing is before it.
                    self.store.kernel_clear();
                }
                Reply::Applied {
                    revision: self.revision(),
                    changed: commit.is_some(),
                }
            }
            Err(error) => {
                self.store.set_arriving(arriving);
                Reply::Throw(error.into())
            }
        }
    }

    fn workspace_call(&mut self, txid: Option<TxId>, call: WorkspaceCall) -> Ack {
        match call {
            WorkspaceCall::Get => {
                self.ack(txid, None, None, Reply::Workspace(self.workspace.clone()))
            }
            WorkspaceCall::Mutate { next, threw } => {
                // No document history and no source-edit admission, as
                // today; a throwing callback keeps its partial writes.
                self.workspace = next;
                match threw {
                    Some(message) => self.ack(
                        txid,
                        None,
                        None,
                        Reply::Throw(KernelError::Callback(message)),
                    ),
                    None => self.ack(txid, None, None, Reply::Workspace(self.workspace.clone())),
                }
            }
            WorkspaceCall::Replace { expected, next } => {
                if self.workspace == expected {
                    self.workspace = next;
                }
                self.ack(txid, None, None, Reply::Workspace(self.workspace.clone()))
            }
        }
    }

    /// A targeted non-open composition can commit independently of the UI lease.
    /// Shared/project-wide writes and overlapping scopes retain normal admission.
    fn independent_composition(&self, body: &WriteBody) -> bool {
        let WriteBody::Ops(ops) = body else {
            return false;
        };
        let Some(first) = ops.first() else {
            return false;
        };
        let [PathPart::Key(comps), PathPart::Key(comp), ..] = first.path() else {
            return false;
        };
        let Some(comp) = comp.as_str() else {
            return false;
        };
        if comps.as_str() != Some("comps")
            || self.store.snapshot().open_comp().as_deref() == Some(comp)
            || self
                .store
                .root()
                .and_then(|r| crate::model::comp_node(r, Some(comp)))
                .is_none()
        {
            return false;
        }
        let prefix = crate::model::comp_path(Some(comp));
        ops.iter().all(|op| {
            op.path().starts_with(&prefix)
                && self.entry.as_ref().is_none_or(|entry| {
                    entry.ops.iter().all(|old| {
                        old.scopes.iter().all(|path| {
                            !path.starts_with(op.path()) && !op.path().starts_with(path)
                        })
                    })
                })
        })
    }
    pub(crate) fn entry_before(&self) -> Option<Snapshot> {
        self.entry.as_ref().map(|entry| Snapshot {
            doc_id: self.store.doc_id(),
            revision: entry.before.revision(),
            document: entry.before.clone(),
        })
    }

    fn transact(
        &mut self,
        caller: Caller,
        txid: Option<TxId>,
        label: Option<String>,
        body: WriteBody,
        expected_revision: Option<u64>,
    ) -> Ack {
        if let Some(expected) = expected_revision
            && expected != self.revision()
        {
            return self.ack(
                txid,
                None,
                None,
                Reply::Throw(KernelError::Transaction(TransactionError::Stale {
                    expected,
                    current: self.revision(),
                })),
            );
        }
        let label = label
            .or_else(|| match &body {
                WriteBody::Commands(c) => c.first().map(crate::Command::label),
                WriteBody::Ops(_) => None,
            })
            .unwrap_or_else(|| "Edit".to_owned());
        let independent = self.entry.is_some() && self.independent_composition(&body);
        // Rebase the drag's saved starting tree as well as the live document.
        // Cancel and rebased commits must never record the remote write twice.
        let rebased = if independent {
            let entry = self.entry.as_ref().unwrap();
            let mut root = entry.before.root().cloned();
            let WriteBody::Ops(ops) = &body else {
                unreachable!()
            };
            for op in ops {
                root = match crate::document::apply_one(root, op, self.revision() + 1) {
                    Ok((root, _)) => root,
                    Err(error) => return self.ack(txid, None, None, Reply::Throw(error.into())),
                };
            }
            Some(Arc::new(Document::from_root(root, entry.before.revision())))
        } else {
            None
        };
        let mut entry = if independent { self.entry.take() } else { None };
        let outcome = self.write(caller.writer, caller.origin, &label, &body, true);
        if let Some(open) = &mut entry {
            if matches!(&outcome, Ok((true, _))) {
                open.before = rebased.unwrap();
                open.base_token = self.store.kernel_state_token();
            }
        }
        if independent {
            self.entry = entry;
        }
        match outcome {
            Ok((changed, folded)) => self.ack(
                txid,
                folded,
                None,
                Reply::Applied {
                    revision: self.revision(),
                    changed,
                },
            ),
            Err(e) => self.ack(txid, None, None, Reply::Throw(e.into())),
        }
    }

    fn open_composition(
        &mut self,
        caller: Caller,
        txid: Option<TxId>,
        comp_id: String,
        document: u64,
    ) -> Ack {
        if self.store.doc_id() != document {
            return self.ack(
                txid,
                None,
                None,
                Reply::Throw(KernelError::Guard(
                    "The project changed before opening this composition".into(),
                )),
            );
        }
        let previous = self.store.open_comp();
        if previous.as_deref() == Some(&comp_id) {
            return self.ack(
                txid,
                None,
                None,
                Reply::Applied {
                    revision: self.revision(),
                    changed: false,
                },
            );
        }
        let selection = self.store.selection().layers().to_vec();
        let destination_selection = self
            .composition_selections
            .get(&comp_id)
            .cloned()
            .unwrap_or_default();
        if self.entry.is_some() {
            return self.ack(
                txid,
                None,
                None,
                Reply::Throw(KernelError::Guard(
                    "Finish the active edit before opening a composition".into(),
                )),
            );
        }
        let command = crate::Command::Comp(crate::CompCommand::Open { comp_id });
        let ops = self
            .store
            .root()
            .ok_or(TransactionError::NoDocument)
            .and_then(|root| {
                command
                    .plan(root, caller.origin)
                    .map_err(TransactionError::Command)
            });
        match ops {
            Ok(ops) => {
                let ack = self.direct_write(caller, txid, ops);
                if !matches!(ack.reply, Reply::Throw(_)) {
                    if let Some(previous) = previous {
                        self.composition_selections.insert(previous, selection);
                    }
                    self.store.clear_selection();
                    self.store.select_layers(destination_selection, false);
                }
                ack
            }
            Err(error) => self.ack(txid, None, None, Reply::Throw(error.into())),
        }
    }

    fn direct_write(&mut self, caller: Caller, txid: Option<TxId>, ops: Vec<Op>) -> Ack {
        // Per-path validation: a write whose parent no longer exists (the
        // target was deleted natively) is refused with the authority's value
        // so the page can resync that path.
        let root = self.store.current().root();
        let mut resync = Vec::new();
        for op in &ops {
            let path = op.path();
            let parent_ok = match path.split_last() {
                None => true,
                Some((_, parent)) => root.and_then(|r| r.lookup(parent)).is_some(),
            };
            if !parent_ok {
                let value = root.and_then(|r| r.lookup(path)).map(Node::to_value);
                resync.push((path.to_vec(), value));
            }
        }
        if !resync.is_empty() {
            return self.ack(
                txid,
                None,
                None,
                Reply::Throw(KernelError::DirectWrite {
                    message: "The target of a direct write no longer exists".into(),
                    resync,
                }),
            );
        }
        match self.write(
            caller.writer,
            caller.origin,
            "Direct edit",
            &WriteBody::Ops(ops.clone()),
            false,
        ) {
            Ok((changed, folded)) => self.ack(
                txid,
                folded,
                None,
                Reply::Applied {
                    revision: self.revision(),
                    changed,
                },
            ),
            Err(e) => {
                let root = self.store.current().root();
                let resync = ops
                    .iter()
                    .map(|op| {
                        let path = op.path().to_vec();
                        let value = root.and_then(|r| r.lookup(&path)).map(Node::to_value);
                        (path, value)
                    })
                    .collect();
                self.ack(
                    txid,
                    None,
                    None,
                    Reply::Throw(KernelError::DirectWrite {
                        message: e.to_string(),
                        resync,
                    }),
                )
            }
        }
    }

    fn extension(&mut self, caller: Caller, call: crate::extensions::ExtensionCall) -> Reply {
        use crate::extensions::{Activation, ExportJob, ExtensionCall, ExtensionGeneration};
        match call {
            ExtensionCall::PinExport => {
                if self
                    .extensions
                    .current
                    .values()
                    .any(|g| self.dead.contains(&g.writer))
                {
                    return Reply::Throw(KernelError::Guard(
                        "An export extension generation is unavailable".into(),
                    ));
                }
                Reply::Export(ExportJob {
                    snapshot: self.store.snapshot(),
                    generations: self.extensions.current.clone(),
                })
            }
            ExtensionCall::BeginActivation {
                extension,
                definitions,
            } => {
                if extension.is_empty() {
                    return Reply::Throw(KernelError::Guard("Extension id is empty".into()));
                }
                if self.extensions.current.get(&extension).is_some_and(|g| {
                    g.writer.realm == caller.writer.realm
                        && g.writer.generation >= caller.writer.generation
                }) {
                    return Reply::Throw(KernelError::Guard(
                        "Activation requires a new generation".into(),
                    ));
                }
                let ticket = crate::history::next_token();
                self.extensions.staged.insert(
                    ticket,
                    Activation {
                        generation: Arc::new(ExtensionGeneration {
                            extension,
                            writer: caller.writer,
                            definitions,
                        }),
                        revision: self.revision(),
                        epoch: self.extensions.epoch,
                        ops: Vec::new(),
                    },
                );
                Reply::Activation(ticket)
            }
            ExtensionCall::Stage { ticket, ops } => {
                let Some(stage) = self
                    .extensions
                    .staged
                    .get_mut(&ticket)
                    .filter(|s| s.generation.writer == caller.writer)
                else {
                    return Reply::Throw(KernelError::UnknownTicket);
                };
                stage.ops.extend(ops);
                Reply::Unit
            }
            ExtensionCall::Finish { ticket, success } => {
                let Some(stage) = self
                    .extensions
                    .staged
                    .get(&ticket)
                    .filter(|s| s.generation.writer == caller.writer)
                else {
                    return Reply::Throw(KernelError::UnknownTicket);
                };
                if !success {
                    self.extensions.staged.remove(&ticket);
                    return Reply::Bool(false);
                }
                // Refuse folding: activation and generation publication must
                // succeed together, independently of another live gesture.
                if self.entry.is_some() {
                    return Reply::Throw(KernelError::Guard(
                        "Finish the active edit before activating an extension".into(),
                    ));
                }
                if stage.revision != self.revision() || stage.epoch != self.extensions.epoch {
                    self.extensions.staged.remove(&ticket);
                    return Reply::Throw(KernelError::Guard(
                        "Project changed during activation; retry activate".into(),
                    ));
                }
                let stage = self.extensions.staged.remove(&ticket).expect("checked");
                match self.write(
                    caller.writer,
                    caller.origin,
                    "Activate extension",
                    &WriteBody::Ops(stage.ops),
                    true,
                ) {
                    Err(e) => Reply::Throw(e.into()),
                    Ok(_) => {
                        self.extensions.epoch += 1;
                        Arc::make_mut(&mut self.extensions.current)
                            .insert(stage.generation.extension.clone(), stage.generation);
                        Reply::Bool(true)
                    }
                }
            }
        }
    }

    fn realm_failed(&mut self, caller: Caller, txid: Option<TxId>) -> Handled {
        let failed = caller.writer;
        self.dead.insert(failed);
        self.extensions
            .staged
            .retain(|_, s| s.generation.writer != failed);
        let mut notice = None;
        if let Some(entry) = &mut self.entry {
            entry.leases.retain(|l| l.owner != failed);
            entry.holders.retain(|h| *h != failed);
            if entry.owner == failed || entry.holders.is_empty() {
                // Seal: every applied write was acknowledged; keep them all.
                let entry = self.entry.take().expect("open");
                let writes = entry.ops.iter().filter(|o| !o.navigation).count();
                let label = entry.label.clone();
                self.record_ops(
                    label.clone(),
                    entry.origin,
                    &entry.before,
                    entry.ops,
                    entry.rebased,
                );
                notice = Some(Notice::Sealed { label, writes });
            }
        }
        // Continuations waiting on the failed realm resolve as failures.
        let waiting: Vec<u64> = self
            .tickets
            .iter()
            .filter(|(_, t)| {
                t.external.realm == failed.realm && t.external.generation == failed.generation
            })
            .map(|(k, _)| *k)
            .collect();
        let mut resolved = Vec::new();
        for ticket in waiting {
            let t = self.tickets.remove(&ticket).expect("listed");
            if !t.inline {
                resolved.push((
                    ticket,
                    self.ack(
                        t.txid,
                        None,
                        None,
                        Reply::Throw(KernelError::ExternalFailed(format!(
                            "The extension that owns “{}” stopped",
                            t.label
                        ))),
                    ),
                ));
            }
        }
        if let Some(n) = &notice {
            self.notices.push(n.clone());
        }
        Handled {
            reply: Some(self.ack(txid, None, notice, Reply::Unit)),
            deferred: None,
            resolved,
        }
    }
}

/// Every layer of every composition (and of a root `layers` list), with
/// its id.
fn layers_by_id(root: Option<&Node>) -> Vec<(&str, &Node)> {
    let Some(root) = root else { return vec![] };
    let mut lists = vec![root.get("layers")];
    if let Some(NodeKind::Object(comps)) = root.get("comps").map(Node::kind) {
        lists.extend(comps.iter().map(|(_, comp)| comp.get("layers")));
    }
    lists
        .into_iter()
        .flatten()
        .filter_map(|list| match list.kind() {
            NodeKind::Array(items) => Some(items.iter()),
            _ => None,
        })
        .flatten()
        .filter_map(|l| Some((crate::model::str_of(l.get("id")?)?, l)))
        .collect()
}

/// `edit.mutate` may change only the layer tree and compositions (plus the
/// revision/provenance bookkeeping the kernel owns).
fn structural_path(path: &[PathPart]) -> bool {
    let first = path.first().map(PathPart::property_key);
    matches!(
        first.as_ref().and_then(|k| k.as_str()),
        Some("layers" | "comps" | "revision" | "edits")
    )
}

/// Map every index through a unique stable id, including nested arrays.
/// An unkeyed changed array is ambiguous: keep the acknowledged work.
fn path_index(part: &PathPart) -> Option<usize> {
    let key = part.property_key();
    let text = key.as_str()?;
    let index: u32 = text.parse().ok()?;
    (index < u32::MAX && index.to_string() == text).then_some(index as usize)
}

fn rebase_path(
    source: Option<&Node>,
    target: Option<&Node>,
    path: &[PathPart],
) -> Result<Vec<PathPart>, String> {
    let mut out = Vec::new();
    for (depth, part) in path.iter().enumerate() {
        let from = source.and_then(|r| r.lookup(&path[..depth]));
        let to = target.and_then(|r| r.lookup(&out));
        let mapped = if let (Some(NodeKind::Array(items)), Some(index)) =
            (from.map(Node::kind), path_index(part))
        {
            let node = items.get(index);
            if let Some(id) = node
                .and_then(|n| n.get("id"))
                .and_then(crate::model::string_of)
            {
                if items
                    .iter()
                    .filter(|n| n.get("id").and_then(crate::model::string_of) == Some(id))
                    .count()
                    != 1
                {
                    return Err("ambiguous index identity".into());
                }
                let Some(NodeKind::Array(next)) = to.map(Node::kind) else {
                    return Err("indexed list no longer exists".into());
                };
                let matches: Vec<_> = next
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.get("id").and_then(crate::model::string_of) == Some(id))
                    .collect();
                if matches.len() != 1 {
                    return Err("indexed element no longer has a unique identity".into());
                }
                PathPart::Index(matches[0].0 as f64)
            } else if same(from, to) {
                part.clone()
            } else {
                return Err("another writer changed an unkeyed list".into());
            }
        } else {
            part.clone()
        };
        out.push(mapped);
    }
    Ok(out)
}

fn rebase_op(source: Option<&Node>, target: Option<&Node>, op: &Op) -> Result<Op, String> {
    let path = rebase_path(source, target, op.path())?;
    Ok(match op {
        Op::Leaf(p) => Op::Leaf(Patch { path, ..p.clone() }),
        Op::Order { ids, .. } => Op::Order {
            path,
            ids: ids.clone(),
        },
        Op::Insert { index, value, .. } => {
            let from = source.and_then(|r| r.lookup(op.path()));
            let to = target.and_then(|r| r.lookup(&path));
            let index = if same(from, to) {
                *index
            } else {
                let Some(NodeKind::Array(items)) = from.map(Node::kind) else {
                    return Err("insert list no longer exists".into());
                };
                if items.is_empty() || *index as usize > items.len() {
                    return Err("insert position has no stable neighbour".into());
                }
                let at_end = *index as usize == items.len();
                let neighbour = if at_end {
                    items.len() - 1
                } else {
                    *index as usize
                };
                let mut anchor = op.path().to_vec();
                anchor.push(PathPart::Index(neighbour as f64));
                let mapped = rebase_path(source, target, &anchor)?;
                path_index(mapped.last().expect("anchor"))
                    .and_then(|n| u32::try_from(n + usize::from(at_end)).ok())
                    .ok_or("insert position is out of range")?
            };
            Op::Insert {
                path,
                index,
                value: value.clone(),
            }
        }
        Op::Delete { id, .. } => Op::Delete {
            path,
            id: id.clone(),
        },
    })
}

fn rebase_probe(
    source: Option<&Node>,
    target: Option<&Node>,
    probe: &Probe,
) -> Result<Probe, String> {
    Ok(match probe {
        Probe::Path { path, node } => Probe::Path {
            path: rebase_path(source, target, path)?,
            node: node.clone(),
        },
        Probe::Element { array, id, node } => Probe::Element {
            array: rebase_path(source, target, array)?,
            id: id.clone(),
            node: node.clone(),
        },
        Probe::Order { array, ids } => Probe::Order {
            array: rebase_path(source, target, array)?,
            ids: ids.clone(),
        },
    })
}

fn element<'a>(root: Option<&'a Node>, array: &[PathPart], id: &JsString) -> Option<&'a Node> {
    match root?.lookup(array)?.kind() {
        NodeKind::Array(items) => items
            .iter()
            .find(|i| i.get("id").and_then(crate::model::string_of) == Some(id)),
        _ => None,
    }
}

fn array_ids(root: Option<&Node>, array: &[PathPart]) -> Vec<JsString> {
    match root.and_then(|r| r.lookup(array)).map(Node::kind) {
        Some(NodeKind::Array(items)) => items
            .iter()
            .filter_map(|i| i.get("id").and_then(crate::model::string_of).cloned())
            .collect(),
        _ => Vec::new(),
    }
}

// Structural edits address array element IDs, so preserving one edited
// layer does not prevent undoing a different layer inserted in the same batch.
fn undo_atoms_overlap(a: &Op, b: &Op) -> bool {
    let identity = |op: &Op| -> Option<JsString> {
        match op {
            Op::Insert { value, .. } => value.get("id").and_then(Value::as_js_string).cloned(),
            Op::Delete { id, .. } => Some(id.clone()),
            _ => None,
        }
    };
    if let (Some(aid), Some(bid)) = (identity(a), identity(b)) {
        return a.path() == b.path() && aid == bid;
    }
    match (a, b) {
        (Op::Order { path: a, .. }, Op::Order { path: b, .. }) => a == b,
        (Op::Order { .. }, _) | (_, Op::Order { .. }) => false,
        (Op::Leaf(_), Op::Insert { .. } | Op::Delete { .. })
        | (Op::Insert { .. } | Op::Delete { .. }, Op::Leaf(_)) => false,
        _ => a.path().starts_with(b.path()) || b.path().starts_with(a.path()),
    }
}

/// After-images of a write's operations on the published tree.
fn probes(root: Option<&Node>, forward: &[Op], scopes: &[Vec<PathPart>]) -> Vec<Probe> {
    forward
        .iter()
        .enumerate()
        .map(|(i, op)| match op {
            Op::Leaf(p) => {
                let path = scopes.get(i).cloned().unwrap_or_else(|| p.path.clone());
                let node = root.and_then(|r| r.lookup(&path)).cloned();
                Probe::Path { path, node }
            }
            Op::Insert { path, value, .. } => {
                let id = value
                    .get("id")
                    .and_then(Value::as_js_string)
                    .cloned()
                    .unwrap_or_default();
                Probe::Element {
                    node: element(root, path, &id).cloned(),
                    array: path.clone(),
                    id,
                }
            }
            Op::Delete { path, id } => Probe::Element {
                array: path.clone(),
                id: id.clone(),
                node: None,
            },
            Op::Order { path, .. } => Probe::Order {
                array: path.clone(),
                ids: array_ids(root, path),
            },
        })
        .collect()
}

fn probe_holds(root: Option<&Node>, probe: &Probe) -> bool {
    match probe {
        Probe::Path { path, node } if path.is_empty() => {
            crate::memory_metadata::same_composition(root, node.as_ref(), same_node)
        }
        Probe::Path { path, .. }
            if path
                .first()
                .and_then(|p| match p {
                    PathPart::Key(k) => k.as_str(),
                    _ => None,
                })
                .is_some_and(|key| crate::memory_metadata::ALL_FIELDS.contains(&key)) =>
        {
            true
        }
        Probe::Path { path, node } => same(root.and_then(|r| r.lookup(path)), node.as_ref()),
        Probe::Element { array, id, node } => same(element(root, array, id), node.as_ref()),
        Probe::Order { array, ids } => &array_ids(root, array) == ids,
    }
}

/// Content equality (node revisions ignored; shared subtrees short-cut).
fn same(a: Option<&Node>, b: Option<&Node>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_node(a, b),
        _ => false,
    }
}

fn same_node(a: &Node, b: &Node) -> bool {
    match (a.kind(), b.kind()) {
        (NodeKind::Array(x), NodeKind::Array(y)) => {
            Arc::ptr_eq(x, y)
                || x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| same_node(p, q))
        }
        (NodeKind::Object(x), NodeKind::Object(y)) => {
            Arc::ptr_eq(x, y)
                || x.len() == y.len()
                    && x.iter()
                        .all(|(k, v)| y.get(k).is_some_and(|w| same_node(v, w)))
        }
        (x, y) => x == y,
    }
}

#[cfg(test)]
#[test]
fn _assert_send() {
    fn send<T: Send>() {}
    send::<Project>();
    send::<Ack>();
    let _ = Patch::delete(Vec::<PathPart>::new());
}
