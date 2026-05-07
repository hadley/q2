# Plan 1a (engine): TsEngine and ExecutionEngine trait extensions

**Grand plan:** [2026-04-16-ts-engine-extensions-subprocess.md](2026-04-16-ts-engine-extensions-subprocess.md)
**Companion plans:** [plan1a-protocol](2026-04-16-plan1a-protocol.md) (data types), [plan1a-host](2026-04-16-plan1a-host.md) (subprocess + transport)
**Depends on:** plan1a-protocol (uses Ts* types), plan1a-host (uses `TsEngineHost` API)
**Blocks:** Plan 1c (constructs `TsEngine`, calls trait methods)
**Estimated sessions:** 1

## Overview

Extend the `ExecutionEngine` trait with discovery and file-conversion
methods, relocate `HtmlDependency` for q2-native consumers, and create
the `TsEngine` struct that bridges the trait to the protocol +
subprocess. Includes the two-step lazy lifecycle, hint-based pre-filter,
alias map, race-free init via harness idempotency, and the
`MockTransport`-driven test suite.

## Work Items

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
  (`TsMappedStringWithMap.file_name`) is collapsed into `SourceInfo` — q2-native
  callers don't need a separate filename string when SourceInfo already
  carries provenance.

  **Not on Rust trait** (harness-internal for TS engines):
  - `target()` — q2 constructs execution target data from its AST. TS
    engines may implement it for Quarto 1 API compat (transient notebooks,
    kernelspec). The harness builds the `ExecutionTarget` from
    `TsExecuteOptions` fields when the engine doesn't implement it.
  - `dependencies()` — Q1's deferred-deps resolution flow. The harness
    folds this into `execute` (see plan1a-protocol Phase 1 protocol notes); q2 receives a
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

  **The two channels are disjoint** (see plan1a-protocol's "Two disjoint dep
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
      host: Arc<TsEngineHost>,          // Shared subprocess (from EngineRegistry).
                                        // Bundle is embedded in the q2 binary
                                        // via include_str! (plan1a-host's
                                        // "Bundle embedding" design note);
                                        // TsEngine doesn't carry a bundle path.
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
      // from the path so it isn't part of the key. Lifetime is one
      // project render (q2's pipeline is stateless across renders).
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
  Shutdown is on `TsEngineHost`, not per-engine, and is **explicit** —
  matching q2's existing convention (e.g., `JupyterDaemon::shutdown_all`
  at `crates/quarto-core/src/engine/jupyter/daemon.rs:272-279` is an
  explicit method, not a `Drop`). The orchestrator calls
  `registry.shutdown_all()` at end-of-render (Plan 1c owns this site)
  before `ProjectContext` drops. `registry.shutdown_all()` iterates the
  unique `Arc<TsEngineHost>` clones held by `TsEngine` instances and
  calls `host.shutdown()?` on each; errors are surfaced through the
  caller's `Result`. As a backstop against panic/unexpected drop, the
  child process spawned by `StdioTransport` is configured with
  `kill_on_drop(true)` so a forgotten explicit shutdown still reaps
  the subprocess.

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
  - `is_available()` → check Deno in PATH (no subprocess call). The
    bundle is embedded via `include_str!` and always present at runtime
    — no file-existence check needed.
  - `can_freeze()` → if launched, `self.instance.get().can_freeze`; if not,
    conservative `false` (no subprocess call to find out)
  - `execute(input, ctx)` → `ensure_launched`, build `TsExecuteOptions` from
    `ctx`. Translation: `doc.ast.meta` (`ConfigValue`) → flat
    `HashMap<String, TsMetadataValue>` per "ConfigValue → TsMetadataValue"
    in plan1a-protocol's appendix; q2's `Format` → `TsFormatIdentifier` (the four identifier
    fields the protocol forwards; q2's other `Format` fields stay on
    the q2 side); both packed into a single `TsFormatInfo`. `SourceInfo` →
    `Vec<TsSourceMapEntry>` per the source-map flattening rules in plan1a-protocol's appendix.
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
    invariant since q2 reads inputs once at pipeline entry. q2's
    render pipeline is currently stateless across renders (each
    render builds a fresh `ProjectContext`), so cross-render cache
    staleness is not a concern; if a future architecture reuses
    `ProjectContext` across renders (e.g., a long-running preview
    server), that plan revisits cache invalidation. Engine-content-aware
    caching across renders is otherwise out of scope.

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

  **`EngineRegistry` struct definition.** plan1a-engine owns the
  registry's struct shape because plan1a-engine is what mutates the
  fields (alias insertion under `LoadEngine`, diagnostic pushes during
  hint validation). Plan 1c constructs an instance with
  `EngineRegistry::new()` and populates it; this is the canonical
  definition.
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
  Per plan1a-host's "Error categories" item 4, discovery errors are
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

## Success Criteria

- [ ] `MockTransport`-based round-trip works: `TsEngineHost::with_transport`
  test constructor lets unit tests exercise `LoadEngine`/`LaunchEngine`/
  discovery/execute/intermediateFiles without spawning Deno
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
  (the channels are disjoint per plan1a-protocol's "Two disjoint dep channels")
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
- [ ] All existing tests pass (no regressions)
- [ ] (Protocol message types are plan1a-protocol's success criterion;
  subprocess plumbing is plan1a-host's; harness dispatching, idempotency,
  and bundle-build are Plan 1b's.)
