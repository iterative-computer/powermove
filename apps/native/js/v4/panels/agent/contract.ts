import type { Citation } from "./citations";
import type { Json, EventDetail } from "../../src/protocol";

/** Wire facts emitted by pm-panel-agentpanel/src/v4.rs, not a JS document model. */
export interface Row {
  id: string;
  commandId: string;
  value: Record<string, Json>;
  /** Choices made on an open question, by question id. */
  chosen: Record<string, string[]>;
  open: boolean;
  /** An archived step's run: its trace message, how long it worked and
   * whether it was steering (the view folds a finished turn's work). */
  trace?: {
    id: string;
    durationMs: number | null;
    steering: boolean;
    stopped?: boolean;
    /** The run the work belongs to (its Changes card names it). */
    runId?: string | null;
  };
}
export type CutKind = "pause" | "filler" | "retake" | "aside" | "other";
export interface ReviewCut {
  id: string;
  kind: CutKind;
  reason: string;
  words: string;
  check: "unsure" | "creative" | null;
  time: number;
  length: number;
  layerId: string;
}
export interface ThreadSummary {
  parentId?: string | null;
  kind?: string | null;
  id: string;
  title: string;
  busy: boolean;
  updatedAt: number;
}
export type Access = "editor" | "supervised" | "auto" | "full";
export interface ExtensionResult {
  extensionId: string;
  panelId: string | null;
  name: string;
  action: "created" | "updated" | "removed";
  status: "ready" | "error" | "removed";
}
export interface NativeResult {
  runId: string;
  summary: string;
  changed: boolean;
  revision?: number;
  errors?: Json[];
  extensionChangeSets?: string[];
  verificationError?: string;
  extensions?: ExtensionResult[];
}
export interface QueuedMessage {
  id: string;
  text: string;
  attachments: Record<string, Json>[];
  /** Its words are in the composer for an edit; Return saves it in place. */
  editing: boolean;
}
export interface Snapshot {
  plan?: Json;
  result?: NativeResult | null;
  resultActions?: { apply: boolean; keep: boolean; undo: boolean };
  projectId: string;
  threadId: string;
  threadTitle?: string;
  /** Every thread of this project, the latest first (the thread picker). */
  threads?: ThreadSummary[];
  /** The other projects' threads, the latest first: chosen, one goes on here. */
  elsewhere?: { project: string; projectName?: string; id: string; title: string; updatedAt: number }[];
  runId: string | null;
  starting?: boolean;
  /** Messages waiting for the turn to end, in sending order (shown above the composer). */
  queue?: QueuedMessage[];
  nextMessageId?: string;
  phase: string;
  sendable: boolean;
  composerDisabled: boolean;
  stopping: boolean;
  backgroundRuns: number;
  saveError: string | null;
  stopError: string | null;
  elapsedMs: number | null;
  /** What the run is doing before its first step lands. */
  activity?: string;
  /** The provider has sent nothing for a while: offer Keep Waiting (`keepWaiting`) and Restart Turn (`restartTurn`). */
  stalled?: { silentMs: number } | null;
  showJump: boolean;
  draft: {
    citations?: Citation[];
    text: string;
    selection: [number, number];
    armed: string | null;
    /** Advances when the host consumes this thread’s composer draft. */
    sent?: number;
    /** Advances when words are put in the draft for the person: the open
     * composer takes them mid-edit. */
    put?: number;
  };
  attachments: {
    id: string;
    name: string;
    type: Json;
    payloadAvailable: boolean;
    thumbnail?: string | null;
    duration?: string | null;
    /** The preview's size in pixels, for its shape. */
    width?: number | null;
    height?: number | null;
    screenPick?: boolean | null;
    caption?: string | null;
  }[];
  settings: {
    provider: string;
    model: string;
    effort: string;
    access: Access;
    scope: string;
  };
  catalog: {
    models: [string, string][];
    providers: [string, string][];
    efforts: string[];
    /** The effort the current model runs at when none is chosen. */
    defaultEffort?: string;
    /** The editing skills: name and one-line description. */
    skills?: [string, string][];
  };
  slash: {
    visible: boolean;
    index: number;
    choices: { id: string; value: string | null }[];
  };
  rows: { count: number; range: [number, number]; items: Row[] };
  /** The page's own starting suggestions (label, prompt), set by an agent
   * that shaped the interface; Powermove's own when absent. */
  starters?: [label: string, prompt: string][];
  /** Cuts in the open composition still waiting for review (time: where the
   * join sits now), and how many were kept. */
  cutReview?: { cuts: ReviewCut[]; kept: number } | null;
  /** The thread's last run stopped with the app (it quit or crashed): what
   * it saved, and whether its request can be asked again
   * (`panel-agentpanel` `recovery::notice` and `interrupted_snapshot`). */
  interruptedRun?: InterruptedRun | null;
}
/** These facts belong to the shell/provider/native input coordinator, not Panel. */
export interface NativeFacts {
  connection: "checking" | "waiting" | "connected" | "unavailable";
  /** Unavailable because nobody is signed in: offer to connect. */
  signedOut?: boolean;
  /** A sign-in waits on the browser and its page can be opened again. */
  signInPage?: boolean;
  /** That sign-in takes the code its page may show. */
  signInCode?: boolean;
  /** Why the last sign-in (or its runtime's download) stopped. */
  signInFailure?: string | null;
  /** The provider is currently discovering its models. */
  findingModels?: boolean;
  /** The discovered choices for each provider, including its default. */
  modelGroups?: Record<string, [id: string, label: string, isDefault: boolean][]>;
  /** The account each agent harness runs on, as the chooser heads its
   * models ("ChatGPT", "OpenAI API key", …). */
  accounts?: Record<string, string>;
  /** Aero on the Powermove account: its usage monitor's lines (credits,
   * plan, reset day; none until the backend answers), whether the account
   * is on Free, and when its credits are spent, the reset day and the
   * bigger plan. */
  aero?: {
    usage: [label: string, value: string][];
    /** Signed in on Free: Aero needs Aerolite (quiet, never a fault). */
    needsPlan?: boolean;
    /** The workspace that pays in this project; none: the person's default
     *  one. Only its owners can change its plan and extra usage. */
    team?: { name: string; owner: boolean } | null;
    /** Another of theirs with a plan, which would pay if the project was
     *  moved there. */
    couldMoveTo?: string | null;
    /** Running low on credits this period (80%+ warning, 95%+ critical). */
    lowCredits?: {
      remaining: number;
      included: number;
      percentUsed: number;
      level: "warning" | "critical";
      resets: string | null;
    } | null;
    /** No credits left this period and no extra usage; `extraUsage` when it
     *  can be bought (Settings › Account › Add Extra Usage…). */
    outOfCredits?: { resets: string | null; upgrade: string | null; extraUsage?: boolean } | null;
  };
  /** The system, where it isn't a Mac. */
  system?: string;
  /** Why Aero can't be used on this system at all; none: it can. */
  aeroAway?: string | null;
  /** The configured compatible model's display name for its menu heading. */
  connectedModelName?: string | null;
  /** What to tell the user when `connection` isn't "connected". */
  reason: string;
  presentation: "popover" | "docked";
  atMinimumDockWidth: boolean;
  /** The viewer's Comment tool is on: the composer's Comment button shows
   *  it, and pressed again puts the tool down. */
  commenting?: boolean;
  visible: boolean;
  extensionContext: boolean;
  loadingHistory: boolean;
  dropTarget: boolean;
  needsAnswer: boolean;
  /** How the running turn takes a word now: its harness reads it mid-turn
   *  (`live`), or the turn restarts with it (`restart`). None while idle. */
  steering?: "live" | "restart" | null;
  keyboardFocus: "composer" | "conversation" | null;
  textSelected: boolean;
  hoverRow: string | null;
  increaseContrast: boolean;
  reduceTransparency: boolean;
  reduceMotion: boolean;
  /** Display copy comes from the model/provider catalog, never from command ids. */
  slashCopy: Record<string, { label: string; description: string }>;
  /** Host-issued binding handles, used only after native registration ack. */
  bindings: { access: string; model: string };
}
export interface InterruptedRun {
  runId: string;
  /** What the saved checkpoint says the run had already done. */
  appliedSummary: string;
  requestAvailable: boolean;
  requiresComputerConsent: boolean;
  /** Why it can't be resumed, when it can't. */
  unavailableReason: string | null;
  canResume?: boolean;
  canDismiss?: boolean;
  /** Directions the saved request left out (it keeps the newest that fit). */
  directionsDropped?: number;
}
export type Action =
  | { type: "citations"; citations: Citation[] }
  /** Ask the interrupted run's saved request again, in a new run. */
  | { type: "resumeInterrupted"; runId: string }
  /** Keep the interrupted run's work in the thread and close its notice. */
  | { type: "dismissInterrupted"; runId: string }
  | { type: "openResultPanel"; extensionId: string; panelId: string }
  /** Dropped or pasted files, or (`media`) the Project panel's dragged items. */
  | { type: "attachInput"; paths: string[]; media?: true }
  | {
      type: "draft";
      text: string;
      selection: [number, number];
      /** The draft the person saw when they typed (from the publication). */
      base?: string;
      composerEpoch?: number;
      /** Words the panel puts there (a name chosen after "@", the last
       * message), which the person has not typed. */
      put?: true;
    }
  | { type: "focus"; focused: boolean }
  | { type: "key"; key: EventDetail; composerEpoch?: number }
  | { type: "submit"; text?: string; composerEpoch?: number; queue?: boolean; from?: string }
  | {
      type:
        | "attach"
        | "comment"
        | "stop"
        | "keepWaiting"
        | "restartTurn"
        | "newThread"
        | "subscribe"
        | "applyPlan"
        | "keepResult"
        | "undoResult"
        | "connect"
        | "openSignInPage"
        | "enterSignInCode"
        | "cancelSignIn";
    }
  /** Sign In Again: the provider's sign-in even while it reports the old one. */
  | { type: "connect"; again: true }
  /** Settings › Providers (default), Account or Transcription. */
  | {
      type: "openSettings";
      section?: "providers" | "account" | "transcription";
    }
  /** Try Again: the request before this failed turn (or the last one). */
  | { type: "retry"; id?: string }
  /** Puts a message's words on the clipboard. */
  | { type: "copy"; text: string }
  | {
      type: "shell";
      action: "open" | "close" | "pin" | "beginDrag" | "cancelDrag";
    }
  | { type: "shell"; action: "commitDrag"; dock: string | null }
  | {
      type:
        | "switchThread"
        | "deleteThread"
        | "removeAttachment"
        | "openAttachment"
        | "openVisual"
        | "chooseSlash"
        | "stopTask"
        | "queueRemove"
        | "queueEdit"
        | "queueSend";
      id: string;
    }
  | { type: "queueSave" | "queueCancel" }
  /** Goes on here with another project's thread. */
  | { type: "bringThread"; project: string; id: string }
  | { type: "disclose"; id: string; open: boolean }
  | { type: "setAccess"; access: Access }
  | { type: "setProvider"; provider: string; model?: string }
  | { type: "setModel"; model: string; effort: string }
  | { type: "retryConnection" }
  | { type: "chooseAnswer"; step: string; question: string; option: string }
  | { type: "typeAnswer"; step: string; question: string; text: string }
  | { type: "answer"; step: string; skip: boolean }
  | { type: "artifact"; path: string; import: boolean }
  | { type: "openMedia"; path: string; reveal: boolean }
  /** Review Cuts: open one (the playhead jumps to its join), hear it as it
   * was or as joined, keep cuts, or put one back (its own Undo). */
  | { type: "cutOpen"; id: string }
  | { type: "cutPlay"; id: string; side: "before" | "after" }
  | { type: "cutKeep"; ids: string[] }
  | { type: "cutRestore"; id: string }
  | { type: "loadRows"; direction: "earlier" | "later" | "latest" }
  | ChangesAction;
export interface Publication {
  generation: number;
  sequence: number;
  snapshot: Snapshot;
  native: NativeFacts;
}
export interface AgentModel {
  inspect(): Publication;
  subscribe(callback: () => void): () => void;
  dispatch(action: Action): Promise<void>;
}

// ── Changes card (pm-panel-agentpanel/src/changes.rs) ────────────────────

/** One layer an agent turn added, changed or removed. */
export interface ChangeRow {
  layerId: string;
  name: string;
  kind: "added" | "changed" | "removed";
  /** The layer's kind (text, video, solid…). */
  type: string;
  /** Its swatch: a `colors.labels.*` name, as the timeline colours it. */
  label: string;
  /** What changed, in plain words ("Scale 100% → 110%", "Added Blur"). */
  lines: string[];
  /** Composition seconds it spans. */
  from: number;
  to: number;
}
/** One strip of the card's mini timeline. */
export interface ChangeSpan {
  layerId: string;
  from: number;
  to: number;
  label: string;
  /** The turn added or changed it: ringed in accent. */
  changed: boolean;
}
/** What one agent turn changed in the project, read from history. */
export interface ChangeCard {
  runId: string;
  /** The turn's undo step, as Edit ▸ Undo names it. */
  label: string;
  rows: ChangeRow[];
  /** The composition's lanes, top first, as the timeline lays them out. */
  lanes: ChangeSpan[][];
  duration: number;
  state: "applied" | "undone";
  /** This turn's own Undo (or, undone, its Redo) can still be taken. */
  canUndo: boolean;
  canRedo: boolean;
  /** The viewer is playing its changes, or its Before / After pass. */
  review?: "playing" | "before" | "after" | null;
}
export interface Snapshot {
  /** The Changes cards of this thread's turns, oldest first. */
  changes?: ChangeCard[];
}
/** A Changes card's actions: play the edited ranges, play them Before then
 * After, take the turn's step back or forward, and point at a row's layer
 * on the timeline (`layerId: null`: the pointer left). */
export type ChangesAction =
  | { type: "playChanges" | "compareChanges" | "undoTurn" | "redoTurn"; runId: string }
  | { type: "hoverChange"; runId: string; layerId: string | null };

