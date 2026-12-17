# Rust agents

## Current state (2026-11-06)

A panel run is real, from keystroke to durable reply:

1. `panels/agent/view.tsx` sends composer keys as `{type:"key"}`. The Rust panel
   edits the draft. The v4 host reports keys, not composed text, so IME and
   shifted punctuation need a real text input there. Actions name their own
   target, so a streaming run's publications don't refuse them. Only `draft`, which
   replaces the whole text, needs the latest publication.
2. `panel.agent.dispatch` in `builtins/src/models.rs` admits the action
   (`agent_host::admit`) before touching the panel. No runtime or no signed-in
   account means no consumed draft.
3. `agent_host::run_effect` builds the prompt with bounded thread context and
   calls `ProviderRuns::start`, which saves intent before launch.
4. `pm_agents::launch` finds the binary: `CODEX_BINARY`/`CLAUDE_BINARY`, then the
   managed runtime of this build's pin under `<profile>/runtimes`, then
   `Resources/<name>/bin/<name>`, then whichever managed runtime an earlier pin
   installed (`Environment::older_binary`). Isolated homes are `codex-runtime`
   and `claude-runtime` in the profile; a runtime is never a sign-in's home.
   Editor ChatGPT runs use App Server; Project runs use `codex exec`; Claude uses
   stream-json. Providers reach tools through `--powermove-mcp`.
5. The `pm-agent-runs` worker polls events into the panel and publishes. A Backend
   lock is not held while it does. A failed save keeps the event for retry.
   Reply and reasoning fragments (`Event::streamed`) and composer typing are
   kept in memory and saved at most `CHECKPOINT_MS` (1 s) later, or with the
   next event that saves; they keep no receipt. Everything else saves at once.
   A crash can lose up to a second of streamed text or typing.
6. Anything that keeps an effect from its process settles in the conversation
   (`ProviderRuns::refuse`): a start fails its run with a readable reason, a
   refused Stop or answer is acknowledged as refused.
7. Window close sets `AgentLink::close`; the worker cancels runs, saves and
   exits. The application panel is the exception: when its window goes because
   a run opened a project, `Builtins::carry_agent` keeps the runs, the `Host`
   holds them, and the next application window shows them
   (`Builtins::application(.., carry)`). Dropping the carry cancels them.

Sign-in is `pm_agents::account`, on `pm-agent-account` workers. ChatGPT uses App
Server's `account/*` and `model/list`; Claude uses `auth status|login|logout` and
an `initialize` control request. Status drives the panel's connection and the live
rows in Settings › Accounts. Each provider's runtime owns its credentials.

Only the runtime says who is signed in; its absence never does. Since 2.0.9
releases bundle neither CLI, so an update (or a pin that moved) can leave a
profile whose sign-in is saved but whose runtime isn't here. A refresh then
downloads it again on its own (`Checking`, its bar and Cancel, "Your sign-in is
saved."), answers on an older pin's runtime meanwhile, and when the download
can't finish says why as `Unavailable` beside Try Again, never as signed out. A
saved sign-in is Codex's `auth.json`, or Claude Code's `.credentials.json`, its
`Claude Code-credentials-<sha256(config dir)[..8]>` Keychain item (attributes
only), or the `oauthAccount` it saved; no credential is read. Downloads publish
from the first request and Cancel ends a request npm hasn't answered.

Claude Code's browser sign-in hands Powermove its page: `auth login --claudeai`
runs with `BROWSER` set to a private hand-off script, Powermove opens the page
(Anthropic's own HTTPS hosts only) and keeps it in `Status::sign_in_url`, so a
browser that didn't open leaves Open Sign-In Page. Claude Code's loopback
listener finishes the sign-in. Cancel (`Accounts::cancel`) stops a sign-in or
download and signs nobody out; Sign Out is the only sign-out. Sign In Again
(`Accounts::sign_in_again`, a run said the sign-in expired) asks the provider
even while its runtime still reports the old sign-in.
Stop always reaches a live run and answers do while it lives, whatever the
account says now; the panel keeps a live run's conversation after sign-out.

The composer has Access, provider, model and effort pop-ups, filled from the same
workers. Access has no Full choice, because no consent alert exists. Question and
approval cards answer through their own buttons.

Composition-only runs differ from main on purpose. Main returns a structured plan
that the renderer applies. Here the run edits through its MCP session, limited to
`catalog::composition_names()`: `enabled_tools` on Codex, `--allowedTools` on Claude.

A click planned against an older surface revision lands if its target's subtree
is unchanged since (`Surface::unchanged_since`, mirrored in `renderer.ts`); keys
follow focus and land on their element as it is now. So Stop works while a run
streams, with no retry.

Proof is `builtins/src/agent_tests.rs`: real V8 panel, real kernel actor and a fake
provider over real pipes, for reply and reopen, Stop during a stream, question and
approval cards, pickers reaching the argv, sign-in, sign-out mid-run, and an
application run outliving its window. Its executable is `/bin/false`, so no test
connects a panel run to the app's MCP tools. Sign-in is proven from the
`panel.settings` command and, separately, from `SettingsModel.perform`; nobody has
clicked the rendered Settings button. No real provider has
run: `live-provider-check` is unexecuted, and the Claude model request is unproven
against the real binary.

Subagents and watches (`builtins/src/agent_tasks.rs`) follow main's
orchestrator over `ProviderRuns`; see p0-decisions (Agents lane). Proof:
`agent_tests.rs` (`a_delegated_task_runs_…`, `wait_mode_…`,
`a_watched_thread_run_…`, `stopping_a_run_…`) and `mcp/tests/agent_run.rs`.

Open:

- Provider `model` efforts aren't per model; the pop-up shows the provider's union.
- `Compatible` refuses at launch: no HTTP or Keychain host. Its parser and presets
  are in history (see agents-main.md). Computer access stays refused because no
  consent alert exists.
- Attachments refuse with an explanation.
- `INSTRUCTIONS` in `launch.rs` is a short stand-in for main's generated workspace
  instructions, and user skills aren't shared into the homes. User MCP servers
  are opt-in; see below.
- Project access has no OS confinement host for Compatible-only workspace tools.

## Your MCP servers (2026-12-17)

Settings › Agents › Use My MCP Servers (profile key `agentUserMcpServers`) is
off by default. Off, every run gets Powermove's MCP server and nothing else.
On, a Codex run also gets the servers in `$CODEX_HOME/config.toml` (else
`~/.codex/config.toml`), and a Claude run those in `~/.claude.json` (or
`$CLAUDE_CONFIG_DIR`), on Project and Computer access, and on Editor access
for Codex only. `user_mcp::load` reads them at each launch. It skips a server
turned off there or named inside Powermove's namespace, and starts none
itself. The row's subtitle counts what each app lists ("3 from Codex, 1 from
Claude Code"). The app counts at launch and again each time the switch changes.

A server that the harness reports as failed to start (Codex's startup status
or stderr, Claude's `init`) is left out of that harness's later runs until
Powermove restarts. The run that hit it still warns.

Aero and its sub-agents share the registrations loaded at launch. With the
switch off, `mcp` lists no personal servers and cannot call one by name. On
Project and Computer access, opting in loads Claude's configuration if present,
otherwise Codex's. Editor access never allows Aero to use personal servers.

Proof: `agents/tests/user_mcp.rs`
(`user_servers_stay_out_of_every_launch_until_turned_on`,
`fixture_provider_launches_receive_user_servers_without_starting_them`,
`a_server_that_failed_to_start_is_left_out_until_relaunch_for_its_harness`),
`user_mcp::tests::found_counts_what_each_app_would_pass`, and
`settings::agent_client_tests::your_mcp_servers_row_is_a_profile_switch_naming_what_it_found`.

## Project memory, sessions and one reply (2026-12-16)

**Project memory** belongs to the project: its document's `memory` notes
(`pm_model::memory`). Settings › Project lists and edits them, and Use Project
Memory turns them off. No global memory file exists. The kinds are goal,
constraint, fact, decision, rejected, feedback and open. `fact` (what footage
shows or says and where its beats are, names, brand values) is native-only, so
`mcp/fixtures/memory-native-catalog.json` replaces main's `project_memory`
description.

- Every process an agent run starts gets a PROJECT MEMORY block, read when it
  starts, whether it runs on Aero, Codex or Claude Code: a new send, a continued
  session, a direction that restarts the turn, a verification repair, a
  subagent and a continuation after its tasks. A live steer doesn't.
  `builtins::agent_context::memory_snapshot` reads the notes, their marks
  and their publication generation
  from the same snapshot, and `pm_agents::context::memory` writes the block.
  Its order is the newest goal, then rules, open work, facts, and decisions,
  feedback and turned-down ideas.
  Each section runs newest first, each note is one line and each line ends in
  its `[id]`. The whole block, heading and closing line included, stays within
  6,000 characters (counted as characters, not bytes). What doesn't fit is
  counted and left to `pm.project.memory()`. Resolved open work and notes
  without an id or text are left out.
- `context::with_memory` puts the block before the person's latest words (the
  USER REQUEST section before any pinned guide), or after a prompt that has none (Aero's, a
  subagent's task). The request the host keeps for recovery, repairs, Try Again
  and later turns never holds it, so a note removed or memory turned off since
  never comes back. The turn guard reads the person's words alone, never the
  block or headings inside the guide (`context::RequestSections`).
- A request that starts with `/<skill>` carries the skill's guide right after
  the person's words, before anything the host adds: the thread so far, memory,
  the composition. The host pins it where it builds the request from the words
  (`agent_host::asked`), never at launch, so nothing a run is sent later (a
  task's result, a continuation, a check) picks one, and a subagent's task
  never gets one. The request kept for recovery, repairs and restarts holds
  the guide. The guide is a section of its own (`skills::PINNED`), so the
  turn guard still reads the words alone, and Aero's Try Again from a steer
  keeps it with the request's files.
- Agents keep notes with `pm.project.remember({ kind, text, why })` in a script,
  which Aero routes as project › memory. They fix or drop a note with
  `{ operation: "update" | "remove", id }`. `agent/instructions.md` says what's
  worth keeping. The call's trace reads "Remember: <text>".
- A turn that kept notes shows a Remembered row under its reply
  (`present.ts` `rememberedNotes`). The row opens Settings › Project. It
  lists the notes by id as the turn left them: a note updated later reads as
  updated, and a note removed again isn't listed.
- A row reads what its call did from the whole reply, never from the excerpt
  it shows, which is cut at 600 characters (1,000 for Aero). Each harness
  attaches `trace::effects` to the call's tool-end event, for Powermove's own
  tools only: Codex names another MCP server's tool `mcp__<server>__<tool>`,
  only `mcp__powermove__<tool>` exactly is Powermove's (a user server can't
  take that name in any case, nor one inside it like `powermove__aux`,
  `user_mcp::load`), and a row saved before calls said what they did is read
  only for Powermove's. For a script, that is whether
  it succeeded and changed the project, its first 24 calls as its trace words
  them, its call count, its Undo, its error and failing call, and the notes
  it added, updated or removed. For a `project_memory` call, it is the note
  it changed. So a `pm.watch` script reads as "Watched IMG_6475.MOV
  0:00–0:10 · 31 frames · with sound", not "Edited the composition". A script
  that changed nothing is summarised as "Kept a note", "Watched footage" or
  "Inspected the project".

**Sessions.** A thread's next run continues the provider session that saw its
latest run. It no longer starts from zero on every message.

- A Codex or Claude Code run's session is kept for the thread once the run
  settles (`agent_completion`'s `keep_session`), never when it is only
  reported: a run stopped, failed or still starting keeps none. The record
  (`agent_host::KeptSession`, in the shipped
  `session-v2[-provider]-<authority>.txt` beside the thread's workspace) names
  the session, the run that settled in it, marks of the notes it was sent
  (`context::memory_marks`), the sign-in it ran under
  (`workspace::sign_in_mark`) and the file it was kept in, so a record moved
  into another provider's or access's place never continues. The notes include
  those its continuations after its tasks were sent (`Tasks::take_exposure`)
  and every note the project held when its turn ended, which it may have read
  or kept (`agent_completion::poll`). If project metadata changed while the
  provider could read it, the host cannot account for every version it may
  have seen through the tools. It discards the session, even when the
  launch and finish snapshots contain the same notes.
- The next run continues it only when that run is the thread's latest
  (`Session::previous_run`: the run admitted before, saved as `previousRunId`
  even when it left no row), every note it was sent is still the project's
  unchanged and memory is still on, and nobody has signed the provider out or in
  since. Anything else, an older record or one put back by hand included,
  starts a new session from the thread's history. `thread_session` deletes the
  thread's other session files, because they never saw this run.
- Sign Out, and a sign-in as someone new, forget every session the profile's
  threads kept for that provider and move its sign-in mark
  (`workspace::sign_in_changed`, called from `account.rs`). The selected
  session carries the mark it was validated against. If it moves before
  the worker spawns the provider, the process starts with the whole request
  instead; a run cannot keep a session after its mark moves.
- A recovery launch forgets the thread's sessions and keeps none. It asks the
  saved request again with what the turn was told on the way: each direction
  it was given, live or by restarting it, is saved with that request in its
  parts, its words, files, targets and images (`context::Told`,
  `Panel::host_accepted_direction`, `nativeRunRequest.directions`), never
  read back out of a prompt, and asked again as NEW DIRECTION. A direction
  that restarts a resumed turn joins them. Each is saved with its message
  before it goes in, so the app stopping at any point leaves the two
  agreeing: one from the host has its message settled in the same save
  (`ProviderRuns::steer`), and one from the composer, still "steering" when
  the app stopped, reads as sent when the project reopens
  (`ProviderRuns::steer_live`, `Panel::load`). One the run refuses is taken
  back by its message, never by its words, which a later one may repeat.
- A direction to Codex counts as taken only once the App Server takes it:
  its reply waits for `turn/steer`'s answer, and a refusal, a timeout, a stop
  or the turn ending first all read as not taken, so a composer direction
  waits to be the next turn instead of reading as sent and being dropped.
  While a reply waits, the transport reads on past a full mailbox (the panel
  reads no events until then). Before the App Server is ready, the startup
  fallback carries every direction, so those are taken at once
  (`codex::Client::take_steered`, `transport`).
- A direction the run refuses waits until nothing else is in flight, then
  restarts the turn with the newest direction, which carries every one
  before it; the new process is checked and repaired as a turn of its own
  (`Coordinator::restarted`). When that restart fails, the person is told to
  send the refused ones again: their messages read as not delivered, saved
  at once, and neither the recovery, the turn's next restart, its repairs
  nor its tasks' continuations ask them (`Panel::host_refused_direction`,
  `ProviderRuns::take_settled_directions`, `Coordinator::restore`,
  `Tasks::restore`). What the host keeps of the request goes back to before
  them, and the directions the run did take there are asked with the words
  it took live (`ProviderRuns::live_directions`), which a repair and a
  continuation after the turn's tasks both say again. The host keeps one
  copy of the request per run while directions are in flight, none after.
- A direction the run can't take never reads as the run's reply: the
  person's message says it wasn't delivered, one sent from another thread
  (`thread_send`) too.
- A saved request is part of its thread, and a project saves every thread in
  one 32 MiB store. A file's text over 16 KB is saved as the path it was
  written to in the run's workspace, text files included, and a recovery
  reads it back into the request, so a run that can't read files (Claude
  Code or Aero in Editor) gets it (`context::kept_file`,
  `context::restore_file`): every file together within 12 MiB
  (`RESTORED_TEXT`), the request's own first, since the turn goes in one
  message and Claude Code takes 32 MiB at most. Past that, a file is given
  by its start and a note saying where the rest is, and one edited since
  the turn was given it is read as it is now, with a note saying so. A
  recovery refuses when any file or image it names, binary files included,
  is missing, outside the thread's workspace or a link; a file is checked
  as it was opened, so nothing put in its place after the check is read
  (`context::open_inside`). A direction's words are kept to 256 KB, and of
  the directions the request keeps the newest that fit 1 MiB, counted only
  once the run has answered them, so one it refuses never costs one it
  took its place; the recovery says how many it left out
  (`directionsDropped`).
- A direction that restarts a finished turn waiting on its checks drops that
  check; the new process is checked, repaired and kept as itself
  (`ProviderRuns::steer` returns whether it restarted; `Coordinator::directed`).
  Once the host has settled the turn (its checks passed, its session kept,
  `ProviderRuns::releasing`), until its completion is saved, a failed save and
  its retry included, a direction never restarts it or reaches its process, from
  the composer or another thread: it waits to be the next turn. Stop and the
  window closing leave its result as it finished. A turn stopped after its
  checks passed keeps no session. The completion is told to the host (settled,
  notices, sessions) only once it is saved, so a retry never tells it twice.
- `thread_send` says where a direction went as its dispatch left it, under the
  same lock (`agent_host::Delivery`): `delivery: "queued"` with no `runId` when
  it waits to be the next turn, else `live` with the run that took it. A
  direction that never reached the run is an error to the caller. Composition
  editor runs keep no session and continue none.
- Aero keeps a thread in its own journal. The host records marks of the notes
  each of its processes was sent, the record open from a turn's launch
  (`agent_host::aero_memory_sent`; a launch that can't save it doesn't start),
  and, when the turn settles, those the project held then and those its
  continuations were sent, the record closed (`aero_memory_ended`, from
  `Tasks::poll`), in `aero/memory/<session>.json` in the profile, written
  whole and synced (`runtime::atomic_write`); no notes is an empty set. Before
  a turn whose journal holds a note since removed, changed or turned off, or
  whose record is missing, unreadable or still open (its turn never ended
  here: the app quit, or its end couldn't be saved), the journal's
  conversation is forgotten under its writer lock
  (`aero::forget_history`: the core's events, checkpoint and images, the host's
  journal files, and review and sub-agent sessions). The tools' drafts and
  stage stay. The turn then starts a new conversation, as a thread's first
  Aero turn does, with the thread so far after the person's words (EARLIER IN
  THIS THREAD, a host section).
- A direction restart, a continuation after tasks, and a task's next Aero
  process also check those marks before reopening the journal. They can use an
  open record from the same turn, but if its notes no longer match or its
  document's metadata generation moved since launch, they
  discard the conversation and use the supplied request and directions.
  A turn that could have seen an unaccounted-for note leaves its record open.
  Codex and Claude task continuations and direction restarts start fresh.
  Codex's legacy CLI fallback also drops its session when project memory
  changes, and sends the current notes with the request and directions.
- Each request an Aero run is launched with is an input of its own
  (`<run>-prompt-<hash of the request>` in its journal). The host launches a
  run again with new words: a direction that restarts its turn, a
  continuation after its tasks, a task's next turn. Only the same request
  launched again runs the input it stored.
- Try Again can pick up a failed Aero turn's accepted directions only when
  the panel identifies that failed run. A new message never takes a retry
  simply because it uses the same words.
- A continued run (`launch::Resume`) gets this request with its observation,
  without the thread history. Codex Project and Full access threads are no longer
  ephemeral, so the next run resumes them with `thread/resume`. If Codex no
  longer has the thread, a new thread runs the whole request with its history
  (`codex::Run::fresh_prompt`). Claude Code resumes with `--resume <id>` only
  when the transcript is in the run's config home
  (`projects/<cwd>/<id>.jsonl`) as a plain file and holds a whole message of
  that session in its first 8 MiB; an empty, cut-off or linked transcript
  doesn't count. Otherwise the run starts a new session from the history.

**One reply.** A turn ends on one reply, and host checks never add a second
(`builtins/src/agent_completion.rs`).

- After an editing turn, Powermove runs its checks: media, extensions, window
  health and the interface gate. Captured frames alone never start another pass.
- When checks fail on changed work, the run's own session continues, for at most
  three passes. Each pass gets a POWERMOVE CHECKS brief naming what failed
  and the current project memory. Interface work also gets the real window. A run with no session to
  continue starts a new one with the original request, and so does one whose
  session was sent a note since removed, changed or turned off, or whose
  provider won't resume it after all (Codex's `thread/resume`, Claude Code's
  transcript check). That request also carries, as NEW DIRECTION, what the
  person said as the turn ran, with its images
  (`ProviderRuns::live_directions`), which only the session had heard.
  Nothing is repaired when the provider was signed out or into another
  account while the checks ran. The repair's reply replaces the earlier one:
  the reply is only the rows that say the turn's answer whole (`activity.rs`
  `reply_rows`, `present.ts` `trailing`). Whitespace within a message is
  significant; only separators between streamed messages may differ.
- Checks that still fail after the last pass become one quiet line on the
  result: "A check didn't pass: Final frames: render failed. Your edits are
  kept."
- Each provider message streams into the live reply verbatim. Messages the
  provider separates never run together, and the answer's end closes the live
  text row (`panel-agentpanel/src/activity.rs`).

## Perception: pm.watch (2026-12-16)

`pm.watch(of, { start, end, fps, width, sound })` watches a span the way a
person does. `of` is a clip (composition time: its own picture and sound where
it plays), a media file (source time) or `"composition"` (its rendered frames
and its mix). The frames and the sound come back with the script's result, and
the script gets a summary (`Watch` in api.d.ts). `mcp/src/watch.rs` plans the
span and packs it. The app's `EngineHook::sound` (`span_sound` in
`app/src/mcp_services.rs`) renders the sound.

- **Frames.** Without `fps`, a watch takes the fastest of 3, 2, 1.5, 1, 0.75,
  0.5, ⅓, ¼, ⅕ and 0.1 fps whose frames fit: a 9 s clip is 27 frames at 3 fps,
  a minute is 45 at 0.75. Frames are 768 px on the long side (OpenAI's video
  reads hand GPT-6.3 Astra 768×432 frames) and JPEG at quality 82. GPT through
  Codex gets each frame as one image after a line with its time, at most 48 a
  watch. Claude and Aero get four frames to a contact sheet, each cell stamped
  with its time, at most 32 frames on 8 sheets a watch: Claude takes 100
  images a request, history included, and Aero opens 8 at once (a tool result
  carrying more opens none of them, so `aero/images.rs` attaches at most 8
  and says how to open the rest). Frames are rendered or decoded 16 at a
  time, a composition's several frames in one warm engine child (its
  effect shaders compiled and its media opened once, not once a frame).
- **Sound.** The span's sound comes as one 16 kHz mono 16-bit WAV (an MCP
  `audio` block after the frames), at most 120 s a watch. It is the
  composition's mix through the app's offline mixer, one clip's own voices
  (its gain, fades and effects, with the master off), or a file's heard
  streams (at its Interpret Footage rate, as its picture plays). With it
  come the voices the mixer plays in the span (`Sound::voices`): for each,
  the media second it plays at each second of the span, from the mixer's
  own evaluation, so switched-off, unsoloed and grouped-off clips, clips in
  precompositions, speeds, remaps and conformed rates read as they sound.
  Whether sound is handed back is the mix's to say: a mix that sounds where
  the mixer names none of its clips is still heard, and `transcriptNote`
  says which clips sound there couldn't be told. Every watch also measures
  where speech is (the transcriber's voice check), where music is (its
  music detector, reaching over a bed's steps that are music, so a bed
  reads from its first note), where silence is (under −50 dBFS for half a
  second) and the BS.1770 loudness.
- **Who hears.** `pm_agents::hearing` decides from the run's provider and
  model; the launch grant now carries the model. Codex 0.169 turns MCP audio
  into `input_audio` and leaves it out for a model without audio input, so a
  Codex run always gets the sound. GPT-6.3 Astra and later Astra models hear.
  Codex's own model list outranks the name: once the account has read
  `model/list`, a model listed without `audio` in its `inputModalities` does
  not hear (Codex puts a note where the sound was), so its watches wait for
  the transcript. Only that list says a model hears for sure: before it is
  read, and from a sign-out or a new sign-in until it is read again, a
  model that hears by name gets the sound and the transcript, as Codex's
  default does, since Codex's run may be without that list too.
  Claude models and the API-connected link take no sound. Aero carries no
  watch's sound (`AERO_SOUND`): its GPT-6.3 Astra hears source footage in its
  own media reads instead (`read_media` and `video_read`, see
  [aero-inference.md](aero-inference.md)), and a watch of the edit hands it
  what was said.
- **One way per harness.** Codex (any model; GPT-6.3 Astra hears) and
  Claude Code watch everything with `pm.watch`: the composition, a clip
  where it plays, an imported file, an attached recording by its path.
  Aero's GPT-6.3 Astra reads source footage, imported or attached, with
  OpenAI's native `video_read` (opened by `read_media`, which also plays
  audio files), and checks the edit as it plays with `pm.watch`
  (`pm_agents::media::AERO_GUIDANCE` says so in its prompt). Only Aero's
  Astra runs get the scoped reader (`agent_reader`), including subagents and
  continuations, which also read the attachments their root was given. A client Powermove
  didn't launch is known by `initialize`'s `clientInfo`, which the stdio
  bridge forwards to the running app.
- **What was said.** A model that doesn't hear, or may not (Codex on its own
  default model, or on one its list hasn't confirmed), or is handed only part of the span's sound, also gets the
  span's transcript: each voice's words where it plays them (a word a remap
  plays twice is said twice; media rushed past or held says nothing). Only
  what the voices play is read (a window of each file, a second either
  side), at most three reads started a watch, those heard longest first;
  the rest come only when already kept. Reads are kept per file fingerprint
  and window (`KEPT_READS`) and made by the app's speech service (this
  Mac's model, else the cloud), waited on at most 20 s and never past the
  script's time; one still being read keeps going for the next watch. Agent
  transcriptions run two at a time (`agent_speech.rs`); a running job is
  never dropped from the jobs an identical call joins. Media that plays only
  some of its audio tracks isn't read (its transcript reads the file's main
  track), and a span shorter than the voice check's 1.6 s window is never
  called speechless. Only the media the watch froze is read: media relinked
  after the watch began isn't transcribed for it (the speech service also
  refuses a file other than the one frozen), and the transcript says why. A
  clip silent in the cut (muted, its sound off) whose file sounds where it
  plays says so, with what its file says there, unheard in the cut. Transcription never fails a watch: `heard`
  (`"sound"`, `"transcript"` or `"nothing"`) and `why` say what reached
  the model.
- **Caps.** One script's watches hand back at most 96 frames (48 on sheets,
  at most 12 sheets, which share pm.show's 16 images), 240 s of sound and
  40 MB of pictures and sound; one watch reads at most 10 minutes. What is left out is said in `left`. Twelve sheets (at most
  about 1,500 tokens each to Claude) fit Claude Code's default 25,000-token
  tool output with room for text; Powermove's own runs raise it to 64,000
  (`MCP_OUTPUT_TOKENS`). Codex charges a tool result's text and audio, in
  order, against the same 64,000 tokens (`tool_output_token_limit`; 10,000
  on a model's default) and lets images through; audio costs 10 tokens a
  second, so 240 s is 2,400, and past the budget Codex drops the sound and
  says so.
- **A conversation's sound.** OpenAI refuses a request carrying more than
  64 MiB of decoded sound, earlier turns included, and Codex 0.169 doesn't
  recover from that. A conversation's watches hand back at most 12 minutes
  of sound; later ones give what was said, and `why` says so. The host
  keeps the count per thread in its own profile (`watch-heard/`, never the
  agent's workspace; a link there is replaced, not followed), shared by the
  thread's runs and connections. A watch takes the seconds it packs as it
  packs them, and they count as heard (and are kept) once the script's
  result hands them over. What a watch took and doesn't hand over goes back
  to the conversation it was taken from, also once the run has ended, so
  two watches at once never pass the cap, and one still drawing or waiting
  holds none of it.
- **Gates.** A watch is checked as every call is (the script's time, the
  run's grant, Pause), and its engine work stops when the script is stopped
  or runs out of time: a frame's render or decode and the wait for a
  window's extensions, not only the gaps between batches, and the sound
  between blocks. Cut off by the script's time, a watch hands back the
  frames drawn by then, marked `partial` (`left` says how many weren't),
  and no sound; cut off by its run ending (Stop, the grant taken back) it
  fails, as before, since nothing reaches a run that ended. With
  Composition-only access no media read takes a file by path ("No shell,
  files or web").
- **Trace.** The call's row reads "Watched IMG_6476.MOV 0:00–0:09 · 27 frames ·
  with sound" (`settled_label` in `runtime-v8/src/script.rs`).

**pm.review and transcription.** Transcription that fails no longer fails the
review. The checks on words are left out and said in the verdict and in
`unchecked`, and joins that couldn't be heard are said as that; a stop or
the script's time still ends the review. Each file's words are read once a
review. A review of some joins (`joins`) counts what it finds at the times
asked even when they couldn't be heard. When Powermove Cloud's speech provider refuses (its 401, 403 and
429 come back as 503 `transcription_unavailable`), the message now reads
"Powermove Cloud answered but couldn’t transcribe right now (…)" instead of
"couldn’t be reached" (`Refusal::Unavailable` in `transcribe/src/cloud.rs`).
This Mac's model stands in as before.

The sections below are older dated notes.

`apps/native/crates/agents` is `pm-agents`, a Linux-testable Rust service library.
Reference: tag `v1.2.0`, commit `07ed5fa17ee640659cb075f9cad1af2095011d60`.
This adds the provider protocol, worker, storage and workspace boundaries; it does
not claim that the native application is already wired to them or cutover-ready.
No Electron code is pruned: its consumers still exist.

## Architecture and entry points

- `transport::spawn(ProcessSpec, Machine, initial)` returns immediately with a
  handle. Spawn, pipe IO, timeouts and reaping run on workers. `Handle::send` uses
  `try_send`, returning a saturated action intact; `try_event` never waits. Queue
  limits are 128 actions, 256 events, 32 reader chunks and 32 outbound messages.
  A separate stdin writer keeps a stalled runtime from blocking cancellation.
  A full event queue pauses reads from the runtime until the panel catches up.
  The worker keeps pending events in order, accepts Stop and enforces provider
  deadlines throughout the pause. It releases pending action receipts before
  waiting to deliver final events after the process exits.
- `codex::Client` is a deterministic App Server state machine. It initializes with
  the shipped experimental question capability, sends `initialized`, starts an
  ephemeral read-only editor thread, starts/steers/interrupts turns, multiplexes
  request IDs and scopes notifications to thread/turn IDs. Project and Full
  access threads are kept, and a panel thread's next run resumes them (see
  Sessions above). Editor runs carry bounded history instead.
  Client RPC timeouts are 30 seconds; turn timeouts are one hour.
  Codex sees and hears footage with `pm.watch` (below), the edit and its
  sources alike, attachments by path; it gets no dynamic media tool.
- `claude::Client` handles stream-json, structured results, streamed-tool updates,
  stream/full-message deduplication, retry and compaction housekeeping, stdio
  `can_use_tool`, `AskUserQuestion`, control cancellation and held approvals.
  Replies use the original question text as the Claude answer key. Finishing or
  cancelling a run denies outstanding control requests and closes stdin.
- `codex_exec::{Options, Client}` retains the autonomous CLI route: native binary,
  permission profiles, supervised versus auto-review approvals, literal argument
  boundaries, image paths, provider session handles and display-field filtering
  of structured answers. `Machine::CodexExec` consumes the private result file
  after a successful child exit, using a bounded no-follow regular-file read.
  Failed resume is eligible for retry only before observed provider work; the
  application coordinator must decide and issue that retry.
- `approvals::Authority` requires fresh Computer consent. Claude Project runs ask
  under both approval modes because Claude has no automatic reviewer. Editor
  stdio permission requests are denied except user questions. An allow-for-run
  choice is in memory and expires with that run. Codex editor App Server threads
  remain `approvalPolicy: never`; unsupported server requests receive -32601,
  and MCP elicitation receives the shipped decline payload.
- `conversation` preserves the original brief and separate recent/decision
  context budgets, with durable message positions for explicit thread reads.
  Its excerpts and full-message text are compared against the unmodified frozen
  thread module; archive bytes are never replaced with a model summary.
- `persistence::Threads` reads/writes the exact logical store families
  `agentThreads.<project>` and `agentAttachment.<attachment>`. Its `Store` trait
  belongs on the kernel actor; no second library writer is created. Payloads
  publish before archive references, with immutable-ID conflict checks. Opaque
  fields, drafts, conversation, controls, provider/run/orchestration state,
  resume data and missing-payload markers survive. Unrecognized archives are
  refused unchanged. Thread removal archives the complete record. No GC runs.
- `workspace::Workspace<Host>` dispatches the seven compatible workspace tools:
  list/read/write, command start/status, compile and complete. It enforces the
  shipped limits (8 MiB reads, UTF-16 paging, 1,000,000-character writes, four
  active background jobs, ten-minute command ceiling). It stops jobs before
  validating/publishing completion. App-only context refuses timeline commands.
  Descriptor-relative file access rejects symlink escapes. File replacement
  atomically exchanges the displaced inode, then moves it into main-owned state;
  a durable path/staging receipt records crash recovery. An exclusive new-file
  rename never overwrites an arriving file. Archive and
  workspace must share a volume. A failed archive move leaves the original in
  workspace staging for recovery. Freshly consented Computer access permits
  explicit external paths. Symlink file paths are conservatively refused.
- `workspace::{session_path, read_session, write_session}` retains the shipped
  `Agent State/<safe-project>/threads/<thread>/session-v2[-provider]-<authority>.txt`
  spelling (ChatGPT omits the provider suffix). Replaced handles are archived.
- `runtime` installs reviewed exact npm packages, never a mutable `latest` tag.
  `bundled_pin` uses reviewed public npm archives: Codex 0.178.0 and Claude
  2.1.334, both macOS architectures. The HTTPS adapter uses system curl, disables
  curl configuration, supplies no auth and streams downloads. SHA-512 SRI,
  metadata/version and tar header/path checks precede native executable probing.
  The native vendor tree retains code-mode/voice helpers, the search
  executable and shared libraries; no npm, Node launcher or Chromium ships.
  A synced version tree is activated through an atomic symlink; discovery reads
  its embedded receipt, surviving a crash before legacy metadata publication.
  Previous versions and failed staging trees are retained. OAuth homes are not
  arguments to the updater. No runtime login/logout or credential copying occurs.

Each state machine can be driven without process IO, a screen, JS or a UI. The
worker handle exposes run IDs, questions, sessions, progress, notifications and
terminal results. Kernel/tool mutations must still go through the existing
kernel actor and Rust MCP host; provider traffic grants no direct document lease.

## Protocol conformance evidence

The wire client builds JSON at its boundary for the subset captured from the
Codex 0.159.1 App Server protocol: for example, the tag omits text_elements on
text inputs. That omission is replayed as shipped; no provider protocol is
guessed from a newer SDK.

`capture-oracle.cjs` uses `git show v1.2.0` and TypeScript 5.9.3 to execute the
unmodified TypeScript client/parser methods with injected fake processes. It uses
synthetic requests from the shipped test patterns, the shipped Claude shell
fixture and the shipped Codex recorded NDJSON. No account, user profile, live
provider request or private project participates. Temporary App Server paths are
normalized to `/workspace/agent`; object property order is immaterial. The script
records inbound/outbound JSON, user control actions and expected trace/progress/
result events. A second fixture process replays the wire frames over real pipes.

| Transcript | Compared observations | Result |
|---|---|---|
| Codex happy | initialize/start, input, streamed answer deduplication, result | Identical |
| Codex question | held request/answers, ID collision, elicitation decline, unsupported request | Identical |
| Codex steering | exact `threadId`/`expectedTurnId`/input shape and final result | Identical |
| Codex cancel | exact interrupt and cancelled result | Identical |
| Codex compaction | compact start/end, reroute progress and final result | Identical |
| Codex async question | question card, hidden duplicate prose, final answer | Identical |
| Codex tool catalog | command/file/search/MCP/dynamic/media-subject/sleep/collaboration/image/error rows | Identical |
| Codex retry | warning/error deduplication, resumed progress and reasoning | Identical |
| Codex shipped exec NDJSON | progress, trace, structured-field filtering, duplicate session handling | Identical compared events |
| Claude stdio control | AskUserQuestion answer by original text, deny, unsupported control | Identical |
| Claude shipped stream | thinking/tool/text updates, full-event deduplication, structured output | Identical compared events |

Eleven transcript tests compare every recorded outbound value and every recorded
trace/progress/result in order, rejecting leftovers. Session/unknown-notification
inspection is additive and tested separately. Conformance is bounded to these
fixtures; it is not a live-runtime or whole-agent certification.

Intentional differences from shipped behavior are tested: retaining removed
threads; retaining unavailable payload markers; immutable attachment conflicts;
preserving unknown/malformed archives rather than filtering records away;
keeping old runtimes instead of pruning; reviewed pins instead of mutable npm
latest; refusing unsafe symlink file paths; atomic archive of replaced files;
discarding the entire oversized line; Unicode-safe excerpt boundaries; and exactly one terminal result when a
cancelled turn/start later times out or the process exits. None is described as
an identical observation outside the transcript set.

## Decisions and selecting rules

| Decision | Selecting rule |
|---|---|
| Preserve the two Codex routes and exact captured provider shapes | N3 authored intent; N4 retain provider workflows |
| Generated serde types retain omission/null and experimental fields | N3 correctness; N7 inspectable protocol boundaries |
| Independent state machines plus bounded process workers and stdin writer | N1 cancellation/backpressure; N7 headless; N8 main thread never waits on JS |
| No Node/Chromium dependency in the crate or installed runtime path | N8; npm metadata is only a distribution format for native executables |
| Keep context excerpts separate from lossless archives, retaining original briefs and user decisions | N3/N4 authored intent; no destructive model summary |
| Keep kernel persistence and mutation admission behind explicit host traits | Single-writer architecture; N3/N7; no bypass through agent code |
| Computer consent is fresh; approvals do not survive run end; Claude auto still asks | N3 shipped authority semantics; N4 no increased authority on reopen |
| Archive removed threads/replaced files/handles; immutable payloads; refuse malformed archive writes | N4 never lose user data; N3 retain exact authored and unknown data |
| Private result/session state remains outside an agent-writable workspace | N1/N3 main-owned authority and resume identity |
| Pinned npm SRI, native-only extraction, atomic activation, retain prior trees | N1/N2 robust update; N4 archive rather than delete; N8 |
| Do not prune Electron consumers or edit shared workspace files in this lane | Prune rule; explicit lane ownership |
| Do not reproduce oversized-line suffix parsing or duplicate cancellation results | Quirk policy and N3: no evidence of authored intent for either defect |

## Running checks

The owning lane cannot change `apps/native/Cargo.lock`. Its copy under `agents/`
adds only the `pm-agents` package entry; all existing resolutions are unchanged.
The pinned Cargo 1.96.1 supports alternate lockfiles behind a Cargo-only unstable
switch. `scripts/check.sh` sets that switch and runs the actual native workspace:

```sh
source /workspace/.tools/activate.sh
cd /workspace/powermove/apps/native
crates/agents/scripts/check.sh
```

This runs `cargo test --locked -p pm-agents`, strict Clippy for all crate targets
and `cargo fmt -p pm-agents --check`, without changing the shared lockfile. The
switch does not enable experimental language features in shipped code. After the
workspace owner adds the new package entry to the shared lock, ordinary locked
commands need no switch. Python 3 is required only for fake-runtime pipe tests.
TypeScript/npm are required only to regenerate reference evidence, not to build
or run pm-agents. To regenerate, install TypeScript 5.9.3 and Codex 0.159.1 under
`work/oracle`, then run
`capture-oracle.cjs`; all retained inputs are public synthetic fixtures.

Verification on Linux: **87 Cargo tests pass** (11 transcript, 4 conversation, 10 persistence,
32 protocol, 12 runtime, 6 process transport, and 12 workspace). Strict Clippy (`--all-targets --no-deps -D warnings`),
crate formatting and fixture regeneration checks pass. No existing crate source
or shared lockfile is modified. All four pinned macOS Codex/Claude tarballs were also
SRI-verified and installed on Linux using a Mach-O-header-only injected probe;
44 Codex and 4 Claude public package headers per architecture are recorded in `runtime-layout.json`.
Native helpers, search, shell and voice paths survived extraction; no executable
was launched. `capture-runtime-layout.py` and `verify-runtime-archives` reproduce
this check.

## Integration and macOS gates still open

Changes requested outside this lane:

1. Workspace owner: add the 12-line `pm-agents` package entry from the lane
   lockfile to `apps/native/Cargo.lock`. The existing `crates/*` glob already
   discovers the crate. No shared dependency version changes are needed.
2. Kernel/application owner: implement `Store` on the actor's logical library
   read/write path; serialize archive ownership and drive durable session events.
   Wire loaded threads, orphan attachments, interrupted runs and archived thread
   views into the native application. No direct filesystem library writer is
   supplied here.
3. Rust MCP/workspace host: implement `Host` with macOS OS-enforced Project command
   confinement, process-family cancellation/draining (including escaped process
   groups), compiler/API-pack staging, extension publication/change-history,
   artifact import and their existing kernel transactions. Linux tests inject a
   deterministic Host; this crate never substitutes an unrestricted Project shell.
   The provider process transport kills its own process group, not arbitrary
   escaped descendants; whole-family draining remains this host's responsibility.
4. Shell/application: launch workers with discovered bundled/updated native
   binaries and the existing isolated runtime homes/user-resource configuration;
   drive approvals/questions and explicitly consented Computer runs; route session
   updates, notifications, runtime update progress and resume failures. Normal
   cancellation should complete before dropping the worker handle.
5. Compatible HTTP provider owner: attach the workspace tool dispatcher to the
   native compatible-provider streaming client and native Keychain secret service.
   No OAuth/provider secret store is read or migrated by this crate.

On macOS verify both architectures' Mach-O package layout, signatures and
hardened runtime launch; signed isolated homes and preserved runtime-owned auth;
real pinned App Server and Claude stream/control protocol and automatic
compaction; `/usr/bin/curl` under app distribution/network conditions; sandboxed
commands and full descendant draining; `renameatx_np` swap/exclusive behavior,
same-volume archive recovery and durability under process kill; kernel lock,
attachment/media closure and rollback; and shell progress/question/approval UX.
No GPUI, AppKit, WebKit, Metal, Keychain or real account was exercised on Linux.

## 2026-11-04 — ordered delivery, history and ordinary-run watches

This section supersedes the earlier alternate-lockfile setup. The integration
base already contains the `pm-agents` package in `apps/native/Cargo.lock`.
`crates/agents/scripts/check.sh` uses ordinary locked workspace commands. There
are no new dependencies or lockfile resolutions in this change. The old
lane-owned lockfile remains historical evidence, with no active check consumer.

`delivery::{Surface, Queue, Delivery}` provides a bounded, actor-owned FIFO.
Each admitted batch receives monotonic sequence numbers. Saturation returns the
entire `Effects` unchanged, with no sequence consumed. Dispatch order is outgoing
messages, the original event order, then stdin closure. The process worker uses
that same ordering function. A wire enqueue is not a provider acknowledgement;
interruption completion is fenced by the RPC response or its bounded failure.

The typed boundary separates frozen callbacks from native inspection. Codex and
Codex-exec session identities, Ready, Stopped and unknown notifications remain
Inspection deliveries. Claude's session callback remains a Callback, matching
its tagged parser. Every event is retained. The existing native process handle
continues to expose all events; consumers opting into the compatibility boundary
must use the typed adapter and retain its inspection deliveries. This is an
application integration API, not a claim that the shell already consumes it.

`history::{Receipt, publish, read}` stores exact native event JSON in the existing
thread archive's additive `nativeRunEvents` field. A receipt's source/run and
sequence are immutable; retries are idempotent, reordered/conflicting receipts
fail atomically, and compaction does not replace earlier messages or decisions.
`Threads::update` validates and durably publishes a candidate before changing
its in-memory view. Failed publication acknowledges no event. Archive removal
retains these receipts with the entire thread. Unknown fields are preserved;
unrecognized history shapes are refused unchanged. Wire entries can create gaps
in receipt sequence numbers without making event order ambiguous.

`monitor::Monitor` ports the frozen ordinary-thread monitor behind a supplied
clock. It retains run/project/thread identity, progress, question/wait state,
terminal summaries and the 30-second announced-but-never-started timeout.
Run-specific watch leases enforce project ownership, reject cycles and support
idempotent release, including duplicate edges. Watching an older run never
switches to a later turn. It has a 32-watch-per-parent limit. At 512 retained run
records, admission refuses more work until the host explicitly archives a
terminal, unwatched snapshot. `archive_terminal` invokes the host's durable
archive operation before retiring that in-memory entry. The host must retain
its immutable run-ID index and serve archived reads; no silent pruning or GC is
provided.

Concurrent Codex initialization, broadcast progress and shutdown now use run
admission order, rather than lexicographic map order. Held questions retain
arrival order. For an identified active turn, cancellation sends interruption
first, refuses further answers/steering, and settles held questions and the
terminal result after interrupt settlement. The early-turn cleanup tombstone
still prevents a late `turn/start` reply from leaking work or a second result.

Decisions and selecting rules:

| Decision | Selecting rule |
|---|---|
| Make callback/inspection channels explicit; preserve every native observation and keep the original strict gate | N3 exact compatibility boundary; N7 inspectability; no filtered claim of whole-service identity |
| Atomic FIFO batch admission and one worker dispatch order | N1 bounded backpressure; N7 deterministic headless driving; N8 no JS/main-thread wait |
| Preserve run/question arrival order and fence cancellation on interruption | N3 authored request ownership and sequencing, demonstrated by tagged execution |
| Publish lossless event receipts before acknowledging them; retain opaque fields and archived history | N4 no lost data; N3 exact authored decisions and compaction history |
| Refuse capacity overflow and require durable archival instead of the monitor's automatic pruning | N1 bounded state; N4 archive, never silently delete |
| Canonicalize test temporary roots | macOS-safe root-owned `/tmp`/`/var` system symlinks; no Linux-only filesystem assumptions |

No visual surface, copy or interaction design was added. No new
`DESIGN-TODO(opus)` placeholder is required by these service-only changes.

## 2026-11-04 — durable task scope and combined result barrier

`orchestration::Scope` adds a provider-independent reservation/result state
machine. `Host` supplies actual provider/model selection and actor-owned durable
storage; this crate does not advertise provider availability. Its relative path
matches the shipped archive:
`Agent Tasks/<sha256(project)>/<sha256(project/thread)>.json`.
The storage adapter must compare the expected archive on the actor before
publishing, and reject stale scopes unchanged. The application must additionally
hold one execution lease per conversation, as the tag's `activeScopes` does.

The service validates requests and inherited identities, preserves the complete
parent request (project, planning, access, attachments and opaque context), and
returns typed Start/Cancel/Continue commands. It supports idempotent delegation,
immutable terminal results, parent ownership, four nesting levels, eight active
children and 32 tasks per root run. Reservation publication precedes any Start
command. Failed provider discovery or storage returns no Start and changes no
reservation. Saved nonterminal tasks reopen as interrupted without silently
restarting a provider. Unknown archive fields remain, and malformed/versioned or
scope-mismatched archives are refused unchanged. The 512-record/32-MiB bounds
refuse new work rather than pruning user history; the host needs an archive
rotation path for long-lived scopes.

`cancel` requests only the owned task and descendants; provider settlement is
required before the parent result becomes terminal. `stop` durably records the
root stop before returning cancellation commands. Independent ordinary threads
are absent from the task graph and are never stopped by these operations.
Terminal status reads acknowledge a result. Reading active status has no such
side effect, and waiting for children does not cancel them.

`after_turn_with_watches` joins child and run-specific watch results. It waits
for all pending work, then durably publishes a stable delivery ID and complete
untrusted result snapshots. `nativePendingDeliveries` is an additive archive
outbox; it survives a crash and preserves unknown result fields. The host must
idempotently accept that ID into the parent's durable history/continuation
outbox before calling `acknowledge_delivery` or `acknowledge_with_watches`.
Failed acknowledgement leaves the same delivery available for retry. Watch
leases are released only after durable acknowledgement. This intentionally
strengthens the tagged in-memory continuation handoff; it does not claim that
an unwired application already resumes work automatically.

| Decision | Selecting rule |
|---|---|
| Preserve tagged task fields, path, parent ownership, idempotency and inherited requests; prove the reservation boundary against the source | N3 authored intent; N4 existing task archives; N7 headless IDs |
| Require real provider selection and actor compare-before-publish; return commands only after reservation durability | N1/N4 prevent duplicate/lost work and stale overwrites; kernel single-writer architecture |
| Native durable continuation outbox with explicit, idempotent acknowledgement | N2/N4 improve crash behavior; N3 never silently mark undelivered results consumed |
| Root stop and descendant drain are separate from unrelated ordinary threads | N3 exact scope/authority semantics; N1 cancellation correctness |
| Retain interrupted/terminal/unknown records and refuse capacity overflow without GC | N4 archive rather than delete; N1 bounded state |

### Concrete integration still required outside this crate

The kernel/application owner must implement `Store` and orchestration `Host` on
the existing actor/archive authority, supply the real provider catalog, enforce
one active root per conversation and drive the supplied clock. The application
must consume Start/Cancel/Continue, retain workspace/session identity, route
child questions and approvals by original IDs, build the frozen continuation
prompt, persist/deduplicate deliveries and register the MCP adapters. Explicit
ordinary-thread launch/list/read/send/cancel, `task_send` live answer/steering and
provider reconfiguration, bounded wait scheduling, complete child-question
forwarding and external-MCP-root lifetime management are **not implemented by
this scope core**. No MCP tool is marked implemented by this lane.

The shell must opt into the typed callback boundary while continuing to consume
inspection events, and connect event receipts before acknowledging callbacks.
Final shell/kernel queue order, provider cleanup fences, real process restart
and automatic watch delivery remain integration gates. These changes stay within
`crates/agents/**` and the agents documentation; no kernel, MCP, shell, engine,
vendor, spike or Electron consumer is changed or pruned.

On macOS and with credentials, verify both pinned providers through the signed
app: questions and Project/Computer approvals, interruption success/error/timeout,
concurrent runs, reconnect/resume after a process restart, automatic compaction
with durable history, nested child cancellation/draining, watch/unwatch and
exactly-once accepted continuation delivery. Test actor/file durability and
runtime-owned auth/session preservation under process kill. Linux doubles and
source-derived recordings do not certify these behaviors, native UI or signing.

## 2026-11-05 — current-main native Claude launch

`claude_launch::Options` now builds and launches the native stream-json worker
against owner-pinned main `c7f46a05641b23944d3692c9d80f9677c7e1ef1d`.
Project Auto selects Claude Code's `--permission-mode auto`; supervised Project
uses `acceptEdits`; Editor keeps its denied shell/write tools; Computer still
requires fresh run consent. Requests reaching stdio remain user questions or
fallback approval cards. This supersedes the old claim that Claude has no
classifier. No runtime-availability flag or live-provider pass is inferred.

Three portable tests compare all arguments and stdin against **12 executions of
main's unmodified adapter**, verify pinned source/recorder hashes, and reject
missing instructions/schema/MCP maps. CLI JSON values compare structurally;
all flag positions and other argument bytes remain exact. The recorder injects
synthetic native/external MCP descriptors and instruction strings, so it tests
launch policy, not tool catalog availability or generated workspace instructions.
Regenerate with `node crates/agents/scripts/capture-main-claude-launch.cjs --check`
from `apps/native` after installing the existing `work/oracle` TypeScript package.

`cargo run --locked -p pm-agents --example live-provider-check` is an explicitly
opted-in editor-only credential check. See the example's `PM_AGENT_LIVE_*`
inputs; no key or transcript is copied or printed. It has not been run here.
The Mac must verify the pinned native CLI, isolated auth homes, Project Auto
classifier/fallbacks, supervised approvals, signed launch and both architectures.

Decision: use main's real classifier/argv and preserve the remaining stdio
approval boundary (A03, N3/N4); native subprocess/worker launch with no Node or
main-thread JS wait (N7/N8). No old consumer or runtime archive is pruned.
`DESIGN-TODO(opus)`: reconcile the old Access picker's Auto subtitle in
`design/panels/agent-panel.md` with main's Claude classifier; no new copy or
visual choice is supplied by this service change.

## 2026-11-05 — real process, panel and actor persistence path

`pm-panel-agentpanel::{runtime::ProviderRuns,store::KernelStore}` connects real
provider process handles to the existing thread model and attached kernel library
writer. Submitted intent persists before launch; checked machine acceptance and
interrupt acknowledgement are distinct; event receipts and panel projections
publish together; failed IO retains the exact pending delivery. Reopen marks
unfinished runs interrupted without automatic restart, preserves their old
status, and cannot restore Computer authority. The real-actor/real-pipe test
reopens and compares the entire durable archive.

See agents-cloud4.md for the integration APIs, decisions and
rules, exact outside-owned changes and A01–A10 remaining acceptance. This closes
portable service boundaries, not the missing application registration/renderer,
provider credentials, project-memory metadata admission or all of HANDOFF 9.
