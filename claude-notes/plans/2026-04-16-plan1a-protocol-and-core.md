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
  owns file-format-specific knowledge (percent scripts, spin scripts)
  and code execution. `markdownForFile` and `partitionedMarkdown` are
  in the protocol because the engine knows how to read its own file
  formats and may run filters (ipynb-filters) before partitioning.
  `target()` is harness-internal — q2 constructs execution targets
  from its AST natively.

  **Shared subprocess model:** One Deno process hosts all TS engine extensions.
  Every message (except `Shutdown`) carries an `engine: String` field to route
  to the correct engine. Engine lifecycle in the subprocess is **two-step**:
  `LoadEngine` runs the engine module's `import()` and returns its discovery
  surface (cheap — ~10–50ms); `LaunchEngine` calls `engine.launch(context)` to
  produce the `ExecutionEngineInstance` (engine-cost — Julia: 5+s; mermaid-style:
  ~0). Discovery messages (`ClaimsLanguage`/`ClaimsFile`) only require the
  module to be loaded; instance methods (`Execute`, `MarkdownForFile`,
  `PartitionedMarkdown`, `IntermediateFiles`) require it to be launched. This
  matches Q1's two-tier interface (`ExecutionEngineDiscovery` →
  `ExecutionEngineInstance`) and avoids paying launch cost during project scans
  that never execute the engine.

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
      #[serde(rename = "partitionedMarkdown")]
      PartitionedMarkdown { engine: String, file: String, format: Option<TsFormatInfo> },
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
      #[serde(rename = "partitionedMarkdownResult")]
      PartitionedMarkdownResult { result: TsPartitionedMarkdown },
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
  | `partitionedMarkdown(file, fmt)` | `PartitionedMarkdown` → `PartitionedMarkdownResult` | Also on Rust `ExecutionEngine` trait. Default impl in q2 is `partition_via_ast` (parse via pampa, extract yaml/heading/body, re-serialize via `write_with_source_info`). Jupyter overrides for ipynb-filter support. See [ipynb-filters research plan](2026-04-23-ipynb-filters-and-engine-partitioning.md). |
  | `execute(options)` | `Execute` → `ExecuteResult` | Core execution. Harness folds `dependencies()` into this round-trip — see the dependencies translation note below. |
  | `dependencies(options)` | **Harness-internal** | Q1's deferred `engineDependencies` → `PandocIncludes` resolution. The harness calls `engine.dependencies(...)` itself when an execute response includes `engineDependencies`, and merges the resolved files into `executeResult.htmlDependencies`. Not a protocol message; q2 receives the resolved q2-shaped form. |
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
    `ClaimsLanguage`, `ClaimsFile`, `MarkdownForFile`, `PartitionedMarkdown`,
    `Execute`, `IntermediateFiles`
  - Test each `FromEngine` variant: `Loaded`, `Launched`, `Error`,
    `ClaimsLanguageResult`, `ClaimsFileResult`, `MarkdownForFileResult`,
    `PartitionedMarkdownResult`, `ExecuteResult`, `IntermediateFilesResult`

  **Data type round-trip tests:**
  - `LoadEngineResult` — name, valid_extensions, has_partitioned_markdown
  - `LaunchEngineResult` — can_freeze, generates_figures
  - `EngineHostContext` — with and without project_dir
  - `TsMappedStringWithMap` — with and without file_name, with source_map entries
  - `TsSourceMapEntry` — verify serialization of byte-range pieces
  - `TsFormatInfo` — with categorized HashMap sections populated
  - `TsFormatIdentifier` — all fields
  - `TsPartitionedMarkdown` — all fields populated, with and without yaml/heading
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
  - `target: ExecutionTarget` — `{ source, input, markdown: MappedString, metadata }`
  - `format: Format` — nested object with `pandoc.to`, `execute.*` (daemon, cache), figure options, etc.
  - `resourceDir`, `tempDir`, `libDir`, `projectDir`, `cwd`, `params`, `quiet`

  The Deno harness bridges this: it receives `TsExecuteOptions` from q2, wraps the QMD text as a `MappedString`, and constructs the `ExecutionTarget` and `Format` objects the engine expects. Unlike the original plan, the harness does NOT need to call `quarto.markdownRegex.extractYaml()` — q2 provides the pre-extracted metadata directly.

  **q2-side construction is confined to `TsEngine`.** All `TsMetadataValue`,
  `TsFormatInfo`, `TsSourceMapEntry`, etc. are constructed inside
  `crates/quarto-core/src/engine/ts_engine.rs` from q2-native sources:
  - `metadata` ← extracted from `DocumentAst.meta` (`ConfigValue`) at
    `EngineExecutionStage` time, converted to `HashMap<String, TsMetadataValue>`.
  - `format` ← extracted from `StageContext.format` (q2-native `Format`),
    converted to `TsFormatInfo` using Quarto 1's key classification lists
    (kExecuteDefaultsKeys, kRenderDefaultsKeys, kPandocDefaultsKeys).
  - `params` ← extracted from `metadata.params` if present.
  - `source_map` ← flattened from `ExecutionContext.source_info` (Plan 0).
  - `handled_languages` ← from a shared constant `HANDLED_LANGUAGES`
    (see Phase 4); knitr's existing `KnitrExecuteParams.handled_languages`
    list is migrated to read from this constant in the same edit.

  No Ts* protocol type is constructed outside `ts_engine.rs`. The trait,
  `ExecutionContext`, and `ExecuteResult` see only q2-native types.

  Fields used by the Julia engine (our validation target):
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
  The `TsEngineHost` is **shared across all TS engines** in a project render.
  It is owned by the `EngineRegistry` (in `StageContext`) as an
  `Arc<TsEngineHost>`. Each `TsEngine` holds a clone of the `Arc`.

- [ ] Spawn Deno with: `deno run --allow-all <engine-host-deno.js>`
  - `--allow-all` because engine extensions need file/net/process access
  - Consider more granular permissions later
- [ ] Handle Deno not being installed: check PATH, clear error message
- [ ] Handle process crashes: detect unexpected EOF on stdout, mark subprocess
    dead, fail the in-flight render. For project renders, the subprocess is
    lazily respawned for the next document (engine launch state is lost — each
    previously-launched engine relaunches on its next use; daemon-backed engines
    typically reconnect to a still-alive daemon via transport file, so the cost
    is ~hundreds of ms per affected engine, not a full daemon relaunch).
- [ ] **Per-request timeouts.** Each protocol round-trip has its own timeout window:
    - Discovery (`LoadEngine`, `ClaimsLanguage`, `ClaimsFile`): **10s fixed**.
      `LoadEngine` should be ~50ms; claims_* near-instant; 10s is generous.
    - Instance methods (`LaunchEngine`, `MarkdownForFile`, `PartitionedMarkdown`,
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
    terminates on EOF.
- [ ] Write test: spawn a simple Deno script, send/receive multiple messages on the same process
- [ ] Write test: timeout path — slow engine response → SIGKILL → clear
    timeout error naming the engine and operation
- [ ] Write test: malformed stdout output → subprocess killed, clear diagnostic
    naming `console.log`/`console.info` as likely cause

### Phase 3: ExecutionEngine trait — discovery + file conversion + partitioning

Extend the `ExecutionEngine` trait with discovery, `markdown_for_file`, and
`partitioned_markdown`. **All trait surface uses q2-native types only.**
Q1's other lifecycle hooks (`filterFormat`, `executeTargetSkipped`,
`postprocess`, `canKeepSource`, `postRender`, `dependencies`) are intentionally
**not** added to the trait — they have no q2 callers, and adding them would
require designing q2-native equivalents for protocol-only types
(`TsExecutionTarget`, `TsRenderOptions`, etc.) without a real second
implementer to pin them against. When q2 grows callers, they'll appear at
both layers (trait method + protocol message) using q2-native types.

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

- [ ] Define `PartitionedMarkdown` Rust struct (q2-native, in
  `crates/quarto-core/src/engine/partitioned.rs`):
  ```rust
  use quarto_pandoc_types::{Attr, ConfigValue};

  /// A file's markdown split into structured parts.
  /// q2-native equivalent of Quarto 1's PartitionedMarkdown.
  pub struct PartitionedMarkdown {
      /// Parsed YAML frontmatter (None if no frontmatter present).
      pub yaml: Option<ConfigValue>,
      /// Text of the first heading (None if no heading).
      pub heading_text: Option<String>,
      /// Pandoc attributes of the first heading (id, classes, key-values).
      /// `Some(attr)` whenever a heading was found, even if the attr
      /// itself is empty.
      pub heading_attr: Option<Attr>,
      /// Whether the document contains an explicit `:::{#refs}` div
      /// (the bibliography placeholder). Matches Q1 semantics — this
      /// is NOT about inline `@cite` references.
      pub contains_refs: bool,
      /// Markdown body with the YAML block AND the first heading line
      /// removed (pre-heading content is preserved).
      pub markdown: String,
      /// Markdown body with the YAML block removed (first heading kept).
      pub src_markdown_no_yaml: String,
  }
  ```
  `heading_attr` uses the existing `quarto_pandoc_types::Attr` tuple
  (`(id, classes, keyvalue)`). No new `PandocAttr` struct is introduced.
  `TsEngine` translates `TsPandocAttr.keyvalue: Vec<(String, String)>` into
  `Attr.2: LinkedHashMap` at the boundary (last-write-wins on duplicate
  keys, with a diagnostic if duplicates occur).

  **Behavioral note vs Q1.** Q1's `markdown` and `src_markdown_no_yaml`
  fields are byte-for-byte slices of the source. Our AST-based default
  re-serializes via pampa's QMD writer, so the output may have normalized
  formatting (fence styles, attribute order, whitespace) while remaining
  semantically equivalent. Project-index-style consumers don't care; this
  is documented as a deliberate Q1-incompatible difference.

- [ ] Add **`partition_via_ast` utility** in
  `crates/quarto-core/src/engine/partitioned.rs`:
  ```rust
  /// Default implementation strategy for partitioned_markdown.
  /// Parses to AST, extracts metadata + first heading, re-serializes body
  /// using pampa's `write_with_source_info` (Plan 0).
  pub fn partition_via_ast(
      content: &[u8],
      file_path: &Path,
  ) -> Result<PartitionedMarkdown, ExecutionError>;
  ```
  Implementation outline:
  1. `pampa::readers::qmd::read(content, ..., file_path.to_string_lossy(),
     ...)` → `(Pandoc, ASTContext, _warnings)`.
  2. `yaml = if pandoc.meta.value.is_empty() { None } else
     { Some(meta_to_config_value(&pandoc.meta)) }`.
  3. Find first `Block::Header`: extract `heading_text` (stringified
     inlines), `heading_attr` (clone the header's `Attr`); produce
     `blocks_minus_heading` (the rest of the blocks with that single
     header removed — pre-heading blocks kept).
  4. `contains_refs`: `pandoc.blocks.iter().any(|b| matches!(b, Block::Div(d)
     if d.attr.0 == "refs"))`.
  5. Serialize `Pandoc { meta: empty, blocks: blocks_minus_heading }` via
     `pampa::writers::qmd::write_with_source_info` → `markdown`.
  6. Serialize `Pandoc { meta: empty, blocks: pandoc.blocks }` via
     same → `src_markdown_no_yaml`.

  Three small free helpers alongside (~30 lines + tests):
  - `meta_to_config_value(&Meta) -> ConfigValue` — wraps the
    `LinkedHashMap<String, ConfigValue>` as a `ConfigValue::map`.
  - `strip_first_header(Vec<Block>) -> (Option<(String, Attr)>, Vec<Block>)`
    — finds and removes the first `Block::Header`.
  - `stringify_inlines(&[Inline]) -> String` — concatenates the text
    content for `heading_text`.

- [ ] Add **partitioned markdown method** to the trait with a real default:
  ```rust
  /// Partition a file's markdown into yaml/heading/body.
  /// Default implementation: read the file via `runtime` (or via
  /// `markdown_for_file` for non-QMD inputs), then `partition_via_ast`.
  /// Jupyter will override to run ipynb-filters when format is provided
  /// (see ipynb-filters research plan).
  fn partitioned_markdown(
      &self,
      file: &Path,
      runtime: &Arc<dyn SystemRuntime>,
      _format: Option<&Format>,
  ) -> Result<PartitionedMarkdown, ExecutionError> {
      let content = if is_qmd_path(file) {
          runtime.file_read(file)?
      } else {
          let (text, _src_info) = self.markdown_for_file(file, runtime)?;
          text.into_bytes()
      };
      partition_via_ast(&content, file)
  }
  ```
  No more `todo!()`. The default works for any QMD file; engines that
  claim non-QMD files (via `claims_file`) get the conversion via
  `markdown_for_file`. Jupyter will override for ipynb-filter-aware
  partitioning.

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
    kernel. **`claims_file`, `valid_extensions`, `markdown_for_file`,
    and `partitioned_markdown` use the trait defaults for now** —
    Jupyter does not claim `.ipynb` or percent scripts in the scope
    of these plans. Built-in non-QMD support is documented as future
    work in Plan 1c (its "Future Work: Built-in engine percent/spin
    script support" section); doing it well requires a Rust port of
    Q1's `markdownFromJupyterPercentScript` plus an `.ipynb` parser,
    neither of which has a current q2 consumer. The trait machinery
    is shipped here so that the future implementation is a drop-in.
  - **KnitrEngine**: `claims_language("r") → Some(1)`. **No
    `claims_file` / `valid_extensions` overrides** (same scope
    decision: spin-script support is future work). Trait defaults for
    `markdown_for_file` / `partitioned_markdown` for now.
  - **MarkdownEngine**: returns defaults (claims nothing).

- [ ] **Promote knitr's hardcoded `["ojs", "mermaid", "dot"]` to a shared
  constant.** Add `pub const HANDLED_LANGUAGES: &[&str] = &["ojs", "mermaid",
  "dot"]` in `crates/quarto-core/src/engine/mod.rs`. Update
  `crates/quarto-core/src/engine/knitr/mod.rs` to read from it instead of
  hardcoding the list. `TsEngine::execute` reads from the same constant
  when populating `TsExecuteOptions.handled_languages`. When q2 grows real
  cell handlers, this constant migrates to a registry — single source of
  truth in the meantime.

- [ ] **Relocate `HtmlDependency` and friends to `quarto-core::dependency`.**
  Currently `pampa::lua::{HtmlDependency, TextInclude, IncludeLocation}` are
  feature-gated behind `#[cfg(feature = "lua-filter")]`. Move the types to
  `crates/quarto-core/src/dependency.rs` (which already owns the consumer
  helpers). `pampa::lua` re-exports them. This unblocks adding
  `html_dependencies: Vec<HtmlDependency>` to `ExecuteResult` without
  inheriting the lua-filter feature gate.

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
- [ ] Write tests for `partition_via_ast`: round-trip a QMD file with
  YAML+heading+body; verify yaml/heading/markdown/src_markdown_no_yaml fields
  are populated correctly. Verify pre-heading content is preserved in
  `markdown` (matching Q1 semantics).
- [ ] Write tests for default `markdown_for_file` returning `NotSupported`,
  and for default `partitioned_markdown` working end-to-end on QMD input
  via the trait default.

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
  `TsEngine`. `Send + Sync` is satisfied because `Arc<TsEngineHost>`,
  `OnceLock`, and `Mutex<HashMap>` are all `Send + Sync`.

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
  Shutdown is on `TsEngineHost`, not per-engine. Called at end of project
  render by the `EngineRegistry` (which owns the `Arc<TsEngineHost>`).

- [ ] Implement `ExecutionEngine` trait — all methods that touch the
  subprocess go through `ensure_loaded` or `ensure_launched`:

  **Existing trait methods:**
  - `name()` → `self.name` (no subprocess call)
  - `is_available()` → check Deno in PATH + bundle file exists (no subprocess call)
  - `can_freeze()` → if launched, `self.instance.get().can_freeze`; if not,
    conservative `false` (no subprocess call to find out)
  - `execute(input, ctx)` → `ensure_launched`, build `TsExecuteOptions` from
    `ctx` (translating `ConfigValue` → `TsMetadataValue`, `Format` →
    `TsFormatInfo`, `SourceInfo` → `Vec<TsSourceMapEntry>`,
    `HANDLED_LANGUAGES` constant → `handled_languages`), send `Execute`, recv
    `ExecuteResult`, translate the response back to q2-native `ExecuteResult`
    (`html_dependencies` from `TsHtmlDependency[]`, `includes` from
    `TsPandocIncludes`, etc.).
  - `intermediate_files(input_path)` → `ensure_launched`, send
    `IntermediateFiles`, recv result, translate `Vec<String>` → `Vec<PathBuf>`.

  **Discovery methods (defined in Phase 3):**
  - `valid_extensions()` → `ensure_loaded`, return `discovery.valid_extensions`.
    Always returns the authoritative answer; module load is cheap.
  - `claims_language(language, first_class)` → **static pre-filter first**:
    - `language_hints == Some(empty)` → return `None` (no load).
    - `language_hints == Some(non-empty)` and language not in list →
      return `None` (no load).
    - Otherwise → check `claims_language_cache`; on miss, `ensure_loaded`,
      send `ClaimsLanguage`, recv `ClaimsLanguageResult`, cache, return.
    Harness converts JS `false` → `null`, `true` → `1`, number →
    `Math.trunc()` to `i32`. Negative values allowed.
  - `claims_file(file, ext)` → **static pre-filter first**:
    - `file_extension_hints == Some(empty)` → return `false` (no load).
    - `file_extension_hints == Some(non-empty)` and ext not in list →
      return `false` (no load).
    - Otherwise → `ensure_loaded`, send `ClaimsFile`, recv `ClaimsFileResult`.
    Not cached (engines may inspect file content).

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

  **Cache determinism contract:** the `claims_language` cache assumes the
  engine's `claimsLanguage` is a pure function of `(language, first_class)`.
  q2 doesn't enforce this; engine authors who introduce non-determinism
  (reading mutable state, side effects) will see stale cache hits. Document
  this as a contract in the engine extension API docs.

  **File conversion (defined in Phase 3):**
  - `markdown_for_file(file, runtime)` → `ensure_launched`, send
    `MarkdownForFile`, recv `MarkdownForFileResult`. Translate the response's
    `source_map: Vec<TsSourceMapEntry>` into a `SourceInfo::Concat` and
    return `(text, source_info)`. (`runtime` is unused — the subprocess
    reads files via Deno.) Called only for non-QMD files claimed via
    `claims_file`.
  - `partitioned_markdown(file, runtime, format)` → if
    `discovery.has_partitioned_markdown` is true, `ensure_launched`, send
    `PartitionedMarkdown` (translating `Format` → `TsFormatInfo`), recv
    `PartitionedMarkdownResult`, translate `TsPartitionedMarkdown` →
    `PartitionedMarkdown` (converting `TsMetadataValue` → `ConfigValue` for
    `yaml`, `TsPandocAttr` → `Attr` with last-write-wins on duplicate keys).
    Otherwise, fall through to the trait default (which uses
    `partition_via_ast`). The engine doesn't have to override
    `partitioned_markdown` to get correct behavior — the default works for
    any QMD content.

  Note: `run()` is excluded from the protocol — it's fundamentally different
  (long-running interactive mode, not request/response). Deferred to a future
  plan.

- [ ] Wire into engine module (`engine/mod.rs`): add `ts_engine`, `ts_process`,
    `ts_protocol`, and `partitioned` modules. The first three are gated behind
    `#[cfg(not(target_arch = "wasm32"))]` (same gate as knitr/jupyter);
    `partitioned` (the q2-native partition utility) is unconditional so all
    engines can use the default impl. Re-export `TsEngine`, `TsEngineHost`,
    and `PartitionedMarkdown` from `engine/mod.rs`.
- [ ] The `Mutex` on the transport lives inside `TsEngineHost`, not in
    `TsEngine`. `Mutex` (not `RwLock`) is correct since every operation needs
    exclusive access (both reads and writes go through the same transport).
    The subprocess is inherently single-threaded — the protocol is
    request-response over a single channel. All TS engines serialize through
    the same transport Mutex. The `claims_language_cache` mutex is separate
    and uncontended in the common case.
- [ ] Write test with a mock engine (echo engine — see Plan 1c Phase 3).
    A stub Deno harness is sufficient for smoke-testing the Rust side in
    isolation; the full harness is Plan 1b.
- [ ] Write test for the state machine: a TsEngine that has been loaded but
    not launched can answer discovery; calling execute triggers launch
    exactly once.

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

The lifecycle is managed by `TsEngineHost` (owned by the `EngineRegistry`
in `StageContext`). Individual `TsEngine` structs hold `Arc<TsEngineHost>`
and their engine name.

### Known: shared subprocess blast radius

When a timeout, crash, malformed-output condition, or user cancel forces a
subprocess kill, **all engines launched in that subprocess lose their
harness-side state** (the `ExecutionEngineInstance` object). They will be
re-launched on next use (within the same render via lazy launch, or in the
next document of a project render after subprocess respawn).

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
   Subprocess sends `Error` response. Propagate as `ExecutionError`. Render fails.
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

The harness bundle (produced by Plan 1b) is embedded in the q2 binary via
`include_str!("../../../../ts-packages/quarto-engine-host-deno/dist/engine-host-deno.js")`
in `ts_process.rs`, gated behind `#[cfg(not(target_arch = "wasm32"))]`.
The path uses four `..`s because `include_str!` resolves relative to the
source file at `crates/quarto-core/src/engine/ts_process.rs`; four levels
up reaches the repo root, where `ts-packages/` lives.

At runtime, the embedded string is written to a temp file and executed
with `deno run --allow-all <tempfile>`. The bundle is expected to be
200–500 KB depending on `@quarto/api/jupyter` complexity (see Plan 1b's
"Bundle size note" for details and possible future mitigations such as a
cargo feature gate).

## Success Criteria

- [ ] Can spawn a Deno subprocess, send/receive JSON messages
- [ ] Two-step lazy lifecycle: `LoadEngine` runs without `LaunchEngine`;
  discovery methods don't trigger launch
- [ ] `TsEngine` implements `ExecutionEngine` (discovery, file conversion,
  execute, partitioned_markdown, intermediate_files) using only q2-native
  types on the trait surface; protocol types stay inside `ts_engine.rs`
- [ ] Built-in engines (knitr, jupyter) implement `claims_language` and
  `claims_file`; default `partitioned_markdown` works for QMD content via
  `partition_via_ast`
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
    has_partitioned_markdown: bool,  // engine implements partitionedMarkdown()
    // Note: target() is harness-internal — the harness detects it by
    // checking the loaded engine module directly, no flag needed.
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
// Uses categorized HashMaps rather than per-field structs. q2 extracts
// the merged ConfigValue (q2's `Format`) into sections using Quarto 1's
// key lists (kExecuteDefaultsKeys, kRenderDefaultsKeys, kPandocDefaultsKeys)
// inside `TsEngine`. This matches Quarto 1's nested `Format` shape so the
// harness mapping is trivial, doesn't require per-field extraction in Rust,
// and automatically forwards any config key — if a future engine reads an
// obscure field like `execute.plotly-connected`, it just works.
struct TsFormatInfo {
    identifier: TsFormatIdentifier,
    execute: HashMap<String, TsMetadataValue>,   // execute.* keys
    render: HashMap<String, TsMetadataValue>,    // render.* keys
    pandoc: HashMap<String, TsMetadataValue>,    // pandoc.* keys
    metadata: HashMap<String, TsMetadataValue>,  // everything else
}

struct TsFormatIdentifier {
    base_format: String,
    target_format: String,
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
// Flattening is done on the Rust side for Rust→Deno:
// - SourceInfo::Original → resolve FileId to path via SourceContext
// - SourceInfo::Substring → walk parent chain to Original
// - SourceInfo::FilterProvenance → emit with empty file string (sentinel)
// - SourceInfo::Concat (nested) → flatten recursively
//
// On the Deno side for Deno→Rust (markdownForFile):
// - Walk the MappedString output, call .map() to find contiguous ranges
//   mapping to the same file with sequential offsets, emit entries
//
// The `file` field is a path string (not numeric ID) — IDs are resolved
// on the Rust side since the Deno process doesn't have SourceContext.
struct TsSourceMapEntry {
    start: usize,          // byte offset in serialized QMD
    length: usize,         // byte length of this piece
    file: String,          // original source file path (empty = unmappable)
    file_offset: usize,    // byte offset in the original file
}

// === Partitioned markdown ===

// Returned from partitionedMarkdown() — file split into parts.
// q2-side `TsEngine` translates this to the q2-native `PartitionedMarkdown`
// (in `crates/quarto-core/src/engine/partitioned.rs`):
//   yaml:           HashMap<String, TsMetadataValue>  →  ConfigValue
//   heading_attr:   TsPandocAttr                      →  Attr
struct TsPartitionedMarkdown {
    yaml: Option<HashMap<String, TsMetadataValue>>,
    heading_text: Option<String>,
    heading_attr: Option<TsPandocAttr>,
    contains_refs: bool,
    markdown: String,
    src_markdown_no_yaml: String,
}

// === Execute options (Rust → Deno) ===

struct TsExecuteOptions {
    input: String,                    // QMD text (serialized from AST)
    source_path: String,             // original file path
    metadata: HashMap<String, TsMetadataValue>,  // pre-extracted from AST by q2
    format: TsFormatInfo,
    temp_dir: String,
    cwd: String,
    project_dir: Option<String>,
    lib_dir: String,                  // q2 always provides this (project's
                                      //   `*_files/` convention); harness
                                      //   passes it to engine.dependencies()
                                      //   for widget materialization.
    quiet: bool,
    handled_languages: Vec<String>,  // from HANDLED_LANGUAGES constant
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

`TsFormatInfo` uses categorized `HashMap<String, TsMetadataValue>` sections
(execute, render, pandoc, metadata) rather than per-field structs. This matches
Quarto 1's nested `Format` shape, automatically forwards any config key, and
avoids maintaining a Rust struct with 100+ optional fields. q2 extracts keys
from the merged `ConfigValue` metadata into the correct section using Quarto 1's
key classification lists. The `TsMetadataValue` enum covers all JSON value
types so nothing is lost, but it's still a proper Rust type rather than raw
`serde_json::Value`.

**Type mapping at the boundary** (all done in `TsEngine`):
- `TsPandocIncludes` ↔ q2's `PandocIncludes` (field rename)
- `TsMetadataValue` ↔ `ConfigValue`
- `TsFormatInfo` ← q2's `Format`
- `TsPandocAttr` ↔ `quarto_pandoc_types::Attr` (Vec→LinkedHashMap)
- `TsHtmlDependency` ↔ q2's `HtmlDependency` (Vec<String>→Vec<PathBuf>)
- `TsPartitionedMarkdown` → q2's `PartitionedMarkdown`
- `TsSourceMapEntry[]` ↔ `SourceInfo::Concat`

**Q1 lifecycle types intentionally NOT included:** `TsExecutionTarget`,
`TsRenderOptions`, `TsRenderResultFile`, `TsPostProcessOptions`,
`TsDependenciesOptions`, `TsDependenciesResult`, `TsPandocFlags`,
`TsWidgetDependency`, `TsWidgetScript`, `TsFormatPandoc`. Their corresponding
Q1 lifecycle methods (`filterFormat`, `executeTargetSkipped`, `postprocess`,
`canKeepSource`, `postRender`) and the deferred `dependencies` flow are
either harness-internal (dependencies — collapsed into Execute) or have no
q2 caller and are deferred. When q2 grows callers, the missing types will
appear here — alongside their q2-native counterparts on the trait.
