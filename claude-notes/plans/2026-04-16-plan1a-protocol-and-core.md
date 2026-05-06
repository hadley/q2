# Plan 1a: Protocol & Rust Core Infrastructure

**Grand plan:** [2026-04-16-ts-engine-extensions-subprocess.md](2026-04-16-ts-engine-extensions-subprocess.md)
**Depends on:** Plan 0 (SourceInfo in ExecutionContext, source_map serialization format)
**Blocks:** Plan 1b (Deno harness — needs the frozen JSON protocol schema from
Phase 1), Plan 1c (extension integration — needs `TsEngine` + trait extensions).
**Estimated sessions:** 1-2

## Overview

Build the Rust-side infrastructure for TypeScript engine extensions: the
JSON protocol types, Deno subprocess management, `ExecutionEngine` trait
extensions, and the `TsEngine` struct.

The Deno-side harness (`@quarto/engine-host-deno`) is Plan 1b — a separate
plan because once the JSON protocol schema is frozen (Phase 1 below), the
Rust-side work and the Deno-side harness are independent.

After this plan plus Plan 1b, you can spawn a Deno subprocess, send it
protocol messages covering the full `ExecutionEngineInstance` lifecycle,
and receive typed responses. Plan 1c wires this into the extension system
and detection pipeline.

## Phase order

Phase 1 → Phase 2 → Phase 3 → Phase 4

Phase 1 freezes the JSON protocol schema. Plan 1b can begin in parallel
with Phases 2-4 once Phase 1 is done.

## Work Items

### Phase 1: JSON protocol types

Define the message types used between Rust and Deno. Both sides need matching definitions.

- [ ] Create `crates/quarto-core/src/engine/ts_protocol.rs` with the protocol
  messages. The protocol covers discovery, file conversion, execute,
  post-execute, and query phases.

  **Design principle (from Plan 0 discussion):** q2 owns the rendering
  pipeline — parsing, include expansion, AST serialization. The engine
  owns file-format-specific knowledge (percent scripts, spin scripts,
  notebook conversion, ipynb-filter execution) and code execution.
  `markdownForFile` is in the protocol because the engine knows how to
  read its own file formats and is the single point where any
  format-specific filtering happens before content enters q2's parse →
  merge → profile pipeline. `target()` is harness-internal — q2
  constructs execution targets from its AST natively.
  `partitionedMarkdown` is **not** in the protocol — q2's
  `DocumentProfile` checkpoint covers Q1's project-indexing use, and
  the format-resolution YAML harvest folds into `MetadataMergeStage`
  once filtering happens inside `markdownForFile`. See the
  ipynb-filters research plan.

  **Shared subprocess model:** One Deno process hosts all TS engine extensions.
  Every message (except `Shutdown`) carries an `engine: String` field to route
  to the correct engine. Engine lifecycle in the subprocess is **two-step**:
  `LoadEngine` runs the engine module's `import()` and returns its discovery
  surface (cheap — ~10–50ms); `LaunchEngine` calls `engine.launch(context)` to
  produce the `ExecutionEngineInstance` (engine-cost — Julia: 5+s; mermaid-style:
  ~0). Discovery messages (`ClaimsLanguage`/`ClaimsFile`) only require the
  module to be loaded; instance methods (`Execute`, `MarkdownForFile`,
  `IntermediateFiles`) require it to be launched. This matches Q1's two-tier
  interface (`ExecutionEngineDiscovery` → `ExecutionEngineInstance`) and
  avoids paying launch cost during project scans that never execute the
  engine.

  This shared-subprocess model avoids spawning N Deno processes — important
  because Julia is bundled, so anyone with an additional TS engine has at least
  two. See the "Shared subprocess" design note below.

  **Lifecycle methods removed from the protocol.** `dependencies`,
  `postprocess`, `postRender`, `canKeepSource`, `filterFormat`, and
  `executeTargetSkipped` are **not** protocol messages. Q1's `dependencies()`
  flow (deferred `engineDependencies` map → resolved `PandocIncludes`) is
  collapsed by the harness inline during `execute`: when an engine returns
  `engineDependencies`, the harness immediately calls `engine.dependencies(...)`
  on the TS side and merges the resolved output into the `executeResult`
  response as a q2-shaped `htmlDependencies` array. The other Q1 lifecycle
  hooks have no q2 callers and are deferred until they do; when added, they'll
  appear as both protocol messages and trait methods using q2-native types.

  ```rust
  // Rust → Deno messages
  //
  // All variants except Shutdown carry `engine: String` for routing
  // in the shared subprocess. The engine name comes from LoadEngineResult.
  #[derive(Serialize)]
  #[serde(tag = "type")]
  enum ToEngine {
      // === Lifecycle (two-step init) ===
      // LoadEngine runs `import(enginePath)` and constructs the
      // ExecutionEngineDiscovery object. Cheap. Multiple engines
      // coexist in one subprocess; each is loaded by name.
      #[serde(rename = "loadEngine")]
      LoadEngine { engine_path: String },
      // LaunchEngine calls engine.launch(context) and tracks the
      // resulting instance. Engine-cost (Julia: 5+s).
      #[serde(rename = "launchEngine")]
      LaunchEngine { engine: String, context: EngineHostContext },
      #[serde(rename = "shutdown")]
      Shutdown,  // shuts down the entire subprocess (all engines)

      // === Discovery (ExecutionEngineDiscovery) — needs LoadEngine only ===
      #[serde(rename = "claimsLanguage")]
      ClaimsLanguage { engine: String, language: String, first_class: Option<String> },
      #[serde(rename = "claimsFile")]
      ClaimsFile { engine: String, file: String, ext: String },

      // === Instance methods — need LaunchEngine ===
      #[serde(rename = "markdownForFile")]
      MarkdownForFile { engine: String, file: String },
      #[serde(rename = "execute")]
      Execute { engine: String, options: TsExecuteOptions },
      #[serde(rename = "intermediateFiles")]
      IntermediateFiles { engine: String, input: String },
      // Note: target() is harness-internal, not a protocol message.
      // The harness checks if the engine implements target(), calls it
      // if so, and uses the result (including the opaque `data` cookie)
      // to build the ExecutionTarget for execute(). All on the Deno side —
      // q2 never sees target() results or the engine cookie.
  }

  // Deno → Rust messages
  #[derive(Deserialize)]
  #[serde(tag = "type")]
  enum FromEngine {
      // === Lifecycle ===
      #[serde(rename = "loaded")]
      Loaded { discovery: LoadEngineResult },
      #[serde(rename = "launched")]
      Launched { instance: LaunchEngineResult },
      #[serde(rename = "error")]
      Error { message: String, stack: Option<String> },

      // === Discovery responses ===
      #[serde(rename = "claimsLanguageResult")]
      ClaimsLanguageResult { result: Option<i32> },
      #[serde(rename = "claimsFileResult")]
      ClaimsFileResult { result: bool },

      // === Instance method responses ===
      #[serde(rename = "markdownForFileResult")]
      MarkdownForFileResult { result: TsMappedStringWithMap },
      #[serde(rename = "executeResult")]
      ExecuteResult { result: TsExecuteResult },
      #[serde(rename = "intermediateFilesResult")]
      IntermediateFilesResult { result: Option<Vec<String>> },
  }
  ```

  **Quarto 1 `ExecutionEngineInstance` coverage:**

  | Method | Protocol message | Notes |
  |--------|-----------------|-------|
  | `claimsLanguage(lang, firstClass)` | `ClaimsLanguage` → `ClaimsLanguageResult` | Discovery; needs LoadEngine only. |
  | `claimsFile(file, ext)` | `ClaimsFile` → `ClaimsFileResult` | Discovery; needs LoadEngine only. May read file content. |
  | `markdownForFile(file)` | `MarkdownForFile` → `MarkdownForFileResult` | Non-QMD files only (percent scripts, etc.). For QMD files, q2 handles parsing directly. Needs LaunchEngine. |
  | `target(file, quiet, md)` | **Harness-internal** | Not a protocol message or Rust trait method. The harness checks if the TS engine implements `target()`, calls it if so, uses the result (including opaque `data` cookie) to build `ExecutionTarget` for `execute()`. All Deno-side — q2 never sees target() results. If engine doesn't implement it, harness constructs from `TsExecuteOptions` fields. |
  | `partitionedMarkdown(file, fmt)` | **Deferred** | Not a q2 protocol message and not on the q2 trait. Q1 has 8 caller sites for `partitionedMarkdown`, but only **two pass a real `format`** to invoke the filter-aware path — `project/project-index.ts:102` (project indexing) and `command/render/render-contexts.ts:632` (pre-execute filter-YAML harvest). Those are subsumed by q2's `DocumentProfile` checkpoint and the natural `MetadataMergeStage` cascade; ipynb-filter support folds into `markdown_for_file`. The remaining 6 callers (inspect, project-config, book-config, serve, project, render-shared) consume markdown/yaml without filter awareness, and q2's AST + meta from earlier stages are equivalent or superior to those partitions. See [ipynb-filters research plan](2026-04-23-ipynb-filters-and-engine-partitioning.md) for the rationale and trade-offs. |
  | `execute(options)` | `Execute` → `ExecuteResult` | Core execution. Harness folds `dependencies()` into this round-trip — see the dependencies translation note below. |
  | `dependencies(options)` | **Harness-internal** | Q1's deferred `engineDependencies` → `PandocIncludes` resolution. The harness calls `engine.dependencies(...)` itself when an execute response includes `engineDependencies`, and merges the resolved files into `executeResult.htmlDependencies`. Not a protocol message; q2 receives the resolved q2-shaped form. **Failure semantics:** if `engine.dependencies(...)` throws after a successful `execute(...)`, the harness reports the failure as a hard error via `FromEngine::Error` (not a partial `executeResult`). q2 surfaces it as `ExecutionError::ExecutionFailed` and the render fails. This matches Q1's behavior — Q1 bubbles `dependencies()` errors up the same way. No partial-result shape is defined. |
  | `intermediateFiles(input)` | `IntermediateFiles` → `IntermediateFilesResult` | File list query. Needs LaunchEngine. |
  | `filterFormat`, `executeTargetSkipped`, `postprocess`, `canKeepSource`, `postRender` | **Deferred** | No q2 caller exists. When q2 grows callers, they'll appear as both trait methods (q2-native types) and protocol messages. |
  | `run(options)` | **Not included** | Interactive mode — fundamentally different (long-running, not request/response). Defer to a future plan. |
- [ ] Define `EngineHostContext` struct. This is a q2 invention (Quarto 1 engines
  run in-process and don't need serialized context). It carries only static/global
  and project-level information — per-document and per-format info arrives in
  per-call messages like `TsExecuteOptions`. Sent **once per engine launch**
  (not once per subprocess) — each `LaunchEngine` message carries it. In
  practice all engines in a project share the same context, but the protocol
  doesn't enforce this. See the Protocol Data Types appendix for the full struct
  definition.
- [ ] Define protocol data types — all strongly typed, no `serde_json::Value`.
  Every field that crosses the protocol boundary has a defined Rust type.
  See the **Protocol Data Types** appendix at the end of this file for the full
  struct definitions.
- [ ] Write unit tests for serialization/deserialization round-trips. One test per message
  type — each test constructs the Rust struct, serializes to JSON, and verifies the JSON
  shape matches what the Deno side expects. Then deserializes back and checks equality.

  **Message envelope tests** (verify `type` tag and camelCase field names):
  - Test each `ToEngine` variant: `LoadEngine`, `LaunchEngine`, `Shutdown`,
    `ClaimsLanguage`, `ClaimsFile`, `MarkdownForFile`, `Execute`,
    `IntermediateFiles`
  - Test each `FromEngine` variant: `Loaded`, `Launched`, `Error`,
    `ClaimsLanguageResult`, `ClaimsFileResult`, `MarkdownForFileResult`,
    `ExecuteResult`, `IntermediateFilesResult`

  **Data type round-trip tests:**
  - `LoadEngineResult` — name, valid_extensions
  - `LaunchEngineResult` — can_freeze, generates_figures
  - `EngineHostContext` — with and without project_dir
  - `TsMappedStringWithMap` — with and without file_name, with source_map entries
  - `TsSourceMapEntry` — verify serialization of byte-range pieces
  - `TsFormatInfo` — `identifier` populated, `metadata` map populated; round-trip preserves key order in stable iterator-tests
  - `TsFormatIdentifier` — all fields
  - `TsMetadataValue` — each variant (String, Bool, Number, Array, Map, Null)
  - `TsExecuteOptions` — verify metadata map and source_map serialization
  - `TsExecuteResult` — all optional fields present, then all absent;
    with and without `htmlDependencies` populated
  - `TsHtmlDependency` — name, stylesheets, scripts (paths)
  - `TsPandocIncludes` — all three include locations
  - `TsPandocAttr` — with classes and keyvalue pairs

  **Error handling tests:**
  - Malformed JSON → clear parse error
  - Unknown `type` tag → clear "unknown message" error
  - Missing required field → clear serde error with field name
  - Wrong type for a field (e.g., string where bool expected) → clear error
- [ ] Define `TsExecuteOptions` (full struct in the **Protocol Data Types
  appendix**). This bridges q2's API to Quarto 1's API:

  **q2 side:** `ExecutionEngine::execute(input: &str, ctx: &ExecutionContext)` receives a QMD string (serialized from the AST after include expansion) and a context with SourceInfo (from Plan 0).

  **Quarto 1 side:** The TS engine expects `ExecuteOptions` containing:
  - `target: ExecutionTarget` — `{ source, input, markdown: MappedString, metadata, data?: unknown, preEngineExecuteResults?: HandlerContextResults }`. `data` is the engine cookie returned by `target()` (harness-internal — see the coverage table). `preEngineExecuteResults` carries pre-engine cell-handler output (ojs/mermaid/dot); q2 has no cell-handler pipeline yet, so this is deferred until q2 ports cell handlers (see HANDLED_LANGUAGES discussion below).
  - `format: Format` — nested object with `pandoc.to`, `execute.*` (daemon, cache), figure options, etc.
  - `resourceDir`, `tempDir`, `libDir`, `projectDir`, `cwd`, `params`, `quiet`

  The Deno harness bridges this: it receives `TsExecuteOptions` from q2, wraps the QMD text as a `MappedString`, and constructs the `ExecutionTarget` and `Format` objects the engine expects. Unlike the original plan, the harness does NOT need to call `quarto.markdownRegex.extractYaml()` — q2 provides the pre-extracted metadata directly.

  **q2-side construction is confined to `TsEngine`.** All `TsMetadataValue`,
  `TsFormatInfo`, `TsSourceMapEntry`, etc. are constructed inside
  `crates/quarto-core/src/engine/ts_engine.rs` from q2-native sources:
  - `format.metadata` ← extracted from `DocumentAst.meta` (`ConfigValue`)
    at `EngineExecutionStage` time, converted to
    `HashMap<String, TsMetadataValue>` per the conversion rules in the
    "ConfigValue → TsMetadataValue" appendix section. **Single flat
    map** — no Rust-side partition into execute/render/pandoc/metadata
    sub-buckets. The harness performs that partition using Q1's
    canonical key lists from `@quarto/types` (Q1's existing types
    package; not to be confused with the future Q2 `@quarto/api`
    runtime-helpers package).
  - `format.identifier` ← built from `StageContext.format` (q2-native
    `Format`): `target_format`, `display_name`, `extension_name → base_format`.
  - `params` ← extracted from `format.metadata["params"]` if present.
  - `source_map` ← flattened from `ExecutionContext.source_info` (Plan 0).
  - `handled_languages` ← from a shared constant `HANDLED_LANGUAGES`
    (see Phase 4); knitr's existing `KnitrExecuteParams.handled_languages`
    list is migrated to read from this constant in the same edit.

  No Ts* protocol type is constructed outside `ts_engine.rs`. The trait,
  `ExecutionContext`, and `ExecuteResult` see only q2-native types.

  Fields used by the Julia engine (our validation target) — all reads
  happen on the harness side after partition:
  - `format.execute["daemon"]`, `["fig-format"]`, `["fig-dpi"]`
  - `format.render["keep-hidden"]`, `["fig-pos"]`, `["produce-source-notebook"]`
  - `format.pandoc["to"]`
  - The whole `format.execute` map (passed to `jupyter.toMarkdown`)
  - The whole `format.pandoc` map (passed to format detection helpers)
  
  See `~/src/quarto-cli/src/resources/extension-subtrees/julia-engine/src/julia-engine.ts`.

### Phase 2: Shared subprocess management

Spawn and manage the shared Deno subprocess that hosts all TS engine extensions.

- [ ] Define `EngineTransport` trait in `crates/quarto-core/src/engine/ts_process.rs`:
  ```rust
  /// Transport abstraction for the engine subprocess protocol.
  /// Currently only StdioTransport exists. A future WebSocketTransport
  /// would enable running the engine host as a standalone server
  /// (e.g., for WASM hub-client needing filesystem/process access).
  pub trait EngineTransport: Send {
      fn send(&mut self, msg: &ToEngine) -> Result<()>;
      fn recv(&mut self) -> Result<FromEngine>;
      fn shutdown(&mut self) -> Result<()>;
  }
  ```

- [ ] Implement `StdioTransport`:
  ```rust
  pub struct StdioTransport {
      child: std::process::Child,
      stdin: BufWriter<ChildStdin>,
      stdout: BufReader<ChildStdout>,
  }
  impl EngineTransport for StdioTransport { /* JSON lines over stdio */ }
  ```

- [ ] Create `TsEngineHost` — the shared subprocess manager:
  ```rust
  pub struct TsEngineHost {
      transport: Mutex<Option<Box<dyn EngineTransport>>>,
  }

  impl TsEngineHost {
      pub fn new() -> Self;
      /// Ensure the subprocess is running. Lazily spawns on first call.
      pub fn ensure_started(&self) -> Result<()>;
      /// Send LoadEngine for the given module path, receive Loaded.
      /// Cheap (~10–50ms). Required before discovery calls.
      pub fn load_engine(&self, engine_path: &Path) -> Result<LoadEngineResult>;
      /// Send LaunchEngine for the (already-loaded) engine, receive
      /// Launched. Engine-cost. Required before instance calls.
      pub fn launch_engine(&self, engine: &str, ctx: &EngineHostContext)
          -> Result<LaunchEngineResult>;
      /// Send a message routed to a specific engine (by name).
      pub fn send(&self, msg: &ToEngine) -> Result<()>;
      /// Receive the next response.
      pub fn recv(&self) -> Result<FromEngine>;
      /// Shut down the entire subprocess (all engines).
      pub fn shutdown(&self) -> Result<()>;
  }
  ```
  The `TsEngineHost` is **shared across all TS engines** in a project
  render and across both passes of project rendering (Pass 1's
  `EngineClaimsFileStage` may trigger spawn; Pass 2's
  `EngineExecutionStage` reuses the running subprocess). It lives
  inside `EngineRegistry`'s `TsEngine` instances as `Arc<TsEngineHost>`
  clones. The registry itself is **constructed by `ProjectPipeline`**
  (`crates/quarto-core/src/project/orchestrator.rs`) at project init,
  after extension discovery and before Pass 1 begins, stored as
  `Arc<EngineRegistry>`, and threaded into every per-document
  `StageContext` as `engines: Arc<EngineRegistry>`. The registry's
  `engines` map is frozen once the `Arc` is handed out — Plan 1c's
  discovery model has to fully complete extension loading before
  Pass 1 starts. Inner mutation inside `TsEngine`'s `OnceLock`/`Mutex`
  caches is unaffected. The existing `RenderConfig::engine_registry`
  test override (`crates/quarto-core/src/pipeline.rs:112`) continues
  to work — `ProjectPipeline` checks it before constructing fresh.
  See Plan 1c for the construction-site details. Single-doc renders
  use `DefaultProjectType` and follow the same path.

- [ ] **Ship the placeholder bundle file** at
    `ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js`. Plan 1a
    creates this file (and the parent directories) with the placeholder
    content shown in "Bundle embedding" below. Commit it to git so
    `include_str!` succeeds in fresh clones. Plan 1b replaces the file
    contents (not the path) with the real esbuild output.
- [ ] Spawn Deno with: `deno run --allow-all <engine-host-deno.js>`
  - `--allow-all` because engine extensions need file/net/process access
  - Consider more granular permissions later
- [ ] Handle Deno not being installed: check PATH, clear error message
- [ ] Handle process crashes: detect unexpected EOF on stdout, mark subprocess
    dead, fail the in-flight render. **One subprocess per project render** —
    spawned once at first need, lives across Pass 1 + Pass 2 + every per-file
    render, shut down at end of project render. On crash/timeout/cancel, q2
    surfaces the failure to the user and the render aborts; in practice q2
    process exit ends the subprocess too, so respawn-for-recovery within a
    single render is moot. (If a future architecture wants to recover and
    continue, that would lazily respawn for the next document, with the
    blast-radius costs noted in the design notes — but Plan 1a does not
    promise that behavior.)
- [ ] **Per-request timeouts.** Each protocol round-trip has its own timeout window:
    - Discovery (`LoadEngine`, `ClaimsLanguage`, `ClaimsFile`): **10s fixed**.
      `LoadEngine` should be ~50ms; claims_* near-instant; 10s is generous.
    - Instance methods (`LaunchEngine`, `MarkdownForFile`,
      `IntermediateFiles`): use the execute timeout.
    - `Execute`: **default 5min**, configurable via `execute.timeout` in
      `_quarto.yml` or document frontmatter (in seconds).
    Timeouts apply to individual round-trips, not to the subprocess lifetime.
- [ ] **Timeout response: SIGKILL.** When a per-request timeout fires, kill
    the subprocess immediately (`child.kill()` — SIGKILL on Unix,
    `TerminateProcess` on Windows). Report the timeout via
    `ExecutionError::ExecutionFailed` with an indication of which engine and
    operation timed out.

    No SIGINT-then-grace step. We deliberately do not implement cooperative
    cancellation: TS engine extensions almost always block on socket I/O to a
    daemon (Julia server, Jupyter kernel, R subprocess), and aborting a JS-side
    `AbortSignal` would unwind the `fetch`/socket call but not stop the
    daemon's computation, leaving its state ambiguous and the next request
    likely to hang too. SIGKILL on the harness is the honest path. See "Known:
    shared subprocess blast radius" in the design notes for the trade-off.
- [ ] **Cancellation wiring.** `StageContext.cancellation` is observed inside
    `TsEngineHost::send`/`recv`. A user-driven cancel (Ctrl+C) goes through the
    same SIGKILL flow as a timeout — `child.kill()`, then the next operation
    on the transport sees EOF and surfaces the cancellation up the stack.
- [ ] **Malformed protocol output.** If a line from stdout fails to parse as
    JSON, the subprocess is considered compromised: kill immediately, report:
    "Engine wrote non-protocol output to stdout. The most likely cause is
    `console.log` or `console.info` — these write to stdout in Deno. Use
    `console.error`, `console.warn`, or `quarto.console.*` for diagnostics."
- [ ] **Stderr forwarding.** `TsEngineHost::ensure_started` spawns a dedicated
    reader thread per subprocess (using `std::thread::spawn` — q2 is sync at
    this layer). The thread reads line-buffered, parses level prefixes
    (`[INFO]`/`[WARN]`/`[ERROR]`) and routes to q2's diagnostic system at the
    matching level. Lines without a prefix are logged at INFO. Thread
    terminates on EOF. On SIGKILL (timeout/cancel/crash path), the
    subprocess's stderr pipe closes as part of process exit; the thread
    sees EOF and terminates cleanly via the same code path. Standard
    POSIX/Windows pipe semantics — no thread leak, no special teardown
    needed.
- [ ] Write test: spawn a simple Deno script, send/receive multiple messages on the same process
- [ ] Write test: timeout path — slow engine response → SIGKILL → clear
    timeout error naming the engine and operation
- [ ] Write test: malformed stdout output → subprocess killed, clear diagnostic
    naming `console.log`/`console.info` as likely cause

### Phase 3: ExecutionEngine trait — discovery + file conversion

Extend the `ExecutionEngine` trait with discovery and `markdown_for_file`.
**All trait surface uses q2-native types only.**

Q1's other lifecycle hooks (`filterFormat`, `executeTargetSkipped`,
`postprocess`, `canKeepSource`, `postRender`, `dependencies`,
`partitionedMarkdown`) are intentionally **not** added to the trait.
For most of them, no q2 caller exists, and adding q2-native equivalents
without a real second implementer would calcify the design prematurely.
For `partitionedMarkdown` specifically, q2's pipeline shape replaces the
need: `DocumentProfile` (post-merge, pre-mutation checkpoint) carries
the title/heading/draft data project-scoped features read, and
filter-aware notebook conversion folds into `markdown_for_file`. See
`claude-notes/plans/2026-04-23-ipynb-filters-and-engine-partitioning.md`.

**Quarto 1 references:**
- `ExecutionEngineDiscovery` in `src/execute/types.ts` — discovery interface
- `ExecutionEngineInstance` in `src/execute/types.ts` — full lifecycle interface

- [ ] **Add `ExecutionError::NotSupported(&'static str)` variant** to
  `crates/quarto-core/src/engine/error.rs`. Used by trait method defaults to
  signal "this engine doesn't implement X." The constructor `not_supported`
  follows the existing pattern.

- [ ] Add **discovery methods** to `ExecutionEngine` trait with defaults:
  ```rust
  fn valid_extensions(&self) -> Vec<String> { Vec::new() }
  fn claims_language(&self, _language: &str, _first_class: Option<&str>) -> Option<i32> { None }
  fn claims_file(&self, _file: &str, _ext: &str) -> bool { false }
  ```

- [ ] Add **file conversion method** with q2-native return type:
  ```rust
  /// Convert a non-QMD file to QMD text. Called only for files this
  /// engine claimed via `claims_file`. For QMD files, q2 handles
  /// parsing directly and this method is never called.
  ///
  /// Returns (qmd_text, source_info) where source_info maps byte ranges
  /// in the returned QMD back to the original file. For engines that
  /// don't track provenance (e.g., percent-script conversion), use
  /// `SourceInfo::default()`.
  fn markdown_for_file(
      &self,
      _file: &Path,
      _runtime: &Arc<dyn SystemRuntime>,
  ) -> Result<(String, SourceInfo), ExecutionError> {
      Err(ExecutionError::not_supported("markdown_for_file"))
  }
  ```
  The `runtime` parameter is the q2-canonical FS abstraction; engines that
  need to read the file use it. `TsEngine` ignores `runtime` (subprocess
  reads files via Deno) and translates `TsMappedStringWithMap` (with its
  `source_map` field) into a `SourceInfo::Concat` at the boundary. The
  separate "filename for attribution" channel that the protocol carries
  (`TsMappedString.file_name`) is collapsed into `SourceInfo` — q2-native
  callers don't need a separate filename string when SourceInfo already
  carries provenance.

  **Not on Rust trait** (harness-internal for TS engines):
  - `target()` — q2 constructs execution target data from its AST. TS
    engines may implement it for Quarto 1 API compat (transient notebooks,
    kernelspec). The harness builds the `ExecutionTarget` from
    `TsExecuteOptions` fields when the engine doesn't implement it.
  - `dependencies()` — Q1's deferred-deps resolution flow. The harness
    folds this into `execute` (see Phase 1 protocol notes); q2 receives a
    resolved q2-shaped `Vec<HtmlDependency>` on `ExecuteResult`, not the
    deferred map.

- [ ] Implement on built-in engines:
  - **JupyterEngine**: no `claims_language` overrides (returns `None`
    for all languages, matching Quarto 1 where Python also relied on
    the Phase 4 fallback). **Deliberate q2 interface change:** Jupyter
    no longer claims "julia" explicitly (Quarto 1 did this as a
    backward-compatibility hack — `claimsLanguage` in jupyter.ts:113–117
    returns `true` for "julia"), removing the priority conflict with
    the Julia extension. Jupyter still handles all unclaimed
    computational languages via the Phase 4 fallback, so `{julia}`
    blocks without the Julia extension still work via Jupyter's
    kernel. **`claims_file`, `valid_extensions`, and `markdown_for_file`
    use the trait defaults for now** — Jupyter does not claim
    `.ipynb` or percent scripts in the scope of these plans. Built-in
    non-QMD support is documented as future work in Plan 1c (its
    "Future Work: Built-in engine percent/spin script support"
    section); doing it well requires a Rust port of Q1's
    `markdownFromJupyterPercentScript` plus an `.ipynb` parser,
    neither of which has a current q2 consumer. The trait machinery
    is shipped here so that the future implementation is a drop-in.
    ipynb-filter handling, when implemented, lives inside Jupyter's
    `markdown_for_file` override (see ipynb-filters research plan).
  - **KnitrEngine**: `claims_language("r") → Some(1)`. **No
    `claims_file` / `valid_extensions` overrides** (same scope
    decision: spin-script support is future work). Trait default for
    `markdown_for_file` for now.
  - **MarkdownEngine**: returns defaults (claims nothing).

- [ ] **Promote knitr's hardcoded `["ojs", "mermaid", "dot"]` to a shared
  constant.** Add `pub const HANDLED_LANGUAGES: &[&str] = &["ojs", "mermaid",
  "dot"]` in `crates/quarto-core/src/engine/mod.rs`. Update
  `crates/quarto-core/src/engine/knitr/mod.rs` to read from it instead of
  hardcoding the list. `TsEngine::execute` reads from the same constant
  when populating `TsExecuteOptions.handled_languages`.

  **Semantics: instruction, not documentation.** This list tells the engine
  which language blocks to **leave alone** in its output — q2 will handle
  them downstream via cell handlers (today: ojs, mermaid, dot — none of
  these are real cell handlers in q2 yet, but the protocol contract is
  established now so it doesn't change later). Engines take the whole
  document and return the whole document, so they need to know which
  blocks not to execute. Knitr's R subprocess already follows this
  contract; TS engines must follow the same. When q2 grows real cell
  handlers, this constant migrates to a registry — single source of
  truth in the meantime.

- [ ] **Relocate `HtmlDependency` and friends to `quarto-core::dependency`.**
  Currently `pampa::lua::{HtmlDependency, TextInclude, IncludeLocation}` live
  inside `pampa::lua`, gated by `#[cfg(not(target_arch = "wasm32"))]`
  (`crates/pampa/src/lua/mod.rs:38`). Move the types to
  `crates/quarto-core/src/dependency.rs` (which already owns the consumer
  helpers). `pampa::lua` re-exports them. The intent is to land
  `html_dependencies: Vec<HtmlDependency>` on `ExecuteResult` without
  forcing `quarto-core` consumers to depend on the `pampa::lua` module.

  > **CLARIFY LATER.** Earlier drafts of this plan described the gate as
  > `#[cfg(feature = "lua-filter")]`; that was inaccurate. The real gate is
  > the WASM exclusion above. Revisit whether the relocation still buys
  > what we want once we look at how `quarto-core` actually pulls in
  > `pampa` today, and whether `ExecuteResult.html_dependencies` needs any
  > WASM gating of its own.

- [ ] **Add `html_dependencies: Vec<HtmlDependency>` to `ExecuteResult`** in
  `crates/quarto-core/src/engine/context.rs`. `EngineExecutionStage` calls
  `crate::dependency::store_html_dependencies` on this field after each
  execute, in addition to the existing `ctx.includes` plumbing. This is the
  q2-native landing site for engine-emitted HTML deps; the harness collapses
  Q1's two-phase `engineDependencies → dependencies()` into the single
  resolved shape (see Phase 1).

  **Deferred q2-native fields:** `preserve` (HTML preservation /
  postprocess) and `pandoc` (format-affecting options) are NOT added to
  `ExecuteResult` in this plan. They have no q2 consumer (no postprocess
  stage; format mutation is upstream of execute). When q2 grows the
  consumers, the harness will translate from Q1's deferred shape into
  q2-native fields. See `claude-notes/plans/2026-04-18-html-js-deps-design.md`
  for the broader JS-deps story.

- [ ] Write tests for built-in engine claiming: knitr's
  `claims_language("r")` returns `Some(1)`; Jupyter's `claims_language`
  returns `None` for all inputs (including the deliberately-removed
  "julia" claim); markdown returns defaults for everything. No
  `claims_file` tests for built-ins — they use the trait default
  (returns `false`), which is checked once via the trait-default test
  below.
- [ ] Write tests for default `markdown_for_file` returning `NotSupported`.

### Phase 4: TsEngine struct

The Rust struct that implements `ExecutionEngine` by delegating to the shared subprocess.

- [ ] Create `crates/quarto-core/src/engine/ts_engine.rs`:
  ```rust
  pub struct TsEngine {
      /// The registry key under which this TsEngine was inserted —
      /// either the `name` declared in `_extension.yml` (declared
      /// path) or the extension id (lazy-alias path). Used for log
      /// messages and as the value returned by `name()` until/unless
      /// the lazy-alias resolution updates it.
      name: String,
      /// Whether `name` was declared up-front in `_extension.yml`.
      /// When `true`, the first `LoadEngine` validates that
      /// `LoadEngineResult.name == self.name` and errors on mismatch.
      /// When `false`, the first `LoadEngine` records the runtime
      /// name in the registry's alias map.
      name_declared: bool,
      bundle_path: PathBuf,             // Path to the bundled .js file
      host: Arc<TsEngineHost>,          // Shared subprocess (from EngineRegistry)
      // Two-step init state machine.
      // None: not yet loaded. Some: module loaded, discovery available.
      discovery: OnceLock<LoadEngineResult>,
      // None: not yet launched. Some: instance running, execute/etc. available.
      instance: OnceLock<LaunchEngineResult>,
      // Cache of claims_language(language, first_class) results.
      // Sound iff the engine's claimsLanguage is a pure function of its
      // inputs — see "Cache determinism contract" in design notes.
      claims_language_cache: Mutex<HashMap<(String, Option<String>), Option<i32>>>,
      // Cache of claims_file(path, ext) results, scoped to one
      // project render (the `Arc<EngineRegistry>` lifetime owned by
      // `ProjectPipeline`). Engines may inspect file content (Julia
      // checks for `# %%` percent-script markers); without this
      // cache, project scans re-read the same files for every
      // (file, engine) pair.
      // Cache key is the canonical path; the ext argument is derived
      // from the path so it isn't part of the key.
      claims_file_cache: Mutex<HashMap<PathBuf, bool>>,
      // Static hints from _extension.yml (see Plan 1c).
      // None: not declared by the extension author.
      // Some(empty): explicit "claims none" — silent, no dynamic call.
      // Some(non-empty): pre-filter; only consult subprocess if input matches.
      language_hints: Option<Vec<String>>,
      file_extension_hints: Option<Vec<String>>,
  }
  ```
  `TsEngine` does NOT own the subprocess — it shares `TsEngineHost` with other
  TS engines via `Arc`. The transport `Mutex` is inside `TsEngineHost`, not
  `TsEngine`.

  **`Send + Sync` is satisfied at the type level** because `Arc<TsEngineHost>`,
  `OnceLock`, and `Mutex<HashMap>` are all `Send + Sync`. Required by the
  existing `Arc<dyn ExecutionEngine>` registry contract (`engine/registry.rs`).

  **Concurrent correctness** under future multi-threaded access (e.g., the
  rayon-per-worker parallelism the orchestrator's docstring foreshadows) is
  achieved by Plan 1b's idempotent harness lifecycle handling, not by Rust-side
  double-checked locking. See "Race-free init via harness idempotency" below.

- [ ] **Two-step lazy lifecycle.** Three internal helpers (not on the trait —
  called from inside trait method impls):
  - `ensure_loaded(&self) -> Result<&LoadEngineResult>` — ensures the
    shared subprocess is running (`host.ensure_started()`), then sends
    `LoadEngine` if `discovery` is empty. Cheap (~10–50ms total). Required
    before any discovery method.
  - `ensure_launched(&self) -> Result<&LaunchEngineResult>` — calls
    `ensure_loaded` first, then sends `LaunchEngine` if `instance` is empty.
    Engine-cost (Julia: 5+s). Required before any instance method.
  - `name()` and `is_available()` are local-only — never touch the
    subprocess.
  Shutdown is on `TsEngineHost`, not per-engine. Called at end of
  project render by `ProjectPipeline`'s tear-down path (the
  `Arc<EngineRegistry>` constructed by `ProjectPipeline` is the
  lifetime root that owns all `Arc<TsEngineHost>` clones; when the
  pipeline drops at the end of the project render, the last `Arc`
  drop triggers shutdown).

- [ ] **Race-free init via harness idempotency.** `ensure_loaded` and
  `ensure_launched` use naive `OnceLock<T>` (read `get()`, send the
  protocol message, write `set()`) — no `Mutex<()>` for double-checked
  locking. Today this is correct because the pipeline runs single-threaded
  (`?Send` async, `pollster::block_on`). Under future multi-threaded
  access (rayon-per-worker), two callers can race the same `(engine,
  ensure_loaded)` or `(engine, ensure_launched)` sequence: both pass the
  `is_none()` check, both serialize through the host's transport mutex
  one-after-the-other, both land at `set()`. The race is benign because
  Plan 1b's harness handles repeat `LoadEngine` / `LaunchEngine` for the
  same engine name idempotently — cache hit, no re-execution of
  `import()` or `engine.launch(context)`. The late `set()` fails
  silently (`OnceLock` already initialized); both callers read the same
  value via `discovery.get().unwrap()` / `instance.get().unwrap()`. Cost
  under contention is at most one extra round-trip per racer, serialized
  through the transport mutex. No daemon double-spawn, no kernel
  resource leak.

  Why not `Mutex<()> + OnceLock<T>` double-checked locking? The
  closest analog in the q2 tree (`JupyterDaemon` —
  `crates/quarto-core/src/engine/jupyter/daemon.rs`) uses naive
  `OnceLock` plus a per-key check in the daemon's session map without
  init-mutex serialization. Adopting double-checked locking here would
  introduce a pattern that doesn't exist anywhere else in the codebase.
  Idempotent lifecycle on the harness side is the right place to put
  the obligation: the harness already maintains a
  `Map<engineName, { discovery, instance? }>`, so the work is a few-line
  contract addition rather than a new Rust idiom.

  **Test:** Plan 1a Phase 4 adds a regression test that races two
  `ensure_launched` calls (two threads, `Barrier` synchronizing the
  start), instruments the harness to count `engine.launch()`
  invocations, and asserts exactly one. The test only fails if Plan 1b's
  idempotency contract regresses.

- [ ] Implement `ExecutionEngine` trait — all methods that touch the
  subprocess go through `ensure_loaded` or `ensure_launched`:

  **Existing trait methods:**
  - `name()` → `self.name` (no subprocess call)
  - `is_available()` → check Deno in PATH + bundle file exists (no subprocess call)
  - `can_freeze()` → if launched, `self.instance.get().can_freeze`; if not,
    conservative `false` (no subprocess call to find out)
  - `execute(input, ctx)` → `ensure_launched`, build `TsExecuteOptions` from
    `ctx`. Translation: `doc.ast.meta` (`ConfigValue`) → flat
    `HashMap<String, TsMetadataValue>` per "ConfigValue → TsMetadataValue"
    appendix; q2's `Format` → `TsFormatIdentifier` (the three identifier
    fields engines actually consume; q2's other `Format` fields stay on
    the q2 side); both packed into a single `TsFormatInfo`. `SourceInfo` →
    `Vec<TsSourceMapEntry>` per "Source-map flattening" below.
    `HANDLED_LANGUAGES` constant → `handled_languages`. Send `Execute`,
    recv `ExecuteResult`, translate the response back to q2-native
    `ExecuteResult` (`html_dependencies` from `TsHtmlDependency[]`,
    `includes` from `TsPandocIncludes`, etc.).
  - `intermediate_files(input_path)` → `ensure_launched`, send
    `IntermediateFiles`, recv result, translate `Vec<String>` → `Vec<PathBuf>`.

  **Discovery methods (defined in Phase 3):**
  - `valid_extensions()` → **hints are the source of truth pre-load.**
    Q1's `validExtensions()` is consulted in two dispatch sites that
    Plan 1c's dispatcher needs to match: a per-file pre-gate inside
    `fileExecutionEngine` (`~/src/quarto-cli/src/execute/engine.ts:312-318`)
    that rejects files whose extension no engine declares, and a
    project-wide aggregate (`engine.ts:140-144`) used for project file
    discovery. In Q1 these calls are sync, in-process, free; in q2
    they would force a `LoadEngine` round-trip per TS engine just to
    answer "do you handle `.qmd`?" The rule is therefore:
    - `file_extension_hints == Some(...)` → return the hints directly,
      no load. Hints are the authoritative answer pre-load.
    - `file_extension_hints == None` → fall back to
      `ensure_loaded` and return `discovery.valid_extensions`. Engines
      that want fast project-level discovery should declare hints.
    Hint-validation at load time (below) catches mismatches between
    declared hints and runtime `valid_extensions`.
  - `claims_language(language, first_class)` → **hints are the source of
    truth pre-load**:
    - `language_hints == Some(empty)` → return `None` (no load — explicit
      "claims none").
    - `language_hints == Some(non-empty)` and language not in list →
      return `None` (no load — pre-filter rejection).
    - `language_hints == Some(non-empty)` and language IS in list →
      check `claims_language_cache`; on miss, `ensure_loaded`, send
      `ClaimsLanguage`, recv `ClaimsLanguageResult`, cache, return.
    - `language_hints == None` (no hints declared) → check
      `claims_language_cache`; on miss, `ensure_loaded`, send
      `ClaimsLanguage`, recv `ClaimsLanguageResult`, cache, return.
      Engines that want to avoid loading on first dispatch should
      declare hints.
    Harness converts JS `false` → `null`, `true` → `1`, number →
    `Math.trunc()` to `i32`. Negative values allowed.
  - `claims_file(file, ext)` → **hints are the source of truth pre-load**:
    - `file_extension_hints == Some(empty)` → return `false` (no load —
      explicit "claims none").
    - `file_extension_hints == Some(non-empty)` and ext not in list →
      return `false` (no load — pre-filter rejection).
    - `file_extension_hints == Some(non-empty)` and ext IS in list →
      check `claims_file_cache` keyed on the canonical path; on hit,
      return cached. On miss: `ensure_loaded`, send `ClaimsFile`,
      recv `ClaimsFileResult`, cache, return.
    - `file_extension_hints == None` (no hints declared) → check
      `claims_file_cache`; on miss: `ensure_loaded`, send `ClaimsFile`,
      recv `ClaimsFileResult`, cache, return. Engines that want to
      avoid loading on first dispatch should declare hints.

    The cache is scoped to one project render — same lifetime as
    the `Arc<EngineRegistry>` constructed by `ProjectPipeline` and
    the `Arc<TsEngineHost>` clones it owns. A project scan that
    consults N engines for M files would otherwise pay
    N×M file reads (engines like Julia inspect content for
    percent-script markers); the cache reduces that to N×M results
    but ≤M file reads per engine. The cache assumes the file's
    content does not change *during* the render — a reasonable
    invariant since q2 reads inputs once at pipeline entry.
    Engine-content-aware caching across renders is out of scope
    (would require mtime/hash invalidation; the Phase-8 profile
    cache does this for `DocumentProfile`, not for engine claims).

  **Hint validation at load time:** when `LoadEngine` returns
  `discovery.valid_extensions`, validate that any non-empty
  `file_extension_hints` superset-contains it. If the engine claims
  extensions outside the declared hints, emit a warning naming the
  extensions and the engine — the static-hint pre-filter would silently
  miss those claims.

  **Name validation at load time:** when `name_declared` is true,
  assert `LoadEngineResult.name == self.name`. Mismatch is a hard
  error pointing at the YAML: `Engine extension declares 'name: {self.name}'
  in _extension.yml but the loaded module reports 'name: {actual}'.
  Update _extension.yml or the engine module's name property.`
  When `name_declared` is false, the registry's
  `runtime_name → extension_id` alias map is updated with
  `LoadEngineResult.name → self.name` so subsequent lookups by
  runtime name resolve to this engine.

  **Name-collision policy: hard error.** Any of the following is a
  hard error that fails the render with a clear message naming both
  conflicting engines:

  1. Two extensions declare the same `name` in their `_extension.yml`.
     The error fires at registry construction time in `ProjectPipeline`,
     before Pass 1 begins.
  2. Two lazy-loaded engines (no declared name) self-report the same
     runtime `name` from `LoadEngine`. The error fires when the second
     engine's `LoadEngineResult.name` would overwrite the first entry
     in the alias map.
  3. A lazy-loaded engine self-reports a name that collides with a
     built-in (`markdown`, `knitr`, `jupyter`) or another already-known
     declared engine. Same error.

  The relaxed-collision case (e.g., last-writer-wins, or namespacing by
  extension id) is deferred — we can revisit if a real use case
  surfaces. The hard-error stance keeps the registry deterministic and
  the YAML-vs-runtime contract simple.

  **Cache determinism contract:** the `claims_language` cache assumes the
  engine's `claimsLanguage` is a pure function of `(language, first_class)`.
  q2 doesn't enforce this; engine authors who introduce non-determinism
  (reading mutable state, side effects) will see stale cache hits. The
  contract is documented in
  [Plan 1c](2026-04-16-plan1c-extension-integration.md) — the
  extension-author-facing surface lives there alongside the
  `_extension.yml` schema, hint declarations, and engine-API docs.
  Same rule applies to `claims_file`'s content-inspection (cache key is
  the canonical path; if the engine reads mutable file metadata the
  cache will go stale within a single render, which is expected to be
  rare in practice).

  **Cache writes only on success.** When the engine throws during
  `claimsLanguage` (subprocess sends `FromEngine::Error`), the Rust side
  propagates `ExecutionError` to the caller without touching the cache.
  Per Phase 2's "Error categories" item 4, discovery errors are
  terminal — the render fails and the host is torn down — so no second
  query ever happens against the same cache slot. The cache value type
  stays `Option<i32>` (success states only: `None` for "no claim",
  `Some(priority)` for a numeric priority); there is no need for a
  `Result<_, _>` slot to encode "engine errored." Same rule applies
  trivially to `claims_file_cache`: errors propagate, render fails, no
  cache write.

  **File conversion (defined in Phase 3):**
  - `markdown_for_file(file, runtime)` → `ensure_launched`, send
    `MarkdownForFile`, recv `MarkdownForFileResult`. Translate the response's
    `source_map: Vec<TsSourceMapEntry>` into a `SourceInfo::Concat` and
    return `(text, source_info)`. (`runtime` is unused — the subprocess
    reads files via Deno.) Called only for non-QMD files claimed via
    `claims_file`.

  Note: `run()` is excluded from the protocol — it's fundamentally different
  (long-running interactive mode, not request/response). Deferred to a future
  plan. `partitioned_markdown` is excluded too (see Phase 3 rationale and
  the ipynb-filters research plan).

- [ ] Wire into engine module (`engine/mod.rs`): add `ts_engine`,
    `ts_process`, and `ts_protocol` modules, all gated behind
    `#[cfg(not(target_arch = "wasm32"))]` (same gate as knitr/jupyter).
    Re-export `TsEngine` and `TsEngineHost` from `engine/mod.rs`.
- [ ] The `Mutex` on the transport lives inside `TsEngineHost`, not in
    `TsEngine`. `Mutex` (not `RwLock`) is correct since every operation needs
    exclusive access (both reads and writes go through the same transport).
    The subprocess is inherently single-threaded — the protocol is
    request-response over a single channel. All TS engines serialize through
    the same transport Mutex. The `claims_language_cache` mutex is separate
    and uncontended in the common case.
- [ ] **Create test fixture
    `crates/quarto-core/tests/fixtures/stub-engine-host.js`** — a
    hand-written ~30-line Deno script that responds to canned protocol
    messages. **Not** the bundled output of Plan 1b's `host.ts`; this is
    a deliberately minimal stub that lets Plan 1a tests run against a
    known-good counterparty without depending on Plan 1b's bundle quality
    or instrumentation. Behavior:
    - Reads JSON lines from stdin, parses, dispatches by `type`.
    - `loadEngine` → respond with `{ type: "loaded", discovery: { name: "stub", validExtensions: [] } }`.
    - `launchEngine` → respond with `{ type: "launched", instance: { canFreeze: false, generatesFigures: false } }`. Optionally write a counter to stderr so the race test can grep for invocations.
    - `claimsLanguage` → respond with `{ type: "claimsLanguageResult", result: msg.language === "stub" ? 1 : null }`.
    - `claimsFile` → respond with `{ type: "claimsFileResult", result: false }`.
    - `execute` → respond with a canned `executeResult` echoing `options.input` markdown unchanged.
    - `intermediateFiles` → respond with `{ type: "intermediateFilesResult", result: undefined }`.
    - `shutdown` → exit 0.
    - Anything else → respond with `error`.
    Plan 1a's tests below all use this fixture, not the embedded bundle.
- [ ] Write test with the stub fixture: spawn a `TsEngineHost` against
    `tests/fixtures/stub-engine-host.js` (overriding the embedded bundle
    via a test-only constructor `TsEngineHost::with_script_path`); send
    a `LoadEngine` followed by a `ClaimsLanguage`; verify the responses
    round-trip cleanly. The full end-to-end test that exercises the real
    Plan 1b bundle lives in Plan 1c (echo engine).
- [ ] Write test for the state machine: a TsEngine that has been loaded but
    not launched can answer discovery; calling execute triggers launch
    exactly once.
- [ ] Write test for race-free init via harness idempotency: two threads
    concurrently call `ensure_launched()` on the same `TsEngine`,
    synchronized to start at the same instant via `std::sync::Barrier`.
    Use a variant of `tests/fixtures/stub-engine-host.js` that writes a
    line to stderr each time it **actually invokes the engine's `launch()`**
    (not each time it receives a `launchEngine` message). The stub
    fixture must implement the same idempotency contract as the real
    Plan 1b harness: maintain a `Map<engineName, instance>`, and on a
    `launchEngine` for an already-launched engine respond with the
    cached `Launched` without re-invoking `launch()` and without
    emitting the stderr line. The test captures the subprocess's stderr
    and asserts **exactly one** such line appears. The stub's
    idempotency requirement is the contract under test — if the stub
    emitted a line per message instead of per actual launch, the test
    would assert the wrong invariant. This protects the Plan-1b-side
    idempotency contract that lets the Rust side use naive
    `OnceLock<...>`.

## Design Notes

### Shared subprocess

All TS engine extensions share **one Deno subprocess per project render**.
The subprocess is spawned lazily on first need (any TS engine's discovery
query or execute call). Each engine is loaded into the subprocess via a
`LoadEngine` message (cheap), then optionally launched via `LaunchEngine`
(engine-cost, only when an instance method is needed). The subprocess is
shut down at the end of the project render.

This avoids spawning N Deno processes — important because Julia is bundled,
so anyone with an additional TS engine extension has at least two. Each
Deno process costs ~100-200ms startup and ~30-50MB memory.

All protocol messages carry an `engine: String` field for routing to the
correct engine within the subprocess. The harness maintains a
`Map<string, { discovery, instance? }>` internally — `instance` is undefined
until `LaunchEngine` runs for that engine.

The lifecycle is managed by `TsEngineHost`. The host's `Arc` clones live
inside the `EngineRegistry`'s `TsEngine` instances. The registry itself
is constructed by `ProjectPipeline`
(`crates/quarto-core/src/project/orchestrator.rs`) at project init,
after extension discovery and before Pass 1 begins, and is held as
`Arc<EngineRegistry>`. The orchestrator threads it into every
per-document `StageContext` as `engines: Arc<EngineRegistry>` so both
Pass 1 (`EngineClaimsFileStage`) and Pass 2 (`EngineExecutionStage`)
consult the same registry and the same shared subprocess. Individual
`TsEngine` structs hold the `Arc<TsEngineHost>` clone plus their engine
name. The existing `RenderConfig::engine_registry` field
(`crates/quarto-core/src/pipeline.rs:112`) continues to serve as a test
override; `ProjectPipeline` checks it before constructing fresh.

Future-WASM compatibility: the `EngineTransport` trait abstracts the
wire today (`StdioTransport`); a future `WebSocketTransport` for a
browser-resident engine host slots in without restructuring the
ownership model. WASM hub-client adoption of TS engine extensions is
out of scope for these plans; when it lands it will adopt the same
`Arc<EngineRegistry>` model with a different transport.

### Known: shared subprocess blast radius

When a timeout, crash, malformed-output condition, or user cancel forces a
subprocess kill, **all engines launched in that subprocess lose their
harness-side state** (the `ExecutionEngineInstance` object). Plan 1a's
behavior is to surface the failure to the user and abort the render —
in practice the q2 process exits, so within-render recovery is moot.
The cost analysis below describes what a *hypothetical* respawn-and-continue
architecture would pay; Plan 1a does not promise that behavior.

In practice this is cheaper than it sounds for daemon-backed engines.
Quarto's daemon-using engines (Jupyter, Julia) deliberately spawn their
daemons as detached processes that outlive any single render — they're
discovered on the next launch via transport files (`jupyter_transport.txt`,
`julia_transport.txt`) in the runtime directory. So a SIGKILL on the
harness costs us roughly: subprocess respawn (~100-200ms) + module
re-import + `LaunchEngine` round-trip (which for daemon-backed engines is
mostly a transport-file read and socket reconnect). Not a full daemon
relaunch. For trivial engines without a daemon, the cost is even lower.

Cancellation/timeout therefore exercises this path more often (since we
SIGKILL on every cancel, having dropped cooperative cancel — see Phase 2
"Timeout response: SIGKILL"), but the cost is tolerable. The escape
route, if multi-engine renders become common and the blast radius
becomes a real problem, is to add a `MultiSubprocessHost` implementation
of `EngineTransport` (one subprocess per engine). The protocol is
already transport-agnostic; switching wouldn't require changes to
`TsEngine` or the message types. We're not building this now.

### Transport abstraction

The `EngineTransport` trait abstracts the communication channel between
q2 and the engine-host subprocess. Currently only `StdioTransport` exists
(JSON lines over stdin/stdout of a child process).

**Future direction — engine server:** The protocol is already
transport-agnostic (self-contained JSON messages). A future
`WebSocketTransport` would enable running the engine-host as a standalone
server. Use case: WASM hub-client running in a browser needs to execute
code via a TS engine, but can't spawn processes or access the filesystem.
A locally-running engine server with full OS access could serve this role.
Each WebSocket connection would be its own session (no request-ID
multiplexing needed). This requires no protocol changes — only a new
transport implementation and a way to start/discover the server.

### Stderr handling (Rust side)

The subprocess's stderr is forwarded to q2's logging. The harness
(Plan 1b) writes level-prefixed log lines (`[INFO]`, `[WARN]`, `[ERROR]`);
the Rust side parses those prefixes and routes to the appropriate log
level. Unprefixed stderr lines are logged at INFO.

### Error categories and handling

Following Quarto 1's approach: **errors propagate up, render fails, user sees the
message.** No silent recovery, no engine removal from the registry on failure.

1. **Deno not found** — `is_available()` returns false before any subprocess call.
   Clear error: "Deno is required for the {name} engine extension but was not found
   in PATH." Render fails.
2. **Engine module load failure** — Subprocess starts but `LoadEngine` gets back
   an `Error` response. Fatal for this engine. Forward the TS-side error message
   (import failure, missing exports) to the user. Render fails. Other engines
   already loaded in the subprocess are unaffected.
3. **Engine launch failure** — `LaunchEngine` returns an `Error` response. Fatal
   for this engine but not for the subprocess. Other engines (loaded or
   launched) in the subprocess are unaffected.
4. **Discovery errors** — `claimsLanguage`/`claimsFile` throw inside the engine.
   Subprocess sends `Error` response. Propagate as `ExecutionError`. Render
   fails. **Scoped to engines q2 actually consulted:** the static-hint
   pre-filter (Phase 4) skips engines whose declared `language_hints` /
   `file_extension_hints` exclude the input, so no `LoadEngine` /
   `ClaimsLanguage` / `ClaimsFile` is ever sent for those engines. Crashes
   that would have happened during such a never-issued query don't
   manifest — the engine module is never loaded, so its module-level
   side effects never run. This is the intended behavior: an extension
   that's irrelevant to the document under render shouldn't be able to
   break the render via its own module-load errors. A failure surfaces
   only when q2 has reason to consult the engine.
5. **Execution failure** — `Error` response during execution. Forward the message
   and optional stack trace. Matches Quarto 1 behavior.
6. **Process crash** — EOF on stdout, child process exited unexpectedly. No
   Quarto 1 equivalent (in-process engines can't crash independently). Generate
   an `ExecutionError` with the exit code and any stderr output captured so far.
   Mark subprocess dead. For project renders, lazily respawn for the next
   document (engine launch state is lost).
7. **Timeout** — Execution exceeds configured limit. SIGKILL the subprocess
   immediately (`child.kill()`). No graceful step — see Phase 2's "Timeout
   response: SIGKILL" for the rationale. Report a timeout error identifying
   the engine and operation that timed out. The shared subprocess ends and
   other engines lose their launch state — see "Known: shared subprocess
   blast radius."
8. **Cancellation (Ctrl+C)** — observed via `StageContext.cancellation` inside
   `send`/`recv`. Same SIGKILL path as a timeout.
9. **Malformed protocol** — Subprocess sends invalid JSON or unexpected message
   type. The subprocess is considered compromised: kill immediately, report
   clearly with the raw message content for debugging. The most likely cause
   is `console.log`/`console.info` in the engine — the error message names
   these explicitly.

### Stdout/stderr contract (Rust side)

**Stdout is exclusively for JSON protocol messages**, one per line. On
the Rust side, if a line from stdout fails to parse as JSON, report a
clear error naming the most likely cause: "Engine wrote non-protocol
output to stdout. The most likely cause is `console.log` or
`console.info` — these write to stdout in Deno. Use `console.error`,
`console.warn`, or `quarto.console.*` for diagnostics."

The harness does **not** override `console.*` or reassign `Deno.stdout`
— protection of the channel is by contract, not by mechanism. See
Plan 1b's "Stdout/stderr contract" design note for the engine-author-
facing rules.

### Bundle embedding

The harness bundle is embedded in the q2 binary via
`include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")`
in `ts_process.rs`, gated behind `#[cfg(not(target_arch = "wasm32"))]`.
The path uses four `..`s because `include_str!` resolves relative to the
source file at `crates/quarto-core/src/engine/ts_process.rs`; four levels
up reaches the repo root, where `ts-packages/` lives.

**Plan 1a ships a placeholder bundle file** — the path
`ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js` must exist
for `include_str!` to compile. Plan 1a creates this file with a single
line of placeholder content:

```javascript
console.error("@quarto/engine-host-deno bundle is a placeholder. Run 'npm run build' in ts-packages/quarto-engine-host-deno to produce the real bundle (Plan 1b).");
Deno.exit(1);
```

The file goes in git so checkouts compile cleanly. Plan 1b replaces the
content with the real esbuild output. The file path is permanent across
both plans; only the bytes change.

This separation lets Plan 1a land standalone — the Rust code compiles
and Plan 1a's tests run against a hand-written stub harness fixture
(see Phase 4 testing items), not the embedded placeholder. Production
use of TS engine extensions requires Plan 1b's bundle to have replaced
the placeholder; until then, any attempt to actually launch a TS engine
fails immediately with the placeholder's error message — clear, actionable.

At runtime (with the real bundle), the embedded string is written to a
temp file and executed with `deno run --allow-all <tempfile>`. The real
bundle is expected to be 200–500 KB depending on `@quarto/api/jupyter`
complexity (see Plan 1b's "Bundle size note" for details and possible
future mitigations such as a cargo feature gate).

## Success Criteria

- [ ] Can spawn a Deno subprocess, send/receive JSON messages
- [ ] Two-step lazy lifecycle: `LoadEngine` runs without `LaunchEngine`;
  discovery methods don't trigger launch
- [ ] `TsEngine` implements `ExecutionEngine` (discovery, file conversion,
  execute, intermediate_files) using only q2-native types on the trait
  surface; protocol types stay inside `ts_engine.rs`
- [ ] Built-in engines (knitr, jupyter) implement `claims_language` and
  `claims_file` per Phase 3; no `partitioned_markdown` method exists on
  the trait or in the protocol
- [ ] `ExecuteResult.html_dependencies: Vec<HtmlDependency>` is populated
  by `TsEngine::execute` from the harness-resolved deps and consumed by
  `EngineExecutionStage` via the existing `store_html_dependencies` helper
- [ ] `HtmlDependency`/`TextInclude` relocated from `pampa::lua` to
  `quarto-core::dependency` with re-export
- [ ] `HANDLED_LANGUAGES` constant introduced; knitr's hardcoded list reads
  from it; `TsEngine::execute` populates `TsExecuteOptions.handled_languages`
  from it
- [ ] `ExecutionError::NotSupported(&'static str)` variant added
- [ ] Deno-not-installed case produces a clear error message
- [ ] Timeouts and cancellation use SIGKILL directly (no cooperative
  cancel); cancellation token wires through to the same path
- [ ] Tests requiring Deno are skipped if Deno is absent. Use the same pattern
  as pandoc tests: a runtime `has_deno()` helper that checks PATH, and tests
  that need Deno call it and return early (effectively skipping) if absent.
  No `#[ignore]` attribute — tests run but gracefully degrade.
- [ ] All existing tests pass (no regressions)
- [ ] All protocol message types have serialization round-trip tests
- [ ] (Harness dispatching is Plan 1b's success criterion, not this plan's)

## Appendix: Protocol Data Types

All strongly typed — no `serde_json::Value`. **All Ts* types are
protocol-only.** They live in `crates/quarto-core/src/engine/ts_protocol.rs`
and are constructed/consumed only inside `ts_engine.rs` and
`ts_process.rs`. No Ts* type appears on the `ExecutionEngine` trait, on
`ExecutionContext`, or on `ExecuteResult`.

```rust
// === Lifecycle response payloads ===

// Response to LoadEngine — discovery surface (cheap to obtain).
struct LoadEngineResult {
    name: String,
    valid_extensions: Vec<String>,
    // Note: target() is harness-internal — the harness detects it by
    // checking the loaded engine module directly, no flag needed.
    // partitionedMarkdown() is not in the protocol — q2's
    // DocumentProfile checkpoint replaces its callers; see grand plan.
}

// Response to LaunchEngine — instance metadata available after launch().
struct LaunchEngineResult {
    can_freeze: bool,
    generates_figures: bool,
}

// === Engine host context (sent with each LaunchEngine) ===
//
// q2 invention — Quarto 1 engines run in-process and don't need this.
// Carries only static/global and project-level info. Per-document and
// per-format info arrives in per-call messages (TsExecuteOptions, etc.).
struct EngineHostContext {
    // Project info (→ EngineProjectContext for launch())
    project_dir: Option<String>,
    is_single_file: bool,

    // Paths for QuartoAPI construction
    resource_dir: String,         // q2's bundled resources
    runtime_dir: String,          // q2's runtime directory
    pandoc_path: String,          // absolute path to pandoc binary

    // System info for QuartoAPI
    is_interactive_session: bool,
    running_in_ci: bool,
    // Sourced from `env!("CARGO_PKG_VERSION")` evaluated **inside
    // `quarto-core`** (or, equivalently, any crate using
    // `version.workspace = true`). Both `quarto` and `quarto-core` use
    // workspace versioning, so the value is the same regardless of which
    // crate evaluates the macro — and any consumer of `quarto-core`
    // (CLI, hub-client WASM build, library users) gets the version at
    // runtime without the caller having to thread it in. Today the
    // workspace version is "0.1.0"; bumping the workspace's
    // `[workspace.package].version` automatically updates this field
    // for every consumer. No env var or build-time override — single
    // source of truth is the Cargo manifest.
    quarto_version: String,
}

// Used in MarkdownForFileResult (non-QMD file conversion).
// Includes source_map so that positions in the generated QMD can be
// traced back to the original file (e.g., .jl percent script).
// The Rust side converts source_map entries to a SourceInfo::Concat,
// which is what `markdown_for_file` returns to the trait surface.
struct TsMappedStringWithMap {
    value: String,
    file_name: Option<String>,
    source_map: Vec<TsSourceMapEntry>,
}

struct TsPandocIncludes {
    in_header: Option<Vec<String>>,
    before_body: Option<Vec<String>>,
    after_body: Option<Vec<String>>,
}

struct TsPandocAttr {
    id: String,
    classes: Vec<String>,
    keyvalue: Vec<(String, String)>,  // Vec preserves duplicates over the wire;
                                       // q2-side translation collapses to
                                       // LinkedHashMap with last-write-wins.
}

// === Format info ===
//
// q2 sends the merged metadata (`doc.ast.meta` after MetadataMergeStage)
// as a single flat map plus the identifier triple. The harness partitions
// the map into Q1's nested `Format` shape (`format.execute`, `format.render`,
// `format.pandoc`, `format.metadata`) using Q1's canonical key lists
// (`kExecuteDefaultsKeys`, `kRenderDefaultsKeys`, `kPandocDefaultsKeys`,
// `kIdentifierDefaultsKeys`) imported from `@quarto/types` (Q1's existing
// types package — not the future Q2 `@quarto/api` runtime-helpers package).
// Why move the partition to the harness: the lists ARE Q1 — keeping them
// on the side that already speaks Q1's vocabulary means automatic key-set
// updates when we sync `@quarto/types` from Q1, no Rust-side translation
// table to maintain. q2's `Format` (`crates/quarto-core/src/format.rs`)
// carries the identifier triple plus q2-internal fields (`extension_name`,
// `output_extension`, `native_pipeline`) that don't cross the protocol;
// the merged map is the source of truth for every config key engines
// actually read. See Plan 1b for the harness-side partition spec.
struct TsFormatInfo {
    identifier: TsFormatIdentifier,
    /// Merged document metadata, JSON-shaped. Sourced from
    /// `doc.ast.meta` (`ConfigValue`) after `MetadataMergeStage`.
    /// Conversion rules: see "ConfigValue → TsMetadataValue" appendix
    /// section.
    metadata: HashMap<String, TsMetadataValue>,
}

// Q1's `FormatIdentifier` (in `@quarto/types`,
// `~/src/quarto-cli/packages/quarto-types/src/format.ts:10-21`) has FOUR
// optional kebab-case keys: `base-format`, `target-format`, `display-name`,
// `extension-name`. Plan 1a rides only three because no current engine
// reads `extension-name` from `format.identifier` (the "is this an extension
// format?" decision happens upstream of the engine boundary in q2's pipeline,
// in `MetadataMergeStage` and format-detection helpers). If a future engine
// needs `extension-name`, q2's native `Format.extension_name` is the source
// — the harness can synthesize the field from `EngineHostContext` or a future
// protocol field without breaking existing engines.
//
// Field naming on the wire matches Q1's kebab-case so the harness can pass
// `msg.format.identifier` straight through to `format.identifier` without
// rewriting keys.
#[derive(Serialize, Deserialize)]
struct TsFormatIdentifier {
    #[serde(rename = "base-format")]
    base_format: String,
    #[serde(rename = "target-format")]
    target_format: String,
    #[serde(rename = "display-name")]
    display_name: String,
}

#[serde(untagged)]
enum TsMetadataValue {
    String(String),
    Bool(bool),
    Number(f64),
    Array(Vec<TsMetadataValue>),
    Map(HashMap<String, TsMetadataValue>),
    Null,
}

// === Source map (Plan 0 → Plan 1a bridge) ===

// Byte-range entry from q2's flattened SourceInfo::Concat.
// Used in both directions:
// - Rust→Deno: TsExecuteOptions.source_map (maps QMD text to originals)
// - Deno→Rust: TsMappedStringWithMap.source_map (maps markdownForFile
//   output back to the original non-QMD file)
//
// Flattening rule (Rust→Deno, see "Source-map flattening" below):
// - Walk the SourceInfo::Concat's `pieces` (a Vec<SourcePiece> already
//   sorted by `offset_in_concat`); emit one entry per piece. Each
//   piece's `source_info` is recursively flattened to its leaf
//   Original/Substring (resolving the parent chain to a (file_id,
//   offset) pair) before emission.
// - SourceInfo::Original → resolve FileId to path via SourceContext;
//   one entry with `source: Some(...)`.
// - SourceInfo::Substring → walk parent chain to Original; one entry
//   with `source: Some(...)` carrying the accumulated offset.
// - SourceInfo::FilterProvenance → emit one entry with `source: None`
//   (unmappable). Today this is the only documented unmappable case;
//   the same `None` would also cover any future case where a piece
//   genuinely has no source-file provenance. Richer attribution
//   (filter identity, kind tag) is deferred to a separate provenance
//   plan; the protocol type is intentionally forward-compatible —
//   `TsSourcePosition` is the obvious place to grow optional fields
//   (`kind`, `provenance_id`, etc.) without breaking existing
//   harness implementations.
// - SourceInfo::Concat (nested) → flatten recursively, in piece
//   order.
//
// **No coalescing.** Adjacent entries that happen to be contiguous in
// both output offset and source offset are NOT merged. The `pieces`
// structure already reflects the meaningful provenance boundaries
// (each piece is a single contiguous source range from one file);
// merging across pieces would lose information that q2's source-map
// system deliberately preserves. Plan 1b's harness side follows the
// same rule symmetrically (one entry per MappedString piece, no
// coalescing).
//
// **Symmetric rule on the Deno side (markdownForFile result):**
// walk the MappedString's piece structure, emit one TsSourceMapEntry
// per piece with the same (start, length, source) semantics. The
// Rust side rebuilds a SourceInfo::Concat from the entries by
// reversing this transform; see TsEngine's markdown_for_file impl in
// Phase 4.
//
// The `file` field inside `TsSourcePosition` is a path string (not
// numeric ID) — IDs are resolved on the Rust side since the Deno
// process doesn't have SourceContext.
struct TsSourceMapEntry {
    start: usize,                       // byte offset in serialized QMD
    length: usize,                      // byte length of this piece
    source: Option<TsSourcePosition>,   // None = unmappable
}

// Source-file position for a mappable range. Pairs the file path and
// the byte offset within it (always co-present). Forward-compatible
// home for future provenance fields (kind, provenance_id, etc.) — see
// the upcoming provenance plan.
struct TsSourcePosition {
    file: String,        // original source file path
    file_offset: usize,  // byte offset in the original file
}

// === Execute options (Rust → Deno) ===

struct TsExecuteOptions {
    input: String,                    // QMD text (serialized from AST)
    source_path: String,             // original file path
    // Merged metadata + format identifier. The metadata map is the
    // single source of truth for every config key the engine reads;
    // the harness partitions it into Q1's nested `Format` shape using
    // Q1's canonical key lists. There is no separate `metadata` field
    // on TsExecuteOptions — `format.metadata` IS the document metadata.
    format: TsFormatInfo,
    temp_dir: String,
    cwd: String,
    project_dir: Option<String>,
    lib_dir: String,                  // q2 always provides this (project's
                                      //   `*_files/` convention); harness
                                      //   passes it to engine.dependencies()
                                      //   for widget materialization.
    quiet: bool,
    // Languages q2 will handle downstream via cell handlers (today: ojs,
    // mermaid, dot — see HANDLED_LANGUAGES). The engine receives the whole
    // document and returns the whole document, so it needs to know which
    // language blocks NOT to execute — those should pass through to q2
    // unchanged so q2's cell handlers can take over. This is an instruction
    // to the engine, not documentation. Knitr's R subprocess uses this list
    // today; TS engines should follow the same contract.
    handled_languages: Vec<String>,
    params: Option<HashMap<String, TsMetadataValue>>,
    // Byte-range source map from Plan 0's SourceInfo::Concat, flattened.
    // Maps byte ranges in `input` back to byte ranges in original source files
    // (through include expansion). Always provided by q2. The engine-host
    // harness uses this to construct a proper MappedString with provenance.
    source_map: Vec<TsSourceMapEntry>,
}

// === Execute result (Deno → Rust) ===

// Note: this is the response shape AFTER the harness has folded in
// `engine.dependencies()` resolution. q2 receives resolved
// `htmlDependencies` (file paths), not Q1's deferred `engineDependencies`
// map.
struct TsExecuteResult {
    markdown: String,
    supporting: Vec<String>,
    filters: Vec<String>,
    includes: Option<TsPandocIncludes>,
    needs_postprocess: bool,
    // Resolved by the harness: when engine.execute returned
    // `engineDependencies`, the harness called `engine.dependencies(...)`,
    // wrote any required files to lib_dir, and produced this q2-shaped
    // list. q2-side `TsEngine::execute` translates each `TsHtmlDependency`
    // into `quarto_core::dependency::HtmlDependency` (Vec<String> →
    // Vec<PathBuf>) and stores the result on `ExecuteResult.html_dependencies`.
    html_dependencies: Vec<TsHtmlDependency>,
}

// Mirrors q2's `HtmlDependency` (in `quarto-core::dependency`, relocated
// from `pampa::lua` in Phase 3).
//
// **Path contract:** `stylesheets` and `scripts` MUST be absolute paths to
// files already on disk. The harness is responsible for normalizing any
// relative paths emitted by `engine.dependencies(...)` against
// `TsExecuteOptions.lib_dir` before populating these fields. q2 trusts the
// wire promise: on receipt, q2 converts each `String` to `PathBuf` directly
// and rejects with a clear error (`ExecutionError::ExecutionFailed` naming
// the engine and the offending path) if any path is not absolute. This
// keeps q2 free of harness-specific path-resolution logic.
struct TsHtmlDependency {
    name: String,
    stylesheets: Vec<String>,  // absolute paths, files already on disk
    scripts: Vec<String>,
}
```

**Design principle:** No `serde_json::Value` in the protocol. Every field is
typed so that (a) unit tests can construct values without raw JSON strings,
(b) the Rust compiler catches field mismatches, and (c) the Deno-side
`types.ts` has a clear schema to match against.

`TsFormatInfo` is `{ identifier, metadata: HashMap<String, TsMetadataValue> }` —
a single flat metadata map plus the identifier triple. The harness
partitions `metadata` into Q1's nested `Format` shape (execute, render,
pandoc, metadata sub-buckets) using Q1's canonical key lists imported
from `@quarto/types` (Q1's existing types package). Why this side: the
lists ARE Q1, and keeping them on the side that already speaks Q1's
vocabulary means automatic key-set updates when we sync `@quarto/types`.
q2's `Format` (in `crates/quarto-core/src/format.rs`) carries the
identifier triple plus q2-internal fields (`extension_name`,
`output_extension`, `native_pipeline`) that don't cross the protocol;
the merged `doc.ast.meta` is the source of truth for every config key
engines actually read, so flattening the merged map directly (no Rust-side
key classification) is the simplest correct shape. The `TsMetadataValue`
enum covers all JSON value types so nothing is lost; richer
`ConfigValue` variants (`Path`, `Glob`, `Expr`, `PandocInlines/Blocks`)
are converted at the boundary per the appendix table.

**Type mapping at the boundary** (all done in `TsEngine`):
- `TsPandocIncludes` ↔ q2's `PandocIncludes` (field rename)
- `TsMetadataValue` ↔ `ConfigValue` (see "ConfigValue → TsMetadataValue" below)
- `TsFormatInfo` ← q2's `Format`
- `TsPandocAttr` ↔ `quarto_pandoc_types::Attr` (Vec→LinkedHashMap)
- `TsHtmlDependency` ↔ q2's `HtmlDependency` (Vec<String>→Vec<PathBuf>)
- `TsSourceMapEntry[]` ↔ `SourceInfo::Concat`

### ConfigValue → TsMetadataValue

q2's `ConfigValue` is richer than `TsMetadataValue`: in addition to
JSON-shaped scalars/arrays/maps, it can carry `PandocInlines` /
`PandocBlocks` (parsed Pandoc AST) and deferred-tag variants
(`Path` for `!path`, `Glob` for `!glob`, `Expr` for `!expr`).
`TsMetadataValue` is JSON-shaped: `String | Bool | Number(f64) |
Array | Map | Null`.

An audit of every `options.format.{execute,render,pandoc,metadata,
identifier}.*` access in Q1's four engines (markdown, knitr, jupyter,
julia — OJS is not an `ExecutionEngine` and is excluded) confirmed that
**no engine reads a rich Pandoc value or a deferred-tag value at the
engine boundary**. The Q1 type system (`FormatExecute`, `FormatRender`,
`FormatPandoc`, `FormatIdentifier` in `~/src/quarto-cli/src/config/types.ts`)
is mostly typed records of scalars, scalar-arrays, and scalar-maps; two
fields admit pass-through JSON objects in the type signature
(`FormatRender.kCodeTools: boolean | object`,
`FormatPandoc.kVariables: { [key: string]: unknown }`) but in practice
their values are always JSON-shaped (template variables, code-tools
settings). There is nowhere a *rich Pandoc* value (parsed inlines,
deferred-tag) could legitimately live in the format-config payload.
Knitr's implementation reinforces this — it passes the entire `format`
through JSON serialization to its R subprocess, which would already drop
non-JSON-shaped values if Q1 ever produced them.

Conversion rules (applied in `TsEngine` when constructing
`TsExecuteOptions`):

| `ConfigValueKind` | `TsMetadataValue` |
|---|---|
| `Scalar(Yaml::String(s))` | `String(s)` |
| `Scalar(Yaml::Integer(i))` | `Number(i as f64)` |
| `Scalar(Yaml::Real(s))` | `Number(s.parse::<f64>())` (matches Q1's JSON behavior; falls back to `String(s)` if unparseable) |
| `Scalar(Yaml::Boolean(b))` | `Bool(b)` |
| `Scalar(Yaml::Null)` / `Scalar(Yaml::BadValue)` / `Scalar(Yaml::Alias(_))` | `Null` |
| `Scalar(Yaml::Array)` / `Scalar(Yaml::Hash)` | recurse |
| `Array(items)` | `Array(items.map(...))` |
| `Map(entries)` | `Map(entries.map(...))` |
| `Path(s)` | resolved to absolute `String(_)` at metadata-merge time. q2 already does this for project paths via `adjust_paths_to_document_dir`; if any unresolved `Path` reaches `TsEngine`, fall back to `String(s)` (the only Q1 engine consumer of path-shaped config keys is Jupyter's `kIpynbFilters`, which resolves them itself relative to the document directory). |
| `Glob(s)` | expand to `Array(Vec<String>)` at metadata-merge time. If unexpanded, fall back to `String(s)` and document the limitation. No Q1 engine reads a glob from `format.execute/render/pandoc` today. |
| `Expr(s)` | evaluate at metadata-merge time, or `String(s)` if not resolvable. No Q1 engine reads an `Expr` from format config today. |
| `PandocInlines(_)` / `PandocBlocks(_)` | should not appear in execute/render/pandoc/identifier sections at the engine boundary. Defensive policy: stringify via Pandoc-stringify (matching `pandocStringify` semantics) and emit `String(text)`, plus a `DiagnosticMessage::warning` in dev builds to flag the unexpected shape. |

**Why JSON-shaped is sufficient:** the audit established that Q1 engines
read scalars, scalar-arrays, and scalar-maps only. The richer
`ConfigValue` variants exist in q2 to support metadata interpretation
inside the q2 pipeline (e.g., `title:` parsed as inlines for sidebars and
templates), not for engine consumption. q2's existing metadata-merge
pipeline resolves `!path`/`!glob`/`!expr` for the keys engines actually
read. The defensive policy on `PandocInlines/Blocks` covers the
hypothetical case where a future filter or extension injects rich content
into a format-config key — q2 won't crash, and the diagnostic surfaces
the misuse.

**One subtlety: `kIpynbFilters` (Jupyter only).** This key reads as
`string[]` in Jupyter's `execute()` (line 502 of `jupyter.ts`), and each
string is treated as a filter-script path. Q1 resolves them at
filter-execution time (`join(dirname(file), script)`). q2 can pass
either resolved absolute paths or raw relative strings — Q1's
implementation handles both via `isAbsolute(script) ? script :
basename(script)` (`jupyter-filters.ts:74`). If q2's metadata-merge
already resolves `!path` here, the engine still works. No q2 protocol
constraint either way.

**Q1 lifecycle types intentionally NOT included:** `TsPartitionedMarkdown`,
`TsExecutionTarget`, `TsRenderOptions`, `TsRenderResultFile`,
`TsPostProcessOptions`, `TsDependenciesOptions`, `TsDependenciesResult`,
`TsPandocFlags`, `TsWidgetDependency`, `TsWidgetScript`, `TsFormatPandoc`.
Their corresponding Q1 lifecycle methods are either harness-internal
(`dependencies` — collapsed into Execute), subsumed by q2 architecture
(`partitionedMarkdown` — replaced by `DocumentProfile` and
`markdown_for_file`), or have no q2 caller and are deferred
(`filterFormat`, `executeTargetSkipped`, `postprocess`, `canKeepSource`,
`postRender`). When q2 grows callers, the missing types will appear here
— alongside their q2-native counterparts on the trait.
