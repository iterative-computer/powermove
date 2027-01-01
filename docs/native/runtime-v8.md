# JavaScript runtime

`apps/native/crates/runtime-v8` runs every script in the app: the built-in
panels, extensions, the v1 compatibility realm, agent scripts, the type checker
and the Svelte compiler. It uses rusty_v8 **152.2.0** and links no Node, browser,
UI, kernel or engine code. The shipped app and Store helper build it with
`macos-sandbox` against our own V8 archive and its matching bindings
(`RUSTY_V8_ARCHIVE`, `RUSTY_V8_SRC_BINDING_PATH`).

## Realms

`RuntimePool` belongs to one project window. `realm(kind)` starts a realm, or
returns the live one for that key:

- `V4Extension(id)`: one isolate per extension. Built-in panels are v4
  extensions too; a window's built-ins share one isolate
  (`shared_builtin_panel_realm`), each with its own context and host state.
- `Compat`: one trusted realm for all full-access v1–v3 extensions
  ([compat-realm.md](compat-realm.md)). They hold live references to each
  other's objects, so they are never split or reloaded as a whole isolate.
- `Compiler`: the Svelte compiler.
- `Store(id)`: refused here. Store extensions run in a separate process, below.

`Realm::{eval,reload,invoke_retained,pin}` return a `Ticket` at once; nothing
blocks or joins. Every isolate lives on its owner thread: entry, callbacks,
disposal. An idle realm sleeps until a submission, a timer or I/O wakes it. Ids
fence queued calls and Stop, and `eval_generation` refuses a retired generation.
`active_execution()` says what runs and for how long without entering JavaScript,
so a hang can be reported.

## Limits

`Limits` bounds source size, queued work, host calls, engine calls, staged
operations, response bytes, heap and external memory. `Admission` is the account
realms share: an isolate starts with a small slice, grows toward its ceiling
while the account has room and gives memory back when idle. These are admission
figures, not process memory.

Near the heap limit, execution is terminated with one small extra increment to
unwind. External memory is sampled after microtasks and through interrupts, and
response capacity is reserved before a request starts. That is not a hard cap: a
single large `ArrayBuffer` can exceed the limit before the next sample. Code that
is not trusted therefore runs in the Store helper process.

## Watchdog

A task gets a notice after 2 s and a Stop or Wait prompt after 8 s, repeated
every 8 s. Trusted code is never killed silently. `stop(execution)` ends that
execution only. After a stop or a quota failure the owner cancels host work,
calls `revoke_generation` and `seal_open_gestures`, and starts a fresh realm from
the storage the kernel holds. Completed edits and storage stay; in-memory state
is lost. V8 cannot interrupt blocking Rust code, so hooks and engine calls must
return promptly and check their `HostBudget`.

## Activation and reload

Only v4 extensions reload into a fresh isolate. The candidate gets copies of its
storage and `hot.data`, and stages its operations. When activation settles,
`KernelHooks::commit_activation` publishes operations, storage and registrations
together or not at all. A failure leaves the running generation as it was.
Network requests and logs already made cannot be taken back.

A replaced generation loses its timers, listeners, requests and registrations.
`GenerationPin` keeps its isolate alive while Undo history or an export can still
call its functions; the last pin releases it.

## Store helper

`StorePool::helper(id)` runs a Store extension in its own `pm-store-helper`
process, which is confined before it accepts any extension source.

- It starts with an empty environment and inherited pipes only. It reaches no
  project, home or media files, no writes, network, processes or services of the
  system. If a wall can't be put up, the helper does not start, and the person
  reads which.
- On the Mac, [store.sb](../../apps/native/crates/runtime-v8/store.sb) denies by
  default. On Linux, [linux_walls.rs](../../apps/native/crates/runtime-v8/src/linux_walls.rs)
  puts up several, without more rights than the person has: Landlock with
  nothing allowed, a list of the system calls that are left (30 once it runs),
  closed descriptors, a limit on memory, and an end with the app. A network of
  its own comes on top where the system allows one; it isn't counted on.
- `StoreSandbox` has the moments both put them up at: before V8 starts, once it
  runs, and once every thread has started. The app sends no source to a helper
  that hasn't said its walls stand.
- Messages are a four-byte little-endian length and UTF-8 JSON, at most 64 MiB.
  Truncated, oversized, malformed or unknown frames end the process.
- Fetch, storage, engine operations and console go to the same host traits as
  other realms, where permissions are checked. No extension code runs in the app.
- A crash or a fatal out-of-memory ends only that helper. Restarting restores the
  storage the kernel acknowledged.

`cargo test -p pm-runtime-v8 --features macos-sandbox` proves the confinement: a
file, a socket and a shell work before it and are refused after it, and
optimized code still runs. `scripts/verify-macos.sh` repeats that on signed,
hardened copies with only the JIT entitlement. On Linux,
`cargo test -p pm-runtime-v8 --test store_walls` plays whoever broke out of V8:
each attempt works without walls, then is refused, and it prints every answer.

## Web APIs

Timers, microtasks, `performance.now`, `TextEncoder` and UTF-8 `TextDecoder`,
`URL`, `structuredClone`, `console`, `EventTarget`, `AbortController` and a
buffered `fetch` for HTTP(S). The host applies permissions, redirects and byte
limits. DOM and canvas come from the [remote DOM](remote-dom.md) and the
[recorder](recorder.md). There is no file system or socket.

## Svelte and TypeScript

`SvelteCompiler` runs the unmodified Svelte **5.56.10** compiler from
`compiler/` in its own realm. `.svelte.ts` modules go through OXC first. Neither
executes the source it compiles. Output is cached by exact source, file name,
options and compiler version. `checker/` holds the TypeScript checker that agent
scripts and extensions are checked with.

## Snapshots and code cache

The compiler has its own snapshot; every other realm shares one, with no user
state in it. `CodeCache` keys compiled code by V8 version, snapshot, bundle and
flags. V8 starts with `--no-extensible-ro-snapshot`: without it, restoring one
snapshot while another kind is alive crashes the process.
