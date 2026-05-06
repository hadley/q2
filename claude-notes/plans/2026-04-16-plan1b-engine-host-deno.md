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

**Build model:**
1. Source lives in `ts-packages/quarto-engine-host-deno/src/`
2. **esbuild** bundles it into a single `dist/engine-host-deno.js`. The
   `dist/` directory is gitignored — build artifacts are not committed
   in this repo. Fresh clones produce the file via `npm run build`.
3. Rust embeds it via `include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")`
   in `ts_process.rs` (behind `#[cfg(not(target_arch = "wasm32"))]` with the rest of the module).
   Path is relative to `crates/quarto-core/src/engine/ts_process.rs` — four `..`s to reach the repo root.
   **Plan 1b owns this `include_str!`.** Plan 1a ships
   `bundle_source()` as a `NotSupported` stub; Plan 1b replaces the body
   with the real `include_str!` along with shipping the build that
   produces the file.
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

    **Format-key partition lists.** The harness imports
    `kExecuteDefaultsKeys`, `kRenderDefaultsKeys`, `kPandocDefaultsKeys`,
    `kIdentifierDefaultsKeys` from `~/src/quarto-cli/src/config/constants.ts`
    (Q1's quarto-cli source). These lists are NOT in the `@quarto/types`
    package — earlier drafts of the grand plan misidentified the path.
    The harness uses them to partition `TsFormatInfo.metadata` into
    Q1's nested `Format` shape (`format.execute`, `format.render`,
    `format.pandoc`, `format.metadata`). When syncing from Q1, vendor
    these constants alongside the rest of the Q1 types Plan 1b consumes.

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
      `loaded` with `LoadEngineResult` (name, validExtensions). If
      `init()` throws, treat as a load failure and return `error`.

      **Idempotent on repeat.** A `loadEngine` for an engine name that
      is already present in the harness's `Map<engineName, ...>` MUST
      NOT re-run `import()` or re-call `engine.init?.(quartoAPI)`. The
      harness returns the cached `LoadEngineResult` directly. If the
      message's `enginePath` differs from the cached entry's path,
      respond with `error` ("engine name reused with different path:
      ${cachedPath} vs ${msg.enginePath}") — config drift is a bug, not
      a silent overwrite. This idempotency is what lets Plan 1a use
      naive `OnceLock<...>` for the Rust-side init state without
      double-checked locking; see Plan 1a Phase 4 "Race-free init via
      harness idempotency."
    - `launchEngine` → if the engine is already launched (cached
      `instance` in the harness's per-engine record), return the cached
      `LaunchEngineResult` without re-running `engine.launch(context)`.
      In dev builds, assert that the supplied `context` deeply equals
      the cached one; in release, silently use the first context.
      Otherwise: set `state.context = msg.context` (the same shared
      `HostState` the QuartoAPI closes over; this unblocks the gated
      methods for *all* loaded engines), then call
      `engine.launch(context)`, store the resulting
      `ExecutionEngineInstance`, and return `launched` with
      `LaunchEngineResult` (canFreeze, generatesFigures). The
      idempotency rule is critical: `engine.launch()` is the
      engine-cost step (Julia spawns a 5+s daemon, opens sockets,
      allocates kernel resources), and double-launching would leak
      processes / connections. This rule mirrors the `loadEngine` one
      and is what makes the Rust-side `OnceLock<LaunchEngineResult>`
      safe under concurrent racers — see Plan 1a Phase 4. In dev
      builds, also assert that `state.context` (if previously set by
      another engine's launch) hasn't changed — protocol allows
      per-engine context but in practice all engines share one.
    - `claimsLanguage` / `claimsFile` → call discovery methods on the loaded
      engine. Engine must be loaded; not required to be launched.
    - `markdownForFile` → call `instance.markdownForFile(file)` (non-QMD files
      only); serialize the MappedString result with `source_map` for
      `markdownForFileResult`. Engine must be launched.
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
    `postRender`, `dependencies`, and `partitionedMarkdown` are not
    protocol messages. The harness does NOT dispatch them as top-level
    messages. `dependencies` is folded into `execute` (see the next
    item). `partitionedMarkdown` is subsumed by q2's `DocumentProfile`
    checkpoint plus filter-aware `markdown_for_file` (see
    `claude-notes/plans/2026-04-23-ipynb-filters-and-engine-partitioning.md`).
    The other Q1 lifecycle hooks have no q2 caller and are deferred —
    when q2 grows callers, they'll appear here as new message types.

- [ ] **Execute dispatch with dependencies folding:**
    1. Call `instance.target()` if implemented (harness-internal), passing
       a reconstructed `MappedString`. Use its result (including the opaque
       `data` cookie like Jupyter's kernelspec) to build the
       `ExecutionTarget` for `execute()`. If not implemented, construct
       `ExecutionTarget` from `TsExecuteOptions` fields (source_path, input
       wrapped as MappedString, pre-extracted metadata).
    2. Construct Q1's nested `Format` object from `TsFormatInfo`. The
       harness imports Q1's canonical key-classification lists from
       `@quarto/api` (mirrored from Q1's
       `src/config/constants.ts`):
       `kExecuteDefaultsKeys`, `kRenderDefaultsKeys`, `kPandocDefaultsKeys`,
       `kIdentifierDefaultsKeys`. Partition rule (applied to
       `TsFormatInfo.metadata`):
       - For each `(key, value)` in the flat metadata map:
         - If `key ∈ kExecuteDefaultsKeys` → place under `format.execute`.
         - Else if `key ∈ kRenderDefaultsKeys` → `format.render`.
         - Else if `key ∈ kPandocDefaultsKeys` → `format.pandoc`.
         - Else if `key ∈ kIdentifierDefaultsKeys` → `format.identifier`
           (merged with the explicitly-shipped triple from
           `TsFormatInfo.identifier` — the explicit triple wins on overlap;
           in dev builds, assert no overlap).
         - Otherwise → place under `format.metadata` (the Q1 catch-all).
       - The four lists are non-overlapping in Q1; partitioning is
         deterministic.
       - Keys partitioned into `format.execute/render/pandoc` are also
         visible from `format.metadata` if the engine looks there — Q1's
         own metadata layer is a flat record that mirrors what the
         partitioning spread out, and engines occasionally read both.
         Match this by leaving the original key in `format.metadata`
         alongside its partitioned copy.
       - **Why the harness, not Rust:** the lists ARE Q1, defined in Q1's
         `constants.ts` and ported into `@quarto/api/config/constants`.
         Keeping them on the side that already speaks Q1's vocabulary
         means automatic key-set updates when we sync `@quarto/api` from
         Q1, no Rust-side translation table to maintain. See Plan 1a's
         appendix discussion of `TsFormatInfo` for the full rationale.
       - **Where in `@quarto/api`:** Plan 2 owns this. The lists land in
         `ts-packages/quarto-api/src/config/constants.ts` (matching Q1's
         path), exported via the `@quarto/api/config` subpath. If Plan 2
         hasn't landed at the time Plan 1b is implemented, ship the
         lists inline in the harness as a temporary measure with a TODO
         pointing to Plan 2's eventual home.
       Construct the remaining Q1 `ExecuteOptions` fields from
       `TsExecuteOptions` and the stashed `EngineHostContext`:
       - `target` ← built per step 1 above.
       - `format` ← built per step 2 above.
       - `resourceDir` ← `EngineHostContext.resource_dir`.
       - `tempDir` ← `TsExecuteOptions.temp_dir`.
       - `libDir` ← `TsExecuteOptions.lib_dir`.
       - `projectDir` ← `EngineHostContext.project_dir` (passes
         through `Option`).
       - `cwd` ← `TsExecuteOptions.cwd`.
       - `params` ← `TsExecuteOptions.params` (`Option<Map>` →
         JS object or undefined).
       - `quiet` ← `TsExecuteOptions.quiet`.
       - `handledLanguages` ← `TsExecuteOptions.handled_languages`.
       - `dependencies: true` — set unconditionally. Q1's two
         non-test callers (`render-files.ts:224`,
         `jupyter-embed.ts:602`) always pass `true`; the `false`
         branch is a Q1-internal optimization q2 has no caller for.
         This forces Jupyter's `executeResultIncludes()` path
         (immediate widget-deps materialization) instead of the
         deferred `engineDependencies` map; the harness then
         composes with Q1's `dependencies()` resolution per step 4.
       - `project: ProjectContext` — synthesize a minimal Q1
         `ProjectContext`-shaped record with **only the fields engines
         actually read** (`isSingleFile` from
         `EngineHostContext.is_single_file`; `temp` from a small
         shim that wraps `TsExecuteOptions.temp_dir` with a
         Q1-compatible `createFileFromString` helper). Other fields
         on Q1's `ProjectContext` (notebookContext,
         fileInformationCache, config, files) are not set —
         engines that read them will get `undefined`, but the
         engine-side audit confirmed no engine in Q1's tree reads
         them in `execute()`. If a future Q1 sync brings in such a
         reader, expand `EngineHostContext` and the synthesizer
         together.
       - `previewServer: false`, `output: undefined` — fields with
         no q2 use case; pass safe defaults.
    3. Call `instance.execute(options)`, get back an `ExecuteResult` in
       Q1's shape.
    4. **If the result has `engineDependencies` and the engine implements
       `dependencies()`, call it now**, on the TS side, before responding.
       Pass the format and `lib_dir` (a `String` on the protocol — q2
       always provides one, see Plan 1a's `TsExecuteOptions`). The engine
       writes any required widget files to `lib_dir` and returns
       `DependenciesResult { includes: PandocIncludes }` — Q1's
       canonical shape (file paths to HTML wrapper files containing
       `<script>` tags, inline registrations, etc.).
    5. **Route Q1's `dependencies()` output to `TsExecuteResult.includes`,
       NOT `htmlDependencies`.** The `DependenciesResult.includes`
       (`inHeader` / `beforeBody` / `afterBody` file paths) merges into
       the `executeResult.includes` field on the wire. Q1's deps shape
       is HTML wrapper files containing inline scripts and CDN URLs;
       converting that to Q2's `{ name, stylesheets, scripts }` is lossy
       (the inline registrations would be dropped). The two dep
       channels are disjoint — see Plan 1a's appendix "Two disjoint
       dep channels" note. For Q1-shaped engines, `htmlDependencies` on
       the wire is empty.
    6. **`htmlDependencies` is populated separately**, only by engines
       that opt into the Q2-native structured-deps registration API
       (`quarto.htmlDependency({ name, stylesheets, scripts })`). The
       harness accumulates registrations made during `instance.execute()`
       (see the helper specification in Phase 3) and emits them on the
       wire as `htmlDependencies`. Each entry's `stylesheets` and
       `scripts` MUST be absolute paths to files already on disk; the
       harness normalizes any relative paths against `TsExecuteOptions.lib_dir`
       before serializing.
    7. Build `TsExecuteResult` with `includes` (from Q1's `dependencies()`
       resolution and any direct-includes the engine emitted) and
       `htmlDependencies` (from `quarto.htmlDependency()` registrations).
       Drop `engineDependencies`, `preserve`, `pandoc`, and
       `needsPostprocess` (deferred — q2 has no postprocess stage).
    8. Send `executeResult`.

    Engines that don't implement `dependencies()` but return
    `engineDependencies` get a diagnostic on stderr; the data is
    silently dropped.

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

- [ ] **Test: harness idempotency contract** (Plan 1a relies on this
    so its Rust-side init can use naive `OnceLock`). Two `loadEngine`
    messages for the same engine name with the same `enginePath`:
    `import()` runs once, `engine.init?.()` is called once, both
    responses carry identical `LoadEngineResult`. Two `launchEngine`
    messages for the same already-loaded engine: `engine.launch()` is
    invoked exactly once, both responses carry identical
    `LaunchEngineResult`. Use a test engine that increments per-call
    counters and exposes them via `quarto.console.error` for stderr
    capture. This is **the** contract test that backs Plan 1a's
    "Race-free init via harness idempotency" reasoning; if it
    regresses, Plan 1a's `OnceLock`-based approach becomes unsound.

- [ ] **Test: harness `htmlDependency()` accumulator.** A test engine
    calls `quarto.htmlDependency({ name, stylesheets, scripts })`
    inside `execute()`; verify the registration appears in the response's
    `htmlDependencies` array, with relative paths resolved against
    `lib_dir`. Calling outside `execute()` (e.g., inside `init()` or
    `claimsLanguage`) throws a method-named error.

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

- [ ] **Add `quarto.htmlDependency()` engine-author helper.** Q2-native
    structured-deps registration API, the engine-side counterpart to
    `TsExecuteResult.htmlDependencies`. Signature:
    ```typescript
    quarto.htmlDependency({
      name: string,
      stylesheets?: string[],   // absolute or relative paths to CSS files
      scripts?: string[],       // absolute or relative paths to JS files
    }): void;
    ```
    Behavior:
    - Implementation captures the registration into the per-`Execute`
      accumulator on `HostState` (cleared at the start of each `Execute`
      message dispatch, drained when assembling the response).
    - Relative paths in `stylesheets` / `scripts` are normalized against
      `TsExecuteOptions.lib_dir` before the harness emits them on the
      wire (Plan 1a's path contract: absolute, on-disk).
    - Calling outside an `execute()` context (e.g., during `init()` or
      `claimsLanguage`) is a programming error; throw with a clear
      method-named message. This is consistent with the gated-namespace
      pattern.
    - Plan 1a's q2-side `store_html_dependencies` dedupes by `name`
      (first-wins) with a `DiagnosticMessage::warning` on duplicate, so
      engine authors can rely on idempotent registration without tracking
      what's already been added by other engines.
    - This helper is the only sanctioned route to populate
      `executeResult.htmlDependencies`. Q1's `engine.dependencies(...)`
      output goes to `executeResult.includes` (see Phase 2's
      execute-dispatch flow); the harness MUST NOT auto-translate Q1
      deps into `htmlDependencies`.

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
       `.fileName` set. **Tolerate `ENOENT` (and other I/O errors)
       gracefully** — files may not exist on disk (in-memory-only
       sources registered via `SourceContext::add_file(path, Some(content))`,
       deleted-since-execution files). On read failure, treat the
       affected piece as unmappable (same behavior as the empty-file
       sentinel below): `.map(index)` returns the synthetic position,
       no exception thrown. Log the read failure once per file at
       `[INFO]` via stderr; engines should not see surprises from the
       protocol layer. The base-per-file cache is **scoped to a single
       rehydration call** — built when rehydration starts, used to share
       `MappedString` identity among pieces of that one source map, then
       discarded. No cross-message caching: files may have changed between
       Execute messages and a longer-lived cache would mask that.
    2. The main MappedString's `.map(index)` binary-searches the sorted
       entries to find which piece contains the index, computes the offset
       in the original file (`piece.fileOffset + (index - piece.start)`),
       and returns `{ index: offset, originalString: baseForFile }`.
    3. For `closest=true` on an unmappable range (empty file sentinel
       OR file that failed to read), scan to the nearest entry with a
       valid file mapping.
    4. `splitLines` and `indexToLineCol` are pure TS utilities that
       operate on this MappedString — no special protocol support needed.
    5. This gives character-level accuracy — engines like Julia that
       call `line.map(0, true)` in `buildSourceRanges()` get correct
       original file + position, even through include boundaries.

  **Path conventions on the wire** (Plan 1a appendix, "Path conventions on
  the wire"). All `file` strings in `TsSourceMapEntry` are absolute and
  lexically normalized (no symlink resolution). The harness can rely on
  string equality between two paths referring to the same file; no
  re-canonicalization needed on receipt.

- [ ] **MappedString serialization for `markdownForFile` (Deno → Rust):**
    When an engine converts a non-QMD file to QMD via `markdownForFile`, the
    result is a `MappedString` with provenance back to the original file.
    The harness serializes this mapping by walking the `MappedString`'s
    underlying piece structure and emitting **one `TsSourceMapEntry` per
    piece** — same shape and same rule as the Rust side's flattening of
    `SourceInfo::Concat::pieces` (Plan 1a appendix, "Source-map
    flattening"). Each piece becomes one entry with `(start, length, file,
    file_offset)` derived from the piece's offset in the output and its
    mapped position in the source.

    **No coalescing.** Adjacent entries that happen to be contiguous in
    both output offset and source offset are NOT merged. The piece
    boundaries reflect the meaningful provenance structure the engine
    produced; coalescing would lose information that the Rust side
    deliberately preserves on its symmetric path. The cost of more
    entries is borne by the wire (negligible — entries are small fixed
    structs) and by the Rust-side reconstruction of `SourceInfo::Concat`
    (also negligible — it's a linear walk).

    The Rust side converts these entries to `SourceInfo::Concat` and
    attaches it to the AST parsed from the generated QMD, enabling error
    positions in the original `.jl`/`.py` file rather than in ephemeral
    generated text.

- [ ] Create `src/engine-loader.ts`:
  - Dynamically import the engine module: `await import(toFileUrl(path))`
  - Validate it has a default export with `name`, `claimsLanguage`, `launch`
  - Return the `ExecutionEngineDiscovery` object

- [ ] Create `src/types.ts` — protocol message type definitions (must match
    the Rust enums in Plan 1a exactly).

### Phase 4: Bundle + CI

- [ ] Build the bundle with `npm run build`. The `dist/` directory is
    gitignored — build artifacts are not committed in this repo. Fresh
    clones produce the file via the build step (which is part of
    `cargo xtask verify` and CI).
- [ ] **Replace Plan 1a's `bundle_source()` stub with the real `include_str!`.**
    Plan 1a ships:
    ```rust
    fn bundle_source() -> Result<&'static str, ExecutionError> {
        Err(ExecutionError::not_supported(
            "@quarto/engine-host-deno bundle not yet available (Plan 1b)",
        ))
    }
    ```
    Plan 1b replaces the body with:
    ```rust
    fn bundle_source() -> Result<&'static str, ExecutionError> {
        Ok(include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js"))
    }
    ```
    Same source-file location, same gating, no other Rust changes.
- [ ] Add a CI step (or xtask) that runs `npm run build` before
    `cargo build`, so the `dist/engine-host-deno.js` exists by the time
    `include_str!` resolves. The build is hermetic (no network, single
    `npm run build` invocation); existing `cargo xtask verify` already
    runs hub-client builds and is the natural integration point.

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
2. The `dist/` directory is gitignored — build artifacts are not committed in this repo. Fresh clones produce the file via `npm run build` (run by `cargo xtask verify` and CI before the Rust build).
3. `include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")` embeds it in the q2 binary (path is relative to `crates/quarto-core/src/engine/ts_process.rs` — four `..`s reach the repo root). Plan 1b replaces Plan 1a's `NotSupported` stub for `bundle_source()` with this `include_str!`.
4. At runtime, write the embedded string to a temp file, run `deno run --allow-all <tempfile>`

**Subprocess lifetime.** The bundle is loaded once per `TsEngineHost`
instance, and that host is project-scoped — one Deno subprocess covers
both Pass 1 and Pass 2 of a project render and every per-file
`StageContext`. Spawn is lazy (deferred until the first protocol
round-trip). See Plan 1c "Move `EngineRegistry` and `Arc<TsEngineHost>`
to `ProjectContext`" for ownership details and the grand plan's
"Project-render integration" for the lifecycle picture.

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
  `ClaimsFile`, `MarkdownForFile`, `Execute`, `IntermediateFiles`)
- [ ] Two-step lifecycle works: `LoadEngine` produces a discovery surface
  without launching; `LaunchEngine` produces an instance; messages requiring
  the wrong state return a clear error
- [ ] `target()` handled as harness-internal (never reaches the protocol)
- [ ] `dependencies()` folded into `execute`: harness calls it when
  `engineDependencies` is present, materializes files, returns q2-shaped
  `htmlDependencies` on `executeResult`
- [ ] `partitionedMarkdown` is **not** dispatched by the harness — it is
  not a protocol message in q2 (`DocumentProfile` covers the Q1 use
  cases; see grand plan and ipynb-filters research plan)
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
  `dist/engine-host-deno.js` (gitignored — build artifact, not
  committed)
- [ ] Plan 1a's `bundle_source()` stub is replaced with the real
  `include_str!`; `cargo build` succeeds after `npm run build`
- [ ] `cargo xtask verify` (and CI) runs `npm run build` before the
  Rust build so the bundle exists when `include_str!` resolves
- [ ] Harness idempotency contract test passes (`loadEngine` /
  `launchEngine` repeats are no-ops; backs Plan 1a's naive-OnceLock
  reasoning)
- [ ] `quarto.htmlDependency()` engine-author helper accumulates
  registrations during `execute()` and emits them as
  `executeResult.htmlDependencies`; relative paths normalize against
  `lib_dir`
