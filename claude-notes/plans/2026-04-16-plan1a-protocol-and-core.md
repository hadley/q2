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
  | `dependencies(options)` | **Harness-internal** | Q1's deferred `engineDependencies` → `PandocIncludes` resolution. The harness calls `engine.dependencies(...)` itself when an execute response includes `engineDependencies`, and merges the returned `DependenciesResult.includes` into `executeResult.includes` (the `PandocIncludes` channel — `inHeader`/`beforeBody`/`afterBody` file paths). For Q1-shaped engines, `executeResult.htmlDependencies` is left empty; structured deps via `htmlDependencies` are a separate Q2-native opt-in channel — see the "Two disjoint dep channels" note below. Not a protocol message; q2 receives the resolved q2-shaped form. **Failure semantics:** if `engine.dependencies(...)` throws after a successful `execute(...)`, the harness reports the failure as a hard error via `FromEngine::Error` (not a partial `executeResult`). q2 surfaces it as `ExecutionError::ExecutionFailed` and the render fails. This matches Q1's behavior — Q1 bubbles `dependencies()` errors up the same way. No partial-result shape is defined. |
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

  **Q1 `ExecuteOptions` fields the protocol intentionally omits:**
  - `dependencies: boolean` — Q1's two non-test callers always pass `true` (`render-files.ts:224`, `jupyter-embed.ts:602`). The flag bifurcates Jupyter widget-deps handling but has no q2-side use case. The harness sets `dependencies: true` unconditionally when invoking Q1-shaped engines; q2 never sees the flag. If a future need surfaces, add it then.
  - `project: ProjectContext` — Q1 engines read only `project.isSingleFile` (knitr suppresses `projectDir` in single-file mode) and `project.temp` (Jupyter writes `EXECUTE_INFO`). The first is already on `EngineHostContext.is_single_file`; the second is covered by `EngineHostContext.runtime_dir` + per-call `TsExecuteOptions.temp_dir`. Sending the full `ProjectContext` would expose q2-internal types over the wire for no engine-readable gain.
  - `previewServer: boolean`, `handledLanguages: string[]` — `previewServer` has no q2 caller; `handled_languages` is on the wire as `TsExecuteOptions.handled_languages` (renamed).

  **q2-side construction is confined to `TsEngine`.** All `TsMetadataValue`,
  `TsFormatInfo`, `TsSourceMapEntry`, etc. are constructed inside
  `crates/quarto-core/src/engine/ts_engine.rs` from q2-native sources:
  - `format.metadata` ← extracted from `DocumentAst.meta` (`ConfigValue`)
    at `EngineExecutionStage` time, converted to
    `HashMap<String, TsMetadataValue>` per the conversion rules in the
    "ConfigValue → TsMetadataValue" appendix section. **Single flat
    map** — no Rust-side partition into execute/render/pandoc/metadata
    sub-buckets. The harness performs that partition using Q1's
    canonical key lists (`kExecuteDefaultsKeys`, `kRenderDefaultsKeys`,
    `kPandocDefaultsKeys`, `kIdentifierDefaultsKeys`) imported from
    `~/src/quarto-cli/src/config/constants.ts`. (These lists live in
    Q1's `src/config/constants.ts`, not in the `@quarto/types` package
    — earlier drafts of this plan named the wrong path.)
  - `format.identifier` ← built from q2-native `Format` in `StageContext`:
    - `base-format` ← `Format.identifier.as_str()` — the underlying
      Pandoc target (`"html"`, `"pdf"`, …; for `acm-html` this is
      `"html"`, matching Q1's `parseFormatString(target).baseFormat`).
    - `target-format` ← `Format.target_format` — the full
      user-specified format string, e.g. `"acm-html"`, `"html+lua"`.
      q2 stores variants/modifiers verbatim (verified at
      `crates/quarto-core/src/format.rs:201, 217`).
    - `display-name` ← `Format.display_name`.
    - `extension-name` ← `Format.extension_name` (`Option<String>`,
      omitted on the wire when `None`; matches Q1's
      `extension-name?: string` shape). No current engine reads it
      from `format.identifier` (Q1's only readers are UI/link code:
      `format-html-links.ts`, `manuscript.ts`), but forwarding it is
      effectively zero cost and avoids a protocol break the moment
      a future engine, harness helper, or `@quarto/api` utility
      ports a Q1 reader.
    - **Custom-format gotcha.** `Format.identifier::Custom(u32).as_str()`
      currently returns the literal `"custom"` (`format.rs:44-58`),
      losing the discriminant. `TsEngine::execute` MUST assert
      `!matches!(fmt.identifier, FormatIdentifier::Custom(_))` until
      a custom-format protocol field is added; the assert keeps a
      silently-broken integration from shipping when the first
      custom format lands. Tracked as a follow-up beads issue.
  - `params` ← extracted from `format.metadata["params"]` if present.
  - `source_map` ← flattened from `ExecutionContext.source_info` (Plan 0).
  - `handled_languages` ← from a shared constant `HANDLED_LANGUAGES`
    (see Phase 4); knitr's existing `KnitrExecuteParams.handled_languages`
    list is migrated to read from this constant in the same edit.

  No Ts* protocol type is constructed outside `ts_engine.rs`. The trait,
  `ExecutionContext`, and `ExecuteResult` see only q2-native types.

  Fields used by the Julia engine (our validation target) — all reads
  happen on the harness side after partition:
  - `format.execute["daemon"]`, `["daemon-restart"]`, `["fig-format"]`, `["fig-dpi"]`
  - `format.render["keep-hidden"]`, `["fig-pos"]`, `["produce-source-notebook"]`
  - `format.pandoc["to"]`
  - The whole `format.execute` map (passed to `jupyter.toMarkdown`)
  - The whole `format.pandoc` map (passed to format detection helpers)
  
  See `~/src/quarto-cli/src/resources/extension-subtrees/julia-engine/src/julia-engine.ts`.

  **Two disjoint dep channels.** `TsExecuteResult.includes` carries
  Q1-shaped pre-rendered fragments (HTML wrapper file paths,
  `inHeader`/`beforeBody`/`afterBody`) that flow into Pandoc's include
  mechanism via `ctx.includes`. `TsExecuteResult.html_dependencies`
  carries structured CSS/JS file manifests `{ name, stylesheets,
  scripts }` that flow into q2's `ArtifactStore` via
  `store_html_dependencies` (`libs/{name}/…` layout, name-keyed
  dedup). The two channels are populated by different sources and
  consumed by different stages; the harness MUST route Q1's
  `dependencies()` output to `includes`, and only emit
  `html_dependencies` when an engine explicitly registers structured
  deps via a Q2-native API (Plan 1b's `quarto.htmlDependency()`
  helper from `@quarto/api`). No physical file should appear in both
  fields.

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
      /// Static EngineHostContext established at project init.
      /// Sent verbatim with every `LaunchEngine` message. The protocol
      /// permits per-engine overrides (see appendix), but the common
      /// path uses this single stashed value — "in practice all engines
      /// in a project share the same context."
      host_context: EngineHostContext,
  }

  impl TsEngineHost {
      /// Construct with the project's static context (pandoc_path,
      /// runtime_dir, project_dir, is_single_file, etc.). Cheap — no
      /// subprocess spawn yet. The context is built at
      /// `ProjectContext::new` time (Plan 1c Phase 2) from project
      /// sources including `BinaryDependencies.pandoc`.
      pub fn new(host_context: EngineHostContext) -> Self;
      /// Ensure the subprocess is running. Lazily spawns on first call.
      pub fn ensure_started(&self) -> Result<()>;
      /// Send LoadEngine for the given module path, receive Loaded.
      /// Cheap (~10–50ms). Required before discovery calls.
      pub fn load_engine(&self, engine_path: &Path) -> Result<LoadEngineResult>;
      /// Send LaunchEngine for the (already-loaded) engine, receive
      /// Launched. Uses the stashed `host_context`. Engine-cost.
      /// Required before instance calls.
      pub fn launch_engine(&self, engine: &str) -> Result<LaunchEngineResult>;
      /// Send a message routed to a specific engine (by name).
      pub fn send(&self, msg: &ToEngine) -> Result<()>;
      /// Receive the next response.
      pub fn recv(&self) -> Result<FromEngine>;
      /// Shut down the entire subprocess (all engines). Idempotent;
      /// safe to call from `ProjectContext::Drop` via
      /// `EngineRegistry::shutdown_all`.
      pub fn shutdown(&self) -> Result<()>;
  }
  ```
  The `TsEngineHost` is **shared across all TS engines** in a project
  render and across both passes of project rendering (Pass 1's
  `EngineClaimsFileStage` (Plan 1c Phase 2) may trigger spawn; Pass 2's
  `EngineExecutionStage` reuses the running subprocess). It lives
  inside `EngineRegistry`'s `TsEngine` instances as `Arc<TsEngineHost>`
  clones.

  The `Arc<EngineRegistry>` is **constructed at `ProjectContext`
  construction time** after extension discovery — Plan 1c Phase 2
  owns the construction sequence. The registry is threaded onto every
  per-document `StageContext` as `registry: Arc<EngineRegistry>` so
  both Pass 1 and Pass 2 consult the same registry and the same
  shared subprocess. The registry's `engines` map is frozen once the
  `Arc` is handed out; inner mutation inside `TsEngine`'s
  `OnceLock`/`Mutex` caches and the registry's `aliases` /
  `diagnostics` mutexes (Phase 4) is unaffected. Single-doc renders
  go through `DefaultProjectType` and pick up the registry the same
  way.

  Test overrides migrate from `RenderConfig::engine_registry`
  (`crates/quarto-core/src/pipeline.rs:112`) to building a
  `ProjectContext` with a custom registry; see Plan 1c Phase 2 for
  the migration details.

- [ ] **Ship the placeholder bundle file** at
    `ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js`. Plan 1a
    creates this file (and the parent directories) with the placeholder
    content shown in "Bundle embedding" below. Commit it to git so
    `include_str!` succeeds in fresh clones. Plan 1b replaces the file
    contents (not the path) with the real esbuild output. This follows
    the existing repo convention for `include_str!`-embedded JS bundles
    (see `crates/quarto-system-runtime/js/dist/ejs-bundle.js`): the
    bundle is the q2 binary's *source*, just authored in TypeScript, so
    it's versioned alongside the Rust code that depends on it. Avoids
    introducing a build-ordering dependency between cargo and npm —
    plain `cargo build` works on any checkout without `npm run build`
    having run first.
- [ ] **Add `quarto_util::quarto_runtime_dir() -> std::io::Result<PathBuf>`**.
    Cross-platform via the `dirs` crate: prefer `dirs::runtime_dir()`
    (`$XDG_RUNTIME_DIR` on Linux), fall back to `dirs::cache_dir()` on
    macOS/Windows, append `quarto`, create-if-missing. Returns
    `~/Library/Caches/quarto` on macOS, `%LOCALAPPDATA%/quarto` on
    Windows. Distinct from the Jupyter runtime dir (which
    `JupyterDaemon` accesses via `runtimelib::dirs::runtime_dir()` and
    is correctly Jupyter-namespaced for kernel-connection files).
    `EngineHostContext.runtime_dir` is sourced from this helper. Test:
    returns a writable directory; respects `$XDG_RUNTIME_DIR`;
    quarto-namespaced.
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
  Currently `pampa::lua::{HtmlDependency, TextInclude, IncludeLocation}` are
  re-exported from `pampa::lua` (the underlying types live alongside
  Lua-filter native-runtime code). Move the types to
  `crates/quarto-core/src/dependency.rs` (which already owns the consumer
  helpers `store_html_dependencies` and `push_text_includes`). `pampa::lua`
  re-exports them for existing callers. The intent: land
  `html_dependencies: Vec<HtmlDependency>` on `ExecuteResult` without
  forcing `quarto-core` consumers to depend on the `pampa::lua` module.
  The earlier-mentioned `#[cfg(not(target_arch = "wasm32"))]` gate at
  `pampa/src/lua/mod.rs:38` only guards `NativeRuntime`, not the dependency
  types themselves; no WASM gating is needed on `ExecuteResult.html_dependencies`.

- [ ] **Add `html_dependencies: Vec<HtmlDependency>` to `ExecuteResult`** in
  `crates/quarto-core/src/engine/context.rs`. `EngineExecutionStage` calls
  `crate::dependency::store_html_dependencies` on this field after each
  execute, in addition to extending `ctx.includes` from `result.includes`.

  **The two channels are disjoint** (see Phase 1's "Two disjoint dep
  channels" note). `ExecuteResult.includes` (`PandocIncludes`) carries
  pre-rendered HTML/text fragments from Q1-shaped engines (the harness
  routes `engine.dependencies(...)` results here); `ExecuteResult.html_dependencies`
  carries structured `{ name, stylesheets, scripts }` manifests from
  engines that opt into a Q2-native registration API (Plan 1b's
  `quarto.htmlDependency()` helper). Engines populate one or both;
  q2 routes each to its own sink without dedup logic at the boundary.

- [ ] **Dedup `HtmlDependency` by `name` in `store_html_dependencies`.**
  Today the function does no dedup, so two engines emitting `{ name: "jquery", … }`
  would both write to `libs/jquery/…` and clobber each other in the
  artifact store. Add first-wins semantics (matching Q1's behavior at
  `~/src/quarto-cli/src/command/render/pandoc-dependencies-html.ts:221-227`):
  on a duplicate-name registration, the second registration is dropped
  and a `DiagnosticMessage::warning` is pushed to the diagnostics vector
  naming both registrants. The dedup happens at storage time
  (q2's artifact-store-as-canonical-sink), unlike Q1 which dedupes at
  injection time.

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
      // `ProjectContext`; see Plan 1c Phase 2). Engines may inspect
      // file content (Julia checks for `# %%` percent-script markers);
      // without this cache, project scans re-read the same files for
      // every (file, engine) pair.
      // Cache key is the canonical path; the ext argument is derived
      // from the path so it isn't part of the key.
      // Watch/preview caveat: when `ProjectContext` persists across
      // rebuilds (single-page reload after edit), file content can
      // change between renders but the cache will not invalidate.
      // Today's behavior is "stale cache survives the rebuild";
      // revisit when q2 grows watch-mode lifecycle hooks. See the
      // cache-lifetime note further below.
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
  Shutdown is on `TsEngineHost`, not per-engine. The `Arc<EngineRegistry>`
  lives on `ProjectContext` (see Plan 1c Phase 2) and is the lifetime
  root for all `Arc<TsEngineHost>` clones; when `ProjectContext` drops
  at the end of a render, the last `Arc<TsEngineHost>` drop triggers
  `shutdown()`. Drop ordering: `ProjectContext::Drop` calls
  `registry.shutdown_all()` → calls `host.shutdown()?` → log-on-error
  (Drop can't propagate `Result`).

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

  **Test (Plan 1a, Rust-side invariant only).** Race two
  `ensure_launched` calls on the same `TsEngine` (two threads,
  `Barrier` synchronizing the start) against a `MockTransport` (see
  the testing items below). Assert: `OnceLock` ends up populated
  with a single `LaunchEngineResult`, no panic, and the
  `LaunchEngine` message count observed by the mock is 1 or 2 (the
  benign-race window — never 0, never > thread count). The
  "engine.launch() invoked exactly once" assertion is **Plan 1b's
  contract** and is tested in Plan 1b against the real harness;
  end-to-end coverage of the Rust+harness composition lives in
  Plan 1c's echo-engine integration test.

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
    the `Arc<EngineRegistry>` owned by `ProjectContext` (Plan 1c
    Phase 2) and the `Arc<TsEngineHost>` clones it owns. A project
    scan that consults N engines for M files would otherwise pay
    N×M file reads (engines like Julia inspect content for
    percent-script markers); the cache reduces that to N×M results
    but ≤M file reads per engine. The cache assumes the file's
    content does not change *during* the render — a reasonable
    invariant since q2 reads inputs once at pipeline entry.

    **Watch/preview caveat.** When `ProjectContext` persists across
    rebuilds (e.g., a watch-mode preview server reusing the same
    context for incremental rerenders), file content can change
    between renders but the cache will not invalidate. Today's
    behavior is "stale cache survives the rebuild." Acceptable for
    Plan 1a's scope — engines that key on file content
    (Julia checking for percent-script markers) are unlikely to see
    the markers added/removed mid-session. Revisit when q2 grows
    explicit watch-mode lifecycle hooks; the right fix is probably
    a `clear_caches()` call invoked between rebuilds, not mtime/
    hash invalidation. Engine-content-aware caching across renders
    is otherwise out of scope (the Phase-8 profile cache does this
    for `DocumentProfile`, not for engine claims).

  **Hint validation at load time:** when `LoadEngine` returns
  `discovery.valid_extensions`, validate that any non-empty
  `file_extension_hints` superset-contains it. If the engine claims
  extensions outside the declared hints, emit a `DiagnosticMessage::warning`
  naming the extensions and the engine — the static-hint pre-filter
  would silently miss those claims. Same channel for the missing-hints
  cost note (TS engines without `file_extension_hints` trigger
  `LoadEngine` on every `.qmd` render). All Plan-1a-time engine
  warnings/errors flow through `DiagnosticMessage` (q2's standard
  user-facing diagnostic channel — `crates/quarto-error-reporting/src/diagnostic.rs:122-187`),
  not `tracing::warn!`. The registry holds
  `pub diagnostics: Mutex<Vec<DiagnosticMessage>>` (see registry-state
  block below); `ProjectContext` drains it at end of init and forwards
  to the pipeline observer. `tracing::warn!` is reserved for operator
  logging.

  **Registry state added by Plan 1a.** The `EngineRegistry` carries two
  mutex-protected maps in addition to its immutable `engines` map:
  ```rust
  pub struct EngineRegistry {
      engines:     HashMap<String, Arc<dyn ExecutionEngine>>,        // immutable post-construction
      aliases:     Mutex<HashMap<String, ExtensionId>>,              // runtime_name → extension_id, lazily populated
      diagnostics: Mutex<Vec<DiagnosticMessage>>,                    // hint-validation, missing-hints, name-collision warnings
  }
  ```
  Both mutexes are independent of `TsEngineHost`'s transport mutex.
  Following the `JupyterDaemon` pattern (`crates/quarto-core/src/engine/jupyter/daemon.rs`)
  — separate locks for separate concerns; no cross-locking.

  **Name validation at load time:** when `name_declared` is true,
  assert `LoadEngineResult.name == self.name`. Mismatch is a hard
  error pointing at the YAML: `Engine extension declares 'name: {self.name}'
  in _extension.yml but the loaded module reports 'name: {actual}'.
  Update _extension.yml or the engine module's name property.`
  When `name_declared` is false, the registry's `aliases` map is
  updated with `LoadEngineResult.name → self.name` so subsequent
  lookups by runtime name resolve to this engine. **Insertion is
  transactional**: a single `aliases.lock()` covers both the
  collision check and the insert, so two concurrent `LoadEngine`
  round-trips for different extensions returning the same runtime
  name produce a deterministic hard error on whichever ran second.

  **Name-collision policy: hard error.** Any of the following is a
  hard error that fails the render with a clear message naming both
  conflicting engines:

  1. Two extensions declare the same `name` in their `_extension.yml`.
     The error fires at registry construction time (Plan 1c Phase 2),
     before Pass 1 begins.
  2. Two lazy-loaded engines (no declared name) self-report the same
     runtime `name` from `LoadEngine`. The error fires under the
     `aliases.lock()` when the second engine's `LoadEngineResult.name`
     would overwrite the first entry.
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
- [ ] **Create `MockTransport` test helper.** A test-only impl of
    `EngineTransport` (under `#[cfg(test)]` in
    `crates/quarto-core/src/engine/ts_process.rs`) backed by a
    `VecDeque<FromEngine>` of canned responses and a `Vec<ToEngine>`
    capturing every sent message. Exposes:
    ```rust
    impl MockTransport {
        pub fn with_responses(responses: Vec<FromEngine>) -> Self;
        pub fn sent_messages(&self) -> &[ToEngine];
    }
    ```
    Plus a test-only constructor `TsEngineHost::with_transport(Box<dyn EngineTransport>)`
    that bypasses the subprocess spawn. All Phase 4 unit tests use
    `MockTransport`; no Deno required to run Plan 1a's test suite.

    End-to-end coverage of the real Plan 1b bundle lives in
    Plan 1c's echo-engine integration test (Plan 1c Phase 3); the
    harness-side idempotency contract is tested in Plan 1b directly
    against Plan 1b's harness. Plan 1a does not own subprocess-level
    fidelity tests.
- [ ] **Optional `StdioTransport` smoke test.** A ~5-line Deno fixture
    (`tests/fixtures/echo-line.js`) that reads one JSON line from stdin
    and writes back a canned `Loaded` response. Used in a single test
    that asserts `StdioTransport`'s JSON-lines framing across a real
    process boundary works. Skipped if `deno` is not on PATH (use the
    `has_deno()` helper pattern). Engine semantics are not exercised
    here — only transport.
- [ ] Write `MockTransport` round-trip test: build a `TsEngineHost`
    via `with_transport`; send a `LoadEngine` followed by a
    `ClaimsLanguage`; assert the response round-trips and that the
    captured `sent_messages()` contains the expected sequence.
- [ ] Write state-machine test: a `TsEngine` backed by a
    `MockTransport` answers discovery without triggering
    `LaunchEngine`; calling `execute` triggers `LaunchEngine` exactly
    once on the wire (one `ToEngine::LaunchEngine` in the captured
    log).
- [ ] Write race-free-init test: two threads concurrently call
    `ensure_launched()` on the same `TsEngine` (synchronized via
    `std::sync::Barrier`) against a `MockTransport` whose responses
    are pre-seeded with two `Launched` results. Assert: `OnceLock`
    converges to a single value, no panic, captured `LaunchEngine`
    message count is 1 or 2 (the benign-race window — never 0,
    never > 2). This tests the Rust-side invariant Plan 1a owns; the
    "engine.launch() invoked exactly once" assertion lives in Plan 1b.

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

The lifecycle is managed by `TsEngineHost`. See Phase 2 for the
authoritative ownership model: `Arc<EngineRegistry>` is constructed
at `ProjectContext` construction time (Plan 1c Phase 2 owns the
construction sequence), threaded onto per-document `StageContext` as
`registry: Arc<EngineRegistry>`, and shared across Pass 1
(`EngineClaimsFileStage` — Plan 1c) and Pass 2 (`EngineExecutionStage`).
Individual `TsEngine` structs hold `Arc<TsEngineHost>` clones plus
their engine name. Test overrides migrate from
`RenderConfig::engine_registry` to building a `ProjectContext` with
a custom registry; see Plan 1c Phase 2.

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
discovered on the next launch via transport files in the runtime
directory. Julia uses a single fixed name (`julia_transport.txt` in
`juliaRuntimeDir()`); Jupyter uses md5-hashed-per-target filenames in
a `jt/` subdirectory of the Jupyter runtime dir
(`~/src/quarto-cli/src/execute/jupyter/jupyter-kernel.ts:308-324`).
So a SIGKILL on the harness costs us roughly: subprocess respawn
(~100-200ms) + module re-import + `LaunchEngine` round-trip (which
for daemon-backed engines is mostly a transport-file read and socket
reconnect). Not a full daemon relaunch. For trivial engines without
a daemon, the cost is even lower.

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

**Why the bundle is committed.** This follows the established repo
convention for `include_str!`-embedded JS bundles (see
`crates/quarto-system-runtime/js/dist/ejs-bundle.js`). From the q2
binary's perspective, the bundle is *source* — it's authored in
TypeScript instead of Rust, but the q2 crate consumes it as an
input, just as any Rust crate consumes its `.rs` files. Treating it
as a versioned source artifact avoids introducing a build-ordering
dependency between cargo and npm: plain `cargo build` works on any
checkout, fresh clones included, without anyone having had to run
`npm run build` first. The general "no committed artifacts" principle
applies to *transient* build outputs (target/, node_modules/, generated
docs) — bundles destined for `include_str!` are a recognized exception
in this tree.

This separation lets Plan 1a land standalone — the Rust code compiles
and Plan 1a's tests run against `MockTransport` (see Phase 4 testing
items), not the embedded placeholder. Production use of TS engine
extensions requires Plan 1b's bundle to have replaced the placeholder;
until then, any attempt to actually launch a TS engine fails immediately
with the placeholder's error message — clear, actionable.

At runtime (with the real bundle), the embedded string is written to a
temp file and executed with `deno run --allow-all <tempfile>`. The real
bundle is expected to be 200–500 KB depending on `@quarto/api/jupyter`
complexity (see Plan 1b's "Bundle size note" for details and possible
future mitigations such as a cargo feature gate).

## Success Criteria

- [ ] `MockTransport`-based round-trip works: `TsEngineHost::with_transport`
  test constructor lets unit tests exercise `LoadEngine`/`LaunchEngine`/
  discovery/execute/intermediateFiles without spawning Deno
- [ ] Optional `StdioTransport` smoke test against a 5-line `echo-line.js`
  fixture confirms JSON-lines framing across a real process boundary
  (skipped if `deno` not on PATH)
- [ ] End-to-end against the real Plan 1b bundle is exercised in
  Plan 1c's echo-engine integration test, not here
- [ ] Two-step lazy lifecycle: `LoadEngine` runs without `LaunchEngine`;
  discovery methods don't trigger launch
- [ ] `TsEngine` implements `ExecutionEngine` (discovery, file conversion,
  execute, intermediate_files) using only q2-native types on the trait
  surface; protocol types stay inside `ts_engine.rs`
- [ ] Built-in engines (knitr, jupyter) implement `claims_language` and
  `claims_file` per Phase 3; no `partitioned_markdown` method exists on
  the trait or in the protocol
- [ ] `ExecuteResult.html_dependencies: Vec<HtmlDependency>` is populated
  by `TsEngine::execute` from harness-emitted structured deps; the
  Q1-shaped `dependencies()` resolution path populates `ExecuteResult.includes`
  (the channels are disjoint per Phase 1's "Two disjoint dep channels")
- [ ] `store_html_dependencies` dedupes by `name` (first-wins) and emits a
  `DiagnosticMessage::warning` on duplicate registration
- [ ] `HtmlDependency`/`TextInclude` relocated from `pampa::lua` to
  `quarto-core::dependency` with re-export
- [ ] `HANDLED_LANGUAGES` constant introduced; knitr's hardcoded list reads
  from it; `TsEngine::execute` populates `TsExecuteOptions.handled_languages`
  from it
- [ ] `ExecutionError::NotSupported(&'static str)` variant added
- [ ] `EngineRegistry` carries `aliases: Mutex<HashMap<String, ExtensionId>>`
  and `diagnostics: Mutex<Vec<DiagnosticMessage>>`; alias insertion is
  transactional under a single `lock()`
- [ ] `quarto_util::quarto_runtime_dir()` helper added; sourced into
  `EngineHostContext.runtime_dir`
- [ ] Placeholder bundle committed at
  `ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js` so
  `include_str!` compiles on fresh clones; replaced by Plan 1b's
  real esbuild output
- [ ] Deno-not-installed case produces a clear error message
- [ ] Timeouts and cancellation use SIGKILL directly (no cooperative
  cancel); cancellation token wires through to the same path
- [ ] All existing tests pass (no regressions)
- [ ] All protocol message types have serialization round-trip tests
- [ ] (Harness dispatching, idempotency, and bundle-build are Plan 1b's
  success criteria, not this plan's)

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
    runtime_dir: String,          // quarto-app-scoped runtime directory:
                                  // $XDG_RUNTIME_DIR/quarto on Linux,
                                  // ~/Library/Caches/quarto on macOS,
                                  // %LOCALAPPDATA%/quarto on Windows.
                                  // Sourced from `quarto_util::quarto_runtime_dir()`
                                  // (added by Plan 1a Phase 2). Distinct from the
                                  // Jupyter runtime dir which JupyterDaemon
                                  // accesses via `runtimelib::dirs::runtime_dir()`
                                  // for kernel connection files — that's the
                                  // Jupyter convention and is correct for that
                                  // purpose.
    pandoc_path: Option<String>,  // Absolute path to pandoc binary, or None
                                  // if pandoc isn't on PATH and `QUARTO_PANDOC`
                                  // isn't set. Sourced from
                                  // `BinaryDependencies.pandoc` (which
                                  // honors `QUARTO_PANDOC` env var, then
                                  // falls back to `which::which("pandoc")`).
                                  // Today no TS engine reads this — the Julia
                                  // engine emits Pandoc-compatible markdown
                                  // and lets the q2 driver invoke pandoc
                                  // separately. Field is forward-compat for
                                  // engines or `@quarto/api` helpers that
                                  // need to invoke pandoc directly.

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
// `kIdentifierDefaultsKeys`) imported from
// `~/src/quarto-cli/src/config/constants.ts` (Q1's quarto-cli source —
// NOT the `@quarto/types` package; earlier drafts of this plan named
// the wrong path).
// Why move the partition to the harness: the lists ARE Q1 — keeping them
// on the side that already speaks Q1's vocabulary means automatic key-set
// updates when we sync from Q1, no Rust-side translation table to
// maintain. q2's `Format` (`crates/quarto-core/src/format.rs:131`)
// carries the identifier quad (`base-format`/`target-format`/`display-name`
// from the enum + `target_format` + `display_name` fields, plus the
// `extension_name` field forwarded as `extension-name`) plus q2-internal
// fields (`output_extension`, `native_pipeline`) that don't cross the
// protocol;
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
// `extension-name`. Plan 1a forwards all four to match Q1's shape exactly.
// `extension-name` has no current engine consumer in Q1's tree (it's read
// by UI/link code: `format-html-links.ts`, `manuscript.ts`), but
// forwarding it is effectively zero cost (one optional field, omitted
// from the wire when None) and avoids a protocol break the moment a
// future engine, harness helper, or `@quarto/api` utility ports a Q1
// reader. q2's `Format.extension_name: Option<String>` is the source.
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
    #[serde(rename = "extension-name", skip_serializing_if = "Option::is_none")]
    extension_name: Option<String>,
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

// === Path conventions on the wire ===
//
// All file-path strings in the protocol are **absolute and lexically
// normalized** (no symlink resolution). This applies to
// `TsExecuteOptions.source_path`, `TsSourcePosition.file`, and any
// future path-typed field. Normalization is performed in `TsEngine`
// before message serialization: a relative path is joined with
// `ExecutionContext.cwd`; the result is `path.normalize()`-equivalent
// (resolve `.` / `..` lexically; do NOT call `canonicalize` / follow
// symlinks). Windows drive letters are upper-cased. Matches Q1's
// `normalizePath` (`~/src/quarto-cli/src/core/path.ts:319-328`).
// The harness may rely on string equality between two wire paths
// referring to the same file.
//
// Synthetic source keys (e.g., Plan 1c's `"…::converted"` keys for
// `markdownForFile` outputs) never appear on the wire as
// `TsSourcePosition.file` — pieces with no real source flatten to
// `source: None` (the existing `FilterProvenance` rule) before
// serialization.
//
// Files that don't exist on disk: the harness's source-map decoder
// must tolerate `ENOENT` gracefully (in-memory-only files,
// deleted-since-execution files); provenance for the affected piece
// falls back to "unmappable." See Plan 1b's source-map decoder spec.
//
// Normalization is intentionally local to `TsEngine`. Pushing it down
// to `SourceContext::add_file` would affect every consumer (ariadne
// snippets, trace export, IDE diagnostics) and is out of scope; if a
// future plan needs the same contract for non-engine uses, the right
// move is normalization at `SourceContext` registration time.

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
// `engine.dependencies()` resolution. The two dep channels are disjoint
// (see Phase 1's "Two disjoint dep channels" note):
// - `includes` carries Q1-shaped pre-rendered fragments. The harness
//   routes the `DependenciesResult.includes` from Q1's
//   `engine.dependencies(...)` here.
// - `html_dependencies` carries structured `{ name, stylesheets, scripts }`
//   manifests from engines that opt into the Q2-native registration API
//   (Plan 1b's `quarto.htmlDependency()` helper). For Q1-shaped engines,
//   this field is left empty.
//
// `needs_postprocess` is intentionally NOT on the wire: q2 has no
// postprocess stage today and no consumer for the flag. It will return
// when q2 grows engine post-pandoc hooks, alongside the corresponding
// pipeline stage. See `claude-notes/plans/2026-04-18-html-js-deps-design.md`.
struct TsExecuteResult {
    markdown: String,
    supporting: Vec<String>,
    filters: Vec<String>,
    includes: Option<TsPandocIncludes>,
    // Populated by engines that opt into Q2-native structured-deps
    // registration via Plan 1b's `quarto.htmlDependency()` helper.
    // Q1-shaped `dependencies()` resolution does NOT populate this
    // field; it populates `includes` instead. q2-side `TsEngine::execute`
    // translates each `TsHtmlDependency` into
    // `quarto_core::dependency::HtmlDependency` (Vec<String> →
    // Vec<PathBuf>) and stores the result on
    // `ExecuteResult.html_dependencies`. Path contract: see
    // `TsHtmlDependency` block below.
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
from `~/src/quarto-cli/src/config/constants.ts` (Q1's quarto-cli source
— NOT the `@quarto/types` package; earlier drafts of this plan named
the wrong path). Why this side: the lists ARE Q1, and keeping them on
the side that already speaks Q1's vocabulary means automatic key-set
updates when we sync from Q1.
q2's `Format` (in `crates/quarto-core/src/format.rs:131`) carries the
four identifier fields forwarded to the protocol (`base-format` from
`Format.identifier.as_str()`, `target-format` from `Format.target_format`,
`display-name` from `Format.display_name`, `extension-name` from
`Format.extension_name`) plus q2-internal fields (`output_extension`,
`native_pipeline`) that don't cross the protocol;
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
| `Scalar(Yaml::Real(s))` | `Number(s.parse::<f64>())` if finite; `String(s)` if non-finite (`.inf` / `.nan` / `+/-Infinity`). Rationale: `serde_json::Number::from_f64` returns `None` for non-finite values, so the path fallback is exercised in practice (see test fixtures in `crates/quarto-yaml-validation/src/schema/helpers.rs`). q2 deliberately preserves the YAML literal as a string rather than collapsing to `Null` the way Q1's `JSON.stringify` does — Q1's behavior loses information; q2's keeps it. No current engine reads a non-finite float from format config, so the divergence is observable but not load-bearing. |
| `Scalar(Yaml::Boolean(b))` | `Bool(b)` |
| `Scalar(Yaml::Null)` / `Scalar(Yaml::BadValue)` / `Scalar(Yaml::Alias(_))` | `Null` |
| `Scalar(Yaml::Array)` / `Scalar(Yaml::Hash)` | recurse |
| `Array(items)` | `Array(items.map(...))` |
| `Map(entries)` | `Map(entries.map(...))` |
| `Path(s)` | resolved to absolute `String(_)` at metadata-merge time. q2 already does this for project paths via `adjust_paths_to_document_dir`; if any unresolved `Path` reaches `TsEngine`, fall back to `String(s)` (the only Q1 engine consumer of path-shaped config keys is Jupyter's `kIpynbFilters`, which resolves them itself relative to the document directory). |
| `Glob(s)` | expand to `Array(Vec<String>)` at metadata-merge time. If unexpanded, fall back to `String(s)` and document the limitation. No Q1 engine reads a glob from `format.execute/render/pandoc` today. |
| `Expr(s)` | evaluate at metadata-merge time, or `String(s)` if not resolvable. No Q1 engine reads an `Expr` from format config today. |
| `PandocInlines(_)` / `PandocBlocks(_)` | should not appear in execute/render/pandoc/identifier sections at the engine boundary. Defensive policy: stringify via Pandoc-stringify (matching `pandocStringify` semantics) and emit `String(text)`, plus a `DiagnosticMessage::warning` (gated by `cfg(debug_assertions)`) to flag the unexpected shape. |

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
