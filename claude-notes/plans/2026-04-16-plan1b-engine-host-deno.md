# Plan 1b: @quarto/engine-host-deno (Deno harness)

**Grand plan:** [2026-04-16-ts-engine-extensions-subprocess.md](2026-04-16-ts-engine-extensions-subprocess.md)
**Depends on:** Plan 1a (Rust core: protocol types, `TsEngine`) — this
plan needs the frozen JSON protocol schema from Plan 1a Phase 1. Strictly
speaking, only the schema gates 1b; the rest of 1a (subprocess management,
trait extensions, `TsEngine` struct) runs in parallel with 1b if two
people are working.
**Blocks:** Plan 1c (extension integration + E2E echo test), Plan 2 Phase 2C
(wire QuartoAPI namespaces into the harness), Plan 3 Phase 3E (wire jupyter
into the harness), Plan 4 (Julia validation).
**Estimated sessions:** 1

## Overview

Build the Deno-side subprocess harness — the TypeScript package that
receives JSON protocol messages on stdin, dispatches to a loaded engine
module, and writes typed responses to stdout. This is the counterpart to
Plan 1a's Rust-side subprocess manager.

**Build model:** Following the existing `quarto-system-runtime` pattern (see `crates/quarto-system-runtime/js/`):
1. Source lives in `ts-packages/quarto-engine-host-deno/src/`
2. **esbuild** bundles it into a single `dist/engine-host-deno.js` (checked into git)
3. Rust embeds it via `include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")`
   in `ts_process.rs` (behind `#[cfg(not(target_arch = "wasm32"))]` with the rest of the module).
   Path is relative to `crates/quarto-core/src/engine/ts_process.rs` — four `..`s to reach the repo root.
4. At runtime, writes the embedded JS to a temp file and runs `deno run --allow-all <tempfile>`
5. Only developers editing the TS harness need to rebuild (via `npm run build` in the package)

## Phase order

Phase 1 → Phase 2 → Phase 3 → Phase 4

## Work Items

### Phase 1: Package setup + esbuild

- [ ] Create `ts-packages/quarto-engine-host-deno/package.json`:
  ```json
  {
    "name": "@quarto/engine-host-deno",
    "version": "0.1.0",
    "type": "module",
    "main": "src/host.ts",
    "scripts": {
      "build": "node esbuild.config.mjs"
    }
  }
  ```
- [ ] Create `esbuild.config.mjs` — bundle `src/host.ts` → `dist/engine-host-deno.js`.
    Use `platform: "neutral"` and `format: "esm"` (NOT the `platform: "browser"` /
    `format: "iife"` pattern from `quarto-system-runtime` — that targets QuickJS via
    Boa, while engine-host-deno targets Deno which runs ES modules and has its own globals
    like `Deno.stdout`, `Deno.Command`)
- [ ] Add `@quarto/api` and `@quarto/types` as dependencies. At this point
    in the sequence, `@quarto/api` may still be a skeleton (Plan 2A) with
    stubs for most namespaces — that's fine; see Phase 3.

### Phase 2: `host.ts` main loop

- [ ] Create `src/host.ts`:
  ```typescript
  // Capture the real stdout reference for protocol writes, before any
  // engine code runs. Engines must not write to stdout — see the
  // "Stdout/stderr contract" design note. The harness does NOT override
  // console.* — engine authors are responsible for using stderr-writing
  // methods (console.error/warn or quarto.console.*) for diagnostics.
  const protocolOut = Deno.stdout;
  // Read JSON messages from stdin, dispatch, write responses to protocolOut
  ```
  - Read lines from stdin, parse as JSON, dispatch by `type` field
  - Write JSON response + newline to `protocolOut`
  - Handle errors gracefully (catch, send error message, don't crash)
  - **Serial dispatch invariant.** Process one message at a time — never
    start handling message N+1 while N is still pending. The Rust transport
    is request/response over a single channel (Plan 1a Phase 2), so this
    matches the protocol's expected shape and keeps state-machine reasoning
    simple.

- [ ] **Must dispatch all message types** from the protocol (matching Plan 1a's
  `ToEngine` enum exactly):
    - `loadEngine` → `await import(toFileUrl(enginePath))`, validate
      exports, call `engine.init?.(quartoAPI)` (optional — engines that
      use `quarto.*` implement it to stash the reference, per Q1
      contract). The QuartoAPI handed to `init()` is bound to a shared
      `HostState` whose `context` is unset until the first
      `launchEngine`; pure and host-only methods work immediately, gated
      methods throw a clear "not available before engine launch" error
      until then. See the "Engine API contract" section below. Store
      the `ExecutionEngineDiscovery` object keyed by engine name. Return
      `loaded` with `LoadEngineResult` (name, validExtensions,
      hasPartitionedMarkdown). If `init()` throws, treat as a load
      failure and return `error`.
    - `launchEngine` → set `state.context = msg.context` (the same
      shared `HostState` the QuartoAPI closes over; this unblocks the
      gated methods for *all* loaded engines). Then call
      `engine.launch(context)`, store the resulting
      `ExecutionEngineInstance`. Return `launched` with
      `LaunchEngineResult` (canFreeze, generatesFigures). In dev
      builds, assert that `state.context` (if previously set by another
      engine's launch) hasn't changed — protocol allows per-engine
      context but in practice all engines share one.
    - `claimsLanguage` / `claimsFile` → call discovery methods on the loaded
      engine. Engine must be loaded; not required to be launched.
    - `markdownForFile` → call `instance.markdownForFile(file)` (non-QMD files
      only); serialize the MappedString result with `source_map` for
      `markdownForFileResult`. Engine must be launched.
    - `partitionedMarkdown` → call `instance.partitionedMarkdown(file, format?)`
      if implemented; else respond with an `error` (no harness fallback
      — see "PartitionedMarkdown receive contract" below). Engine must
      be launched.
    - `execute` → see below for the dependencies-folding flow. Engine must
      be launched.
    - `intermediateFiles` → call `instance.intermediateFiles(input)` if
      implemented; else return `undefined`. Engine must be launched.
    - `shutdown` → clean up, exit.

  Discovery messages without a prior `loadEngine` for that engine, or
  instance messages without a prior `launchEngine`, return an `error` with
  a clear message. (Rust side guards against this via the `TsEngine` state
  machine, but the harness validates defensively.)

- [ ] **Lifecycle methods deliberately NOT on the protocol.** Q1's
    `filterFormat`, `executeTargetSkipped`, `postprocess`, `canKeepSource`,
    `postRender`, and `dependencies` are not protocol messages. The harness
    does NOT dispatch them as top-level messages. `dependencies` is folded
    into `execute` (see the next item). The other Q1 lifecycle hooks have
    no q2 caller and are deferred — when q2 grows callers, they'll appear
    here as new message types.

- [ ] **Execute dispatch with dependencies folding:**
    1. Call `instance.target()` if implemented (harness-internal), passing
       a reconstructed `MappedString`. Use its result (including the opaque
       `data` cookie like Jupyter's kernelspec) to build the
       `ExecutionTarget` for `execute()`. If not implemented, construct
       `ExecutionTarget` from `TsExecuteOptions` fields (source_path, input
       wrapped as MappedString, pre-extracted metadata).
    2. Construct Q1's `Format` object from `TsFormatInfo`.
    3. Call `instance.execute(options)`, get back an `ExecuteResult` in
       Q1's shape.
    4. **If the result has `engineDependencies` and the engine implements
       `dependencies()`, call it now**, on the TS side, before responding.
       Pass the format and `lib_dir` (a `String` on the protocol — q2
       always provides one, see Plan 1a's `TsExecuteOptions`). The engine
       writes any required widget files to `lib_dir` and returns
       resolved `PandocIncludes`-style data.
    5. Translate the resolved deps into a q2-shaped
       `htmlDependencies: Array<{name, stylesheets, scripts}>` array. Each
       entry's `stylesheets` and `scripts` are absolute file paths
       (already on disk).
    6. Build `TsExecuteResult` with `htmlDependencies` populated; drop
       `engineDependencies`, `preserve`, and `pandoc` (deferred).
    7. Send `executeResult`.

    Engines that don't implement `dependencies()` but return
    `engineDependencies` get a diagnostic on stderr and an empty
    `htmlDependencies` array.

- [ ] **`target()` is harness-internal**, not a protocol message. Before
    calling `execute()`, the harness checks if the engine implements
    `target()`. If so, it calls it with the reconstructed MappedString, and
    uses the returned `ExecutionTarget` (including the opaque `data` cookie
    like Jupyter's kernelspec). If not, the harness constructs
    `ExecutionTarget` from `TsExecuteOptions` fields. Entirely Deno-side —
    q2 never sees target() results.

    **No caching.** The harness calls `target()` fresh per `Execute`
    message when the engine implements it. Results are not memoized
    across messages — `target()` is cheap relative to `execute()`,
    Q1 doesn't cache it across renders either, and caching introduces
    invalidation correctness obligations the protocol cannot enforce
    on opaque engine state (`data` cookies, transient notebooks). If a
    future engine genuinely needs target() memoization, it can implement
    the cache itself in module scope where it has full visibility into
    what the cookie depends on.

- [ ] **`partitionedMarkdown` receive contract.** The harness only
    receives `partitionedMarkdown` for engines that advertised
    `has_partitioned_markdown: true` in their `LoadEngineResult` —
    `TsEngine` (Plan 1a Phase 4) gates its protocol send on that flag
    and falls through to the Rust trait default (`partition_via_ast`)
    otherwise. So a `partitionedMarkdown` message arriving for an
    engine that doesn't implement the method indicates either a
    discovery-surface lie or a future caller that bypassed `TsEngine`
    — both are bugs. Respond with a clean `error`:
    `Engine '{name}' received partitionedMarkdown request but does
    not implement partitionedMarkdown(). Either set
    has_partitioned_markdown=false in your discovery surface, or
    implement the method.` No silent fallback to
    `partition(markdownForFile(...))` — Plan 1a's Rust-side
    `partition_via_ast` is the canonical fallback path.

- [ ] **No cooperative cancellation.** The harness installs no SIGINT
    handler and does not pass an `AbortSignal` to the engine. When q2
    needs to cancel a render or a request times out, the Rust side
    SIGKILLs the subprocess (Plan 1a Phase 2). Rationale: TS engine
    extensions almost always block on socket I/O to a daemon (Julia
    server, Jupyter kernel, R subprocess). Aborting a JS-side
    `AbortSignal` would unwind the `fetch`/socket call but would not
    stop the daemon's computation, leaving its state ambiguous and the
    next request likely to hang too. SIGKILL on the harness is the
    honest path. Daemon-backed engines (Julia, Jupyter) are designed
    to outlive the harness via transport files, so the cost of a kill
    is roughly subprocess respawn + a transport-file reconnect (~hundreds
    of ms), not a full daemon relaunch.

### Engine API contract

The harness exposes the QuartoAPI to engines via a state-machine pattern,
not a Q1-style global. The contract:

- **Access channel: `init(quartoAPI)` is the only way an engine receives
  the API.** Engines that use `quarto.*` implement the optional
  `init?: (quarto: QuartoAPI) => void` on their discovery surface
  (matching Q1's `ExecutionEngineDiscovery.init`) and stash the
  reference for use in their own methods. Engines that don't need the
  API (echo engines, trivial markdown-only engines) skip `init()`.

- **No global `getQuartoAPI()` registry.** Q1's
  `QuartoAPIRegistry`/`register.ts` is deliberately not ported. The
  reference passed to `init()` is the engine's only handle.

- **Module top-level access is forbidden.** Top-level engine module
  code runs during `import()`, before `init()` is called. Engines
  must not access `quarto.*` at module scope — only from inside
  methods (`init`, `claimsLanguage`, `claimsFile`, `launch`,
  `execute`, etc.).

- **`init()` is sync.** Returns `void` per Q1's contract. Async setup
  belongs in `launch()`. The harness nevertheless `await`s the result
  defensively — engines that mistakenly write `async init()` get
  correct-enough behavior rather than a silent unawaited Promise.
  Synchronous or asynchronous, throwing/rejecting is a fatal load
  failure: the harness sends `error` for the `loadEngine` message and
  the engine never enters the registry.

- **State-machine API surface.** The QuartoAPI handed to `init()` is
  built once at `loadEngine` time, parameterized over a shared mutable
  `HostState` whose `context` field is unset until the first
  `launchEngine`. Object identity is stable — engines stash the
  reference and it remains valid for their lifetime; what changes is
  that gated methods unblock when context arrives.

  | Available immediately after `init()` | Gated until `launchEngine` |
  |---|---|
  | `quarto.text.*` (pure) | `quarto.path.runtime` |
  | `quarto.markdownRegex.*` (pure) | `quarto.path.resource` |
  | `quarto.console.*` (pure) | `quarto.system.pandoc` |
  | `quarto.crypto.*` (pure) | `quarto.format.*` *when called without an explicit format argument* |
  | `quarto.mappedString.*` (host-only — uses `denoHost.fs`) | |
  | `quarto.path.{dirAndStem,isQmdFile,toForwardSlashes,absolute,inputFilesDir}` (pure or host-only) | |
  | `quarto.system.{execProcess,tempContext,onCleanup,isInteractiveSession,runningInCI}` (host-only) | |
  | `quarto.jupyter.*` conversion logic (mostly pure; figure writes go through host) | |

- **Single shared state across all engines.** All engines loaded into
  the subprocess share one `HostState` object. The first
  `launchEngine` sets `state.context`; subsequent launches assert it
  hasn't changed (in dev) and otherwise leave it. This encodes the
  practical invariant that all engines in a project render share the
  same context. Per-engine state is an open extension point if a
  future engine genuinely needs different context.

- **Error message contract.** Gated methods throw a clear,
  method-named error before launch. No prescriptive remedies in the
  message — name the method, state the constraint, let the stack
  trace and the engine author do the rest. The exception is
  `quarto.format.*` where the API itself offers an alternative (pass
  an explicit format argument), so its error message names that
  remedy:
  ```
  Error: quarto.path.runtime is unavailable before engine launch.
  Error: quarto.format.isHtmlCompatible: no format argument provided
         and no default is available before engine launch. Pass an
         explicit format argument.
  ```

#### Tests for the Engine API contract

- [ ] Test: `init()` is called once when the harness handles
    `loadEngine` for an engine that exports it. A test engine records
    each call; verify a single invocation per loadEngine message.
- [ ] Test: engine that does not export `init` loads cleanly (no
    error), and any subsequent `claimsLanguage`/`claimsFile` calls
    succeed.
- [ ] Test: pure namespaces are callable from inside `init()`. A test
    engine calls `quarto.text.lines("a\nb")` and `quarto.markdownRegex`
    methods inside `init()`; verify no throw.
- [ ] Test: gated method called before `launchEngine` throws a
    method-named error. For each of `quarto.path.runtime`,
    `quarto.path.resource`, `quarto.system.pandoc`, and
    `quarto.format.isHtmlCompatible()` (no args), verify the thrown
    `Error.message` names that method and mentions "before engine
    launch".
- [ ] Test: `quarto.format.isHtmlCompatible(format)` with an explicit
    format works before launch (the gating only applies to the
    default-from-context path).
- [ ] Test: gated methods unblock after `launchEngine`. After sending
    `launchEngine` for any engine, the same gated calls now return
    real values rather than throwing.
- [ ] Test: state is shared — when engine A is launched first, engine
    B's stashed `quartoAPI` reference (handed to its `init()` before
    A's launch) also sees gated methods unblocked.
- [ ] Test: `init()` throwing is a load failure. The harness sends
    an `error` response for the `loadEngine` message and does not
    register the discovery surface.
- [ ] Test: `async init()` is awaited defensively. A test engine
    declares `async init()` and resolves after a tick; verify that
    `loaded` is sent only after the resolution, and any error from
    the rejection is reported.
- [ ] Test: module top-level code that accesses `quarto.*` fails (no
    global available). Verify the failure mode is a clean load error,
    not silent corruption.

### Phase 3: Supporting modules

- [ ] Create `src/deno-host.ts` — the `PlatformHost` implementation used by
    `@quarto/api` factory exports:
  ```typescript
  import type { PlatformHost } from "@quarto/api/platform";
  export const denoHost: PlatformHost = {
      fs: {
          readTextFileSync: Deno.readTextFileSync,
          writeFileSync: (p, c) => Deno.writeFileSync(p,
              typeof c === "string" ? new TextEncoder().encode(c) : c),
          exists: (p) => { try { Deno.statSync(p); return true; } catch { return false; } },
      },
      process: {
          exec: async (cmd, args, opts) =>
              await new Deno.Command(cmd, { args, ...opts }).output(),
      },
      realPath: Deno.realPathSync,
      isInteractive: Deno.stdin.isTerminal(),
      isCI: !!Deno.env.get("CI"),
  };
  ```

- [ ] Create `src/quarto-api.ts` — state-machine QuartoAPI builder:
  - Define `HostState = { context?: EngineHostContext }`.
  - Export `buildQuartoAPI(state: HostState, host: PlatformHost): QuartoAPI`
    that returns a plain nested record (no registry pattern — Q1's
    `QuartoAPIRegistry`/`register.ts` is deliberately not ported).
  - The builder constructs every namespace closure to *read* `state.context`
    at call time. Pure and host-only namespaces work whenever called.
    Gated methods (see "Engine API contract" above) check `state.context`
    and throw a clear method-named error if unset.
  - The harness creates one `HostState` and one QuartoAPI at startup,
    hands the QuartoAPI to each engine via `engine.init?.(quartoAPI)`
    on its `loadEngine`, and sets `state.context` on the first
    `launchEngine`.
  - For Plan 1b's initial scope, every namespace is allowed to be a
    stub that throws "not yet implemented" (real implementations land
    via Plans 2 and 3). The state-machine wiring is what this plan
    delivers; the namespace bodies are wired in by later plans.
  - Both `quarto.text` and `quarto.mappedString` namespaces exist on the
    surface (Q1 compat); their implementations will later both pull from
    `@quarto/api/text`.

- [ ] Create `src/mapped-source.ts` — MappedString rehydration from
    `TsSourceMapEntry[]`. This is the q2-specific piece (not in `@quarto/api`
    itself) because the `source_map` crosses the protocol boundary as data
    rather than in-memory references.

  **Rust side flattens before sending:**
    - `Original { file_id, start_offset }` → resolve FileId to path via SourceContext
    - `Substring` → walk parent chain to Original, compute absolute file offset
    - `FilterProvenance` → emit with empty `file` string (sentinel, unmappable)
    - Nested `Concat` → flatten recursively
    File IDs are resolved to path strings on the Rust side since the Deno
    process doesn't have SourceContext.

  **Deno-side reconstruction:**
    1. For each unique file in `source_map`, lazily read the file via
       `denoHost.fs.readTextFileSync` and create a base `MappedString` with
       `.fileName` set. The base-per-file cache is **scoped to a single
       rehydration call** — built when rehydration starts, used to share
       `MappedString` identity among pieces of that one source map, then
       discarded. No cross-message caching: files may have changed between
       Execute messages and a longer-lived cache would mask that.
    2. The main MappedString's `.map(index)` binary-searches the sorted
       entries to find which piece contains the index, computes the offset
       in the original file (`piece.fileOffset + (index - piece.start)`),
       and returns `{ index: offset, originalString: baseForFile }`.
    3. For `closest=true` on an unmappable range (empty file sentinel),
       scan to the nearest entry with a valid file mapping.
    4. `splitLines` and `indexToLineCol` are pure TS utilities that
       operate on this MappedString — no special protocol support needed.
    5. This gives character-level accuracy — engines like Julia that
       call `line.map(0, true)` in `buildSourceRanges()` get correct
       original file + position, even through include boundaries.

- [ ] **MappedString serialization for `markdownForFile` (Deno → Rust):**
    When an engine converts a non-QMD file to QMD via `markdownForFile`, the
    result is a `MappedString` with provenance back to the original file.
    The harness serializes this mapping by walking the output text, calling
    `.map()` to find contiguous ranges mapping to the same file with sequential
    offsets, and emitting `TsSourceMapEntry` values. The Rust side converts
    these entries to `SourceInfo::Concat` and attaches it to the AST parsed
    from the generated QMD, enabling error positions in the original `.jl`/`.py`
    file rather than in ephemeral generated text.

- [ ] Create `src/engine-loader.ts`:
  - Dynamically import the engine module: `await import(toFileUrl(path))`
  - Validate it has a default export with `name`, `claimsLanguage`, `launch`
  - Return the `ExecutionEngineDiscovery` object

- [ ] Create `src/types.ts` — protocol message type definitions (must match
    the Rust enums in Plan 1a exactly).

### Phase 4: Bundle + CI

- [ ] Build the bundle with `npm run build` and check `dist/engine-host-deno.js` into git.
- [ ] Add a CI check (or xtask lint) that verifies the checked-in bundle is up
    to date with the sources.

## Design Notes

### Stderr handling

The subprocess's stderr is forwarded to q2's logging. The engine-host-deno
harness prefixes log lines with level markers so q2 can parse them:
```
[INFO] Checking Julia installation...
[WARN] Julia server connection slow
[ERROR] Julia process crashed
```

Unprefixed stderr lines (from the engine itself or from Deno) are logged at INFO level.

### Stdout/stderr contract

**Stdout is exclusively for JSON protocol messages**, one per line. The
harness writes responses to a captured reference of the original
`Deno.stdout` (saved at startup before any engine code runs). The harness
does **not** override `console.*` and does **not** reassign `Deno.stdout`
— protection of the channel is by contract, not by mechanism.

The contract for engine authors:

- **Use `quarto.console.*` for diagnostics** (preferred — provides
  `[INFO]`/`[WARN]`/`[ERROR]` prefixes that q2 routes to its log levels).
- **`console.error` and `console.warn` are also safe** — they write to
  stderr in Deno. They reach q2's log system at INFO level (no
  level-prefix routing).
- **Do not use `console.log` or `console.info`** — these write to stdout
  in Deno and will corrupt the protocol.
- **Do not call `Deno.stdout.writeSync(...)` directly.**

This matches the convention for pandoc-adjacent tooling: stdout is the
machine-readable channel, stderr is for diagnostics.

Violations are detected on the Rust side (Plan 1a Phase 2): a non-JSON
line on stdout terminates the subprocess and reports an actionable
error naming `console.log`/`console.info` as the most likely cause.

### Where is engine-host-deno.js at runtime?

The engine-host-deno harness is bundled into a single `.js` file using **esbuild**.

**Build pipeline:**
1. `ts-packages/quarto-engine-host-deno/esbuild.config.mjs` bundles `src/host.ts` → `dist/engine-host-deno.js`
2. The bundle is checked into git (like `quarto-system-runtime/js/dist/ejs-bundle.js`)
3. `include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")` embeds it in the q2 binary (path is relative to `crates/quarto-core/src/engine/ts_process.rs` — four `..`s reach the repo root)
4. At runtime, write the embedded string to a temp file, run `deno run --allow-all <tempfile>`

**Forward-looking bundle composition.** Once Plans 2 and 3 land, the
engine-host-deno bundle includes `@quarto/api` (all subpaths — text,
markdown, jupyter, format, path, system, console, crypto) and the harness
glue (host, deno-host, quarto-api, mapped-source, engine-loader) — a
single self-contained `.js` file. Only developers editing the TS harness
or `@quarto/api` code need to rebuild it.

At Plan 1b's landing (before Plans 2 and 3), `@quarto/api` is a skeleton
of stub namespaces, so the initial bundle is much smaller; the size note
below describes the steady-state size after Plans 2 and 3 have populated
the namespaces.

**Bundle size note (post-Plans-2/3):** The bundle may be large (200-500 KB
estimated, depending on `@quarto/api/jupyter` complexity). Currently q2 only
embeds ~50 KB of JS via `include_str!`. The engine-host-deno bundle is gated
behind `#[cfg(not(target_arch = "wasm32"))]` so WASM builds don't carry it.
Flagged as a possible future concern — if the bundle grows problematically,
options include a cargo feature flag to gate the embed, or loading from a
known filesystem path instead of embedding. For now, embedding is the
simplest approach and matches the existing `quarto-system-runtime` pattern.

### Why a separate plan from 1a?

The Rust-side infrastructure (Plan 1a) and the Deno-side harness (this plan)
are independent once the protocol schema is frozen. Splitting them makes
Plan 1a focus on the Rust compile-time / trait / subprocess-management
concerns, while this plan focuses on a TypeScript package with its own build
pipeline, esbuild config, and test setup. They can be worked on in parallel
if two people are available, and the separation naturally reflects the
`@quarto/engine-host-deno` / `@quarto/engine-host-wasm` split that the
`PlatformHost` abstraction enables later.

### Out of scope: engine-author documentation

User-facing documentation for engine extension authors is **required
follow-up but not part of these plans**. Specifically, a future
documentation effort (target: `docs/engine-extensions.md` or equivalent)
needs to cover:

- The state-machine QuartoAPI contract: which methods are pure, which
  are host-only, which are gated behind `launchEngine`, and the
  `init(quartoAPI)` reference-stashing pattern.
- Module top-level access prohibition (no `quarto.*` outside methods).
- Stdout contract: never write to stdout directly; use `quarto.console.*`
  or `console.error`/`console.warn`; the trap of `console.log`/`console.info`.
- No cooperative cancellation: cancel/timeout is SIGKILL on the harness;
  daemon-backed engines should be designed daemon-detached-by-default
  (the Q1 pattern with transport files in the runtime directory) so
  daemon state survives subprocess kills.
- Engines that spawn long-lived subprocesses should follow the
  daemon-detached pattern rather than expecting the harness lifecycle
  to manage them.
- Build model: extensions ship a pre-built `.js` bundle produced by
  `quarto build-ts-extension`; q2 never auto-builds during render
  (Plan 1c).

These plans (1a/1b/1c) deliver the implementation; the user-facing
documentation is intentionally deferred.

## Success Criteria

- [ ] `@quarto/engine-host-deno` package exists with package.json,
  esbuild.config.mjs, tsconfig
- [ ] Harness dispatches every protocol message type from Plan 1a's `ToEngine`
  enum (`LoadEngine`, `LaunchEngine`, `Shutdown`, `ClaimsLanguage`,
  `ClaimsFile`, `MarkdownForFile`, `PartitionedMarkdown`, `Execute`,
  `IntermediateFiles`)
- [ ] Two-step lifecycle works: `LoadEngine` produces a discovery surface
  without launching; `LaunchEngine` produces an instance; messages requiring
  the wrong state return a clear error
- [ ] `target()` handled as harness-internal (never reaches the protocol)
- [ ] `dependencies()` folded into `execute`: harness calls it when
  `engineDependencies` is present, materializes files, returns q2-shaped
  `htmlDependencies` on `executeResult`
- [ ] `partitionedMarkdown` returns a clean protocol `error` if the
  message arrives for an engine that didn't advertise
  `has_partitioned_markdown` (no silent fallback; canonical fallback
  is Rust-side `partition_via_ast` per Plan 1a, gated by `TsEngine`)
- [ ] MappedString rehydration from `source_map` works end-to-end — a
  `.map(index)` call returns `{ index, originalString }` pointing at the
  correct file and offset even through include boundaries; the
  base-per-file cache is per-rehydration-call (not cross-message)
- [ ] MappedString serialization for `markdownForFile` responses is
  implemented and round-trips through the Rust side
- [ ] No SIGINT handler is installed; cancellation/timeout flow is
  SIGKILL-only on the Rust side (Plan 1a)
- [ ] `target()` is called fresh per `Execute` message; results are not
  memoized
- [ ] State-machine QuartoAPI: `init?(quarto)` is called at `loadEngine`;
  pure and host-only methods work immediately; gated methods
  (`path.runtime`, `path.resource`, `system.pandoc`, `format.*` without
  explicit format) throw a clear method-named error before
  `launchEngine`; `state.context` set on first `launchEngine` unblocks
  the gated set for all loaded engines
- [ ] Stdout protection is contract-only (no `console.*` override, no
  `Deno.stdout` reassignment); harness captures `Deno.stdout` reference
  for protocol writes; documented contract forbids stdout writes
  including `console.log`/`console.info`
- [ ] Lifecycle methods that are NOT on the protocol (`filterFormat`,
  `executeTargetSkipped`, `postprocess`, `canKeepSource`, `postRender`)
  are simply not dispatched — the harness has no top-level handler for them
- [ ] `denoHost: PlatformHost` in place; `quarto-api.ts` builds the
  state-machine QuartoAPI, with namespaces wired (real implementations
  in Plans 2 and 3, stubs that throw "not yet implemented" otherwise)
- [ ] Bundle builds cleanly with `npm run build`, produces
  `dist/engine-host-deno.js`, and the bundle is checked into git
- [ ] CI check verifies the checked-in bundle is up to date
