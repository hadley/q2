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
3. Rust embeds it via `include_str!("../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")`
   in `ts_process.rs` (behind `#[cfg(not(target_arch = "wasm32"))]` with the rest of the module)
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
  // Redirect stdout so engine code can't accidentally corrupt the protocol
  const protocolOut = Deno.stdout;
  // Read JSON messages from stdin, dispatch, write responses to protocolOut
  ```
  - Read lines from stdin, parse as JSON, dispatch by `type` field
  - Write JSON response + newline to protocol stdout
  - Handle errors gracefully (catch, send error message, don't crash)

- [ ] **Must dispatch all message types** from the protocol (matching Plan 1a's
  `ToEngine` enum exactly):
    - `loadEngine` → `await import(toFileUrl(enginePath))`, validate exports,
      call `engine.init(quartoAPI)` if implemented, store the
      `ExecutionEngineDiscovery` object keyed by engine name. Return
      `loaded` with `LoadEngineResult` (name, validExtensions,
      hasPartitionedMarkdown).
    - `launchEngine` → call `engine.launch(context)`, store the resulting
      `ExecutionEngineInstance`. Return `launched` with `LaunchEngineResult`
      (canFreeze, generatesFigures).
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
       Pass the format and `lib_dir` (which q2 always provides). The
       engine writes any required widget files to `lib_dir` and returns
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

- [ ] **SIGINT handler for cancellation.** Install a Deno signal listener
    (`Deno.addSignalListener("SIGINT", handler)`) that calls
    `AbortController.abort()` on the in-flight engine Promise. The current
    request unwinds (cooperatively, if the engine respects AbortController)
    and the harness sends an `error` response with message "Operation
    cancelled". Hard-deadlocked engines in synchronous JS code can't be
    preempted; the Rust side will SIGKILL after the grace window. On
    Windows, signal-based cancellation may not work; the Rust side will
    skip directly to kill on Windows in v1 (see Plan 1a Phase 2 Windows
    note).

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

- [ ] Create `src/quarto-api.ts` — stub implementation:
  - Build a `QuartoAPI` object from `EngineHostContext` as a plain nested
    record (no registry pattern — Quarto 1's `QuartoAPIRegistry` and
    `register.ts` side-effect module are deliberately not ported).
  - For now, return stubs for every namespace that throw "not yet implemented".
    The real implementations live in `@quarto/api` and are wired in by
    Plans 2 and 3 (which replace these stubs with real factories threaded
    through `denoHost`).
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
       `.fileName` set (cached per file for identity + single read).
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
engine-host-deno harness writes responses there. If anything else writes to
stdout, the protocol is corrupted.

- The harness overrides `console.log`/`console.info`/`console.warn`/`console.error`
  to all write to **stderr** instead. This handles the common case of engines using
  `console.log` for debugging.
- Engines should use `quarto.console.*` (which writes to stderr with level prefixes)
  for diagnostics.
- We **cannot** prevent a determined engine from calling `Deno.stdout.writeSync()`
  directly — this is documented as a contract violation that will break the protocol.
- On the Rust side (Plan 1a), if a line from stdout fails to parse as JSON,
  report a clear error: "Engine wrote non-protocol output to stdout. Engine
  extensions must use stderr for diagnostics."

### Where is engine-host-deno.js at runtime?

The engine-host-deno harness is bundled into a single `.js` file using **esbuild**.

**Build pipeline:**
1. `ts-packages/quarto-engine-host-deno/esbuild.config.mjs` bundles `src/host.ts` → `dist/engine-host-deno.js`
2. The bundle is checked into git (like `quarto-system-runtime/js/dist/ejs-bundle.js`)
3. `include_str!("../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")` embeds it in the q2 binary
4. At runtime, write the embedded string to a temp file, run `deno run --allow-all <tempfile>`

The engine-host-deno bundle includes `@quarto/api` (all subpaths — text,
markdown, jupyter, format, path, system, console, crypto) and the harness
glue (host, deno-host, quarto-api, mapped-source, engine-loader) — a
single self-contained `.js` file. Only developers editing the TS harness
or `@quarto/api` code need to rebuild it.

**Bundle size note:** The bundle may be large (200-500 KB estimated, depending on
`@quarto/api/jupyter` complexity). Currently q2 only embeds ~50 KB of JS via
`include_str!`. The engine-host-deno bundle is gated behind
`#[cfg(not(target_arch = "wasm32"))]` so WASM builds don't carry it. Flagged
as a possible future concern — if the bundle grows problematically, options
include a cargo feature flag to gate the embed, or loading from a known
filesystem path instead of embedding. For now, embedding is the simplest
approach and matches the existing `quarto-system-runtime` pattern.

### Why a separate plan from 1a?

The Rust-side infrastructure (Plan 1a) and the Deno-side harness (this plan)
are independent once the protocol schema is frozen. Splitting them makes
Plan 1a focus on the Rust compile-time / trait / subprocess-management
concerns, while this plan focuses on a TypeScript package with its own build
pipeline, esbuild config, and test setup. They can be worked on in parallel
if two people are available, and the separation naturally reflects the
`@quarto/engine-host-deno` / `@quarto/engine-host-wasm` split that the
`PlatformHost` abstraction enables later.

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
  correct file and offset even through include boundaries
- [ ] MappedString serialization for `markdownForFile` responses is
  implemented and round-trips through the Rust side
- [ ] SIGINT handler is installed; cancellation arrives via signal,
  AbortController unwinds the in-flight Promise, harness responds with a
  cancellation error before the Rust grace window expires
- [ ] Lifecycle methods that are NOT on the protocol (`filterFormat`,
  `executeTargetSkipped`, `postprocess`, `canKeepSource`, `postRender`)
  are simply not dispatched — the harness has no top-level handler for them
- [ ] `denoHost: PlatformHost` in place; `quarto-api.ts` stub returns a
  QuartoAPI object where every namespace throws "not yet implemented"
  (replaced by Plans 2 and 3)
- [ ] Bundle builds cleanly with `npm run build`, produces
  `dist/engine-host-deno.js`, and the bundle is checked into git
- [ ] CI check verifies the checked-in bundle is up to date
