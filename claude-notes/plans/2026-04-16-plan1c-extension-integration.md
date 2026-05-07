# Plan 1c: Extension Integration & End-to-End

**Grand plan:** [2026-04-16-ts-engine-extensions-subprocess.md](2026-04-16-ts-engine-extensions-subprocess.md)
**Depends on:** plan1a-protocol, plan1a-host, plan1a-engine (Rust core: protocol, subprocess, trait, `TsEngine`)
and Plan 1b (Deno harness: `@quarto/engine-host-deno`). Phases 1-2 of this
plan could technically start from the plan1a sub-plans alone (no subprocesses spawned),
but Phase 3 (echo engine E2E test) requires both.
**Blocks:** Plan 4 (Julia Validation)
**Estimated sessions:** 1-2

## Overview

Wire the TS engine infrastructure from Plans 1a and 1b into the extension
system and detection pipeline. Parse engine contributions from
`_extension.yml`, build TS extensions with `deno bundle`, migrate the
`EngineRegistry` into `StageContext`, rewrite engine detection with the
4-phase algorithm, and validate end-to-end with an echo engine integration
test.

## Phase order

Phase 1 → Phase 2 → Phase 3

## Work Items

### Phase 1: Extension discovery and build

Parse `_extension.yml` for engine contributions, build TS extensions into bundled JS, and register `TsEngine` instances.

Following Quarto 1's approach: engine extensions are **built** (bundled from TS to a single JS file) before execution. At runtime, q2 loads the bundled `.js` file — no import map or TS transpilation needed at execution time.

**Build model: explicit, never auto.** Engine extension `.js` bundles are
produced by the author running `quarto build-ts-extension` and committed to
the repo. q2 never runs `deno bundle` during render. Missing bundles fail
loudly, pointing the user to the build command. Aligns with Quarto 1.

- [ ] Add `engines` field to the `Contributes` struct in `crates/quarto-core/src/extension/types.rs`:
  ```rust
  /// Engine contributions: paths to TS engine modules or engine name
  /// strings for reordering.
  pub engines: Vec<EngineContribution>,
  ```
  And define:
  ```rust
  /// An engine contributed by an extension.
  #[derive(Debug, Clone)]
  pub enum EngineContribution {
      /// An external engine module (pre-built .js bundle).
      /// Absolute path (resolved during read_extension).
      External {
          path: PathBuf,
          /// Static hint: the engine's runtime name (e.g., "julia").
          /// `None`: not declared — q2 must `LoadEngine` to learn the
          /// name; the engine is registered under its extension id as a
          /// placeholder, and a `runtime_name → extension_id` alias map
          /// is populated on first load. Emit a warning suggesting the
          /// author add this field.
          /// `Some(name)`: declared up front; q2 registers the engine
          /// under `name` immediately (no subprocess load needed for
          /// registration or YAML lookup). At first `LoadEngine`, q2
          /// asserts `LoadEngineResult.name == name`; mismatch is a
          /// hard error pointing at the YAML.
          name: Option<String>,
          /// Static hints: languages this engine might claim (e.g., ["julia"]).
          /// `None`: not declared in _extension.yml — fall back to dynamic
          /// claim, with a warning suggesting the author add hints.
          /// `Some(empty)`: explicitly "claims no languages" — silent, no
          /// dynamic call.
          /// `Some(non-empty)`: pre-filter; only consult engine dynamically
          /// if a candidate language is in the list.
          languages: Option<Vec<String>>,
          /// Static hints: file extensions this engine might claim (e.g., [".jl"]).
          /// Same three-state semantics as `languages`.
          file_extensions: Option<Vec<String>>,
      },
      /// A bare engine name string — reordering hint that moves a
      /// previously registered engine to higher priority.
      Reorder { name: String },
  }
  ```
  This extends Quarto 1's schema: `contributes.engines` accepts both
  objects with a `path` property (creating new engines) and bare strings
  (reordering hints). The `name`, `languages`, and `file-extensions`
  fields are q2 additions — optional static hints with identical
  declarative-then-verify shape:
  - `name` lets q2 register the engine and answer YAML `engine: foo` /
    top-level-key detection without spawning the Deno subprocess at all.
  - `languages` / `file-extensions` let q2 skip dispatching to the
    subprocess for `claimsLanguage` / `claimsFile` queries when the
    input is clearly irrelevant.

  **Q1 schema compatibility:** Q1's `external-engine` schema definition
  is `closed: true` (single property `path`). A `_extension.yml` that
  declares any of `name` / `languages` / `file-extensions` will fail
  Q1's validator. Document this explicitly: q2 engine extensions are
  q2-targeted; the file is not portable backward to Q1.

- [ ] Add `engines` parsing in `parse_contributes()` in `crates/quarto-core/src/extension/read.rs`:
  - Handle array of strings (reordering hints → `EngineContribution::Reorder`)
    and objects with `path` key (resolve to absolute paths relative to ext_dir
    → `EngineContribution::External`).
  - For object entries, parse the optional `name: String` field into
    `Option<String>`. Distinguish field-absent from field-present-with-empty-list
    when reading `languages` and `file-extensions`. Map to `Option<Vec<String>>`:
    `None` if the YAML key was absent; `Some(vec![])` if present as `[]`;
    `Some(...)` if present and non-empty.
  - **Validate `path` ends in `.js` (lowercase).** Reject `.JS`, `.mjs`,
    `.ts`, etc. with the same actionable error: `Engine extension
    '{name}' has 'path: {path}'; only pre-built lowercase '.js' bundles
    are loadable. Run 'quarto build-ts-extension' to produce
    {expected_js_path} and update _extension.yml.` The runtime subprocess
    uses `deno run --allow-all <engine-host.js>` with no import map; a
    raw `.ts` (or `.mjs`/etc.) path would fail to resolve `@quarto/api`,
    `@quarto/types`, and other engine-extension imports.
  - **Emit a warning per `External` entry that has missing hints.** If
    any of `name`, `languages`, or `file_extensions` are `None`, emit a
    single `DiagnosticMessage::warning` per extension naming exactly
    which fields are missing, the extension's path, and a snippet
    showing what to add to `_extension.yml`. Suggest `[]` to silence the
    `languages` / `file-extensions` parts of the warning if the engine
    genuinely claims none. The warning fires at extension-discovery time
    (once per render). Reorder entries don't trigger the warning.
  - Include `engines` in the "at least one sub-field" validation check.
  - This supersedes Phase 8 of the extensions grand plan
    (`claude-notes/plans/2026-03-16-extensions-grand-plan.md`); the
    grand plan's Phase 8 stub should be marked as superseded in a
    follow-up edit.

- [ ] Define extension YAML schema for engines, extending Quarto 1's schema:
  ```yaml
  contributes:
    engines:
      - path: julia-engine.js     # required: path to bundled JS (must end in lowercase .js)
        name: julia               # optional: engine's runtime name
        languages: ["julia"]      # optional: languages this engine might claim
        file-extensions: [".jl"]  # optional: file extensions this engine might claim
      - jupyter                   # string form: reordering hint
  ```
  **Quarto 1 reference:** The extension schema (in
  `src/resources/schema/extension.yml`) defines engines as an array of
  either strings (engine names for reordering) or objects. Q1's
  `external-engine` definition (`src/resources/schema/definitions.yml`)
  is `closed: true` with a single `path` property. Both forms are
  allowed in both `_extension.yml` and `_quarto.yml` (identical schema).

  **q2 extensions to the schema:** `name`, `languages`, and
  `file-extensions` are new fields q2 adds alongside `path`. They are
  declarative hints that let q2 skip the Deno subprocess when an
  extension is clearly irrelevant or its name is already known:
  - `name` lets q2 register the engine and resolve YAML lookups
    (`engine: julia`, top-level `julia:` keys) without `LoadEngine`.
    When provided, q2 verifies it matches `LoadEngineResult.name` at
    first load — mismatch is a hard error.
  - `languages` / `file-extensions` are conservative supersets — they
    list what the engine *might* claim. The dynamic
    `claimsLanguage`/`claimsFile` functions in the TS engine are the
    precise check. `[]` is a valid declaration of "claims none."

  **Authors who omit any hint get a warning** at extension-discovery
  time pointing them to the YAML changes that would silence it.

  The Julia engine's `_extension.yml` uses `- path: julia-engine.js`
  pointing to the pre-built bundle. With `name: julia` declared, q2
  registers it under that name immediately. Without `name`, q2 falls
  back to a lazy `runtime_name → extension_id` alias map populated on
  first load (see Phase 2 below).

  In q2, `path` **must** point to a pre-built `.js` bundle (lowercase
  extension). q2 validates this at extension parse time and rejects
  `.ts`, `.mjs`, `.JS`, etc. with an actionable error.

  **Backward compatibility note:** Because Q1's `external-engine`
  schema is `closed: true`, a `_extension.yml` declaring any q2-only
  field will fail Q1's validator. q2 engine extensions are q2-targeted
  and not portable backward.

- [ ] Provide build assets:
  - Import map (`resources/extension-build/import-map.json`) that resolves:
    - `@quarto/types` → q2's type definitions (`.d.ts`, erased during bundling)
    - `@quarto/api` and its subpaths (`@quarto/api/text`,
      `@quarto/api/markdown`, `@quarto/api/jupyter`, etc.) → the
      `ts-packages/quarto-api/` source tree. **Note:** unlike
      `@quarto/types`, `@quarto/api` is real code that gets *inlined*
      into the user's bundle by `deno bundle`; the user's compiled
      `julia-engine.js` therefore freezes a copy of `@quarto/api` at
      build time. Implications for API stability are documented under
      "Distribution scope" above.
    - `"path"` → `jsr:@std/path`
    - `"fs/exists"` → `jsr:@std/fs/exists`
    - `"encoding/base64"` → `jsr:@std/encoding/base64`
  - Deno config (`resources/extension-build/deno.json`) pointing to the import map.
  - In dev (running from a q2 clone), all the above resolve via relative
    paths from the workspace root. In a future binary-install world,
    these assets need to be embedded and extracted before invoking
    `deno bundle` — see "Distribution scope" above.

- [ ] Implement a `quarto build-ts-extension` subcommand. CLI subcommands are
  defined using `clap` in `crates/quarto/src/main.rs` — add a new variant to
  the `Commands` enum, create a handler module in `crates/quarto/src/commands/`,
  and add the match arm in `main()`. Behavior:
  - Optional path argument; defaults to cwd-detected `_extension.yml`.
  - Reads the TS entry by convention (e.g., `src/<name>.ts` adjacent to
    `_extension.yml`).
  - Runs `deno bundle --config=resources/extension-build/deno.json <entry.ts>`,
    writing the output to the location referenced by `path` in `_extension.yml`.
  - This mirrors Quarto 1's `quarto call build-ts-extension`.
  - Extension authors run this after editing TS source. q2 never runs it
    during render.

  **Distribution scope (dev-only for now).** q2 has no packaged
  distribution today, so `quarto build-ts-extension` only works when
  invoked from a clone of the q2 repo (where `@quarto/api`,
  `@quarto/types`, and the bundled deno.json/import-map all resolve
  via relative paths in the source tree). The proper user-facing
  distribution story — embedding `@quarto/api` TS sources and
  `@quarto/types` `.d.ts` as a resource bundle, extracting on demand,
  generating an import map that points at the extracted location — is
  deferred to whatever plan handles q2 packaging/release. The
  subcommand is checked in now so the dev workflow exists, with the
  understanding that the binary-install path needs follow-up.

- [ ] Scan `_extensions/` for engine contributions during project initialization.
  **Quarto 1 reference:** `resolveEngineExtensions()` in `src/project/project-context.ts` discovers extensions with `contributes.engines`, merges them into `projectConfig.engines`. Then `resolveEngines()` in `src/execute/engine.ts` imports and registers them.

- [ ] For each discovered engine:
  1. Check if the bundled `.js` referenced by `path` exists.
  2. If not, fail extension load with: `Engine extension '{name}' has no
     bundled .js file at {expected_path}. Run 'quarto build-ts-extension' in
     {ext_dir} to build it.` No auto-building.
  3. Create a `TsEngine` instance pointing to the bundled `.js`, with the
     parsed `name_hint` / `language_hints` / `file_extension_hints`
     (all `Option<...>`).
  4. **Determine the registry key.** If `name_hint` is `Some(name)`,
     register the `TsEngine` under that name immediately — no subprocess
     spawn. If `name_hint` is `None`, register under the extension id
     (e.g., the extension directory name like `julia-engine`) as a
     placeholder, and remember the engine in a separate
     `runtime_name → extension_id` alias map on the registry. The alias
     map is empty on registration; it's populated when `LoadEngine` runs
     and resolves the engine's true name.
  5. Register it in the `EngineRegistry`. **On collision** (another
     engine — built-in or extension — already registered under the
     chosen key) emit a hard error naming both contributors. q2 chooses
     a stricter behavior than Q1, which silently replaces external
     engines (Q1's `resolveEngines` uses raw `kEngines.set()` for
     externals while `registerExecutionEngine` throws for built-ins —
     an asymmetry q2 deliberately closes).
- [ ] **Support `_quarto.yml engines:` list for ordering, matching Q1.**
  Following Quarto 1's `resolveEngineExtensions` + `resolveEngines`
  pipeline (project-context.ts:739–795 and engine.ts:213–300):
  1. Extension-contributed engines are appended to
     `projectConfig.engines` after any `_quarto.yml`-declared entries.
  2. The combined list is walked: object entries (External engines)
     are registered AND their names pushed into the user-specified
     order; bare-string entries (Reorder hints) are pushed into the
     user-specified order without registering anything.
  3. **Validate every name in the user-specified order is registered.**
     If a Reorder hint names an engine that's not in the registry,
     error out at config-resolve time with the live registry listed
     (matches Q1 engine.ts:275–283: `'X' was specified in the list of
     engines... but it is not a valid engine. Available engines are
     ...`). No silent skip.
  4. **Final order:** user-specified entries first (deduplicated, in
     listed order), then the remaining built-ins in their registration
     order: `knitr → jupyter → markdown` (matching Q1 engine.ts:49–53).
  5. **Auto-promotion:** because `External` (object-form) engines push
     their name into the user-specified order during registration, an
     installed extension's engine ends up at position 0 by default,
     ahead of built-ins. This is intentional and matches Q1 — it's
     what makes `claimsLanguage` competitive without explicit user
     intervention. The static-hints mechanism (`languages`,
     `file-extensions`) keeps installed-but-unused engines silent
     during detection.
  6. **Duplicate hints in the order list** (same name listed twice)
     are silently idempotent (Map dedup, matches Q1).
  7. This ordering affects Phase 3 (language scanning) tie-breaking:
     when two engines return the same priority score for a language,
     the one earlier in the order wins.
- [ ] Update engine detection to recognize extension-provided engine
  names. With `name` declared in `_extension.yml`, the registry already
  has the engine keyed by name — top-level YAML key scanning
  (`registry.engine_names()`) and `engine: foo` lookups both succeed
  with zero subprocess load. Without `name`, the alias map needs to
  be populated first (see Phase 2 below).
- [ ] Support `engine: julia` in document YAML triggering the extension
  engine. Lookup probes the direct map first, then the alias map. On
  miss across both, lazy-load all hint-less unloaded TS engines to
  populate the alias map, then retry. The missing-`name` warning
  steers authors away from this slow path.
- [ ] Write test: fixture extension directory → build → engine registered and detectable
- [ ] Write test: `_quarto.yml` `engines:` list controls ordering
- [ ] Write test: `_quarto.yml engines: [foo]` where `foo` is unknown →
  hard error at config-resolve time, listing available engines (matches Q1)
- [ ] Write test: two extensions both declare `name: julia` → collision
  error at registration with both contributors named
- [ ] Write test: extension declares `name: julia`, registers cleanly,
  YAML `engine: julia` resolves with no subprocess spawn
- [ ] Write test: extension omits `name`, YAML `engine: <runtime-name>`
  triggers lazy `LoadEngine` and resolves via the alias map
- [ ] Write test: extension declares `name: julia`, `LoadEngine` returns
  `name: "jupyter"` → hard error pointing at the YAML mismatch
- [ ] Write test: extension with `path: src/engine.ts` → parse fails
  with actionable error pointing to `quarto build-ts-extension`
- [ ] Write test: extension with `path: bundle.JS` (uppercase) or
  `path: bundle.mjs` → parse fails with the same actionable error
- [ ] Write test: extension with missing `.js` bundle → registration fails
  with actionable error
- [ ] Write tests for the missing-hints warning across the field
  matrix: each of `name`, `languages`, `file-extensions` independently
  missing or present; mixed combinations. Verify `Some(vec![])` for
  `languages`/`file-extensions` is silent (a valid declaration of
  "claims none").

### Phase 2: Engine detection rewrite + registry migration

Rewrite engine detection to use the 4-phase algorithm, move the `EngineRegistry`
from `EngineExecutionStage` into `StageContext`, and restructure the pipeline
entry point so that `claimsFile` (Phase 1) runs before `ParseDocument`.

**Current state:** `detection.rs` only checks YAML metadata (explicit `engine:` key
and engine-name top-level keys). No language-based detection exists — the file has a
"Future Enhancements" comment. The `EngineRegistry` is created inside
`EngineExecutionStage::new()` with only built-in engines, and
`EngineExecutionStage.run()` takes `&self` so can't mutate the registry.

**Quarto 1 reference:** `fileExecutionEngine()` in `src/execute/engine.ts` (lines
302-351) and `markdownExecutionEngine()` (lines 146-211) implement the 4-phase algorithm.

**Modernization:** In Quarto 1, Jupyter explicitly claimed "julia" via `claimsLanguage`,
creating a priority conflict with the Julia engine extension (both returned `true` =
priority 1, winner depended on registration order). In q2, Jupyter does NOT claim
"julia" — that's the Julia extension's job. Everything else matches Quarto 1: Jupyter
claims no languages via Phase 3 (Python and other languages reach Jupyter via the
Phase 4 fallback, same as Quarto 1), and Phase 4 is preserved because Jupyter is a
universal kernel executor.

**Pre-parse engine detection:** Phase 1 (`claimsFile`) must run BEFORE
`ParseDocument`, because if an engine claims a non-QMD file (e.g., `.jl`
percent script), the engine must convert it to QMD before pampa can parse it.
The flow is:

```
Input file
  │
  ├─ claimsFile: engine claims it (non-QMD) ─→ markdownForFile ─→ QMD text
  │                                                                   │
  └─ claimsFile: no engine claims it ─────────────────────────────────┤
                                                                      ▼
                                                              ParseDocument
                                                                      │
                                                              (rest of pipeline)
```

For QMD files, no engine claims via `claimsFile` (`.qmd` is not a
percent/spin format), so parsing proceeds directly. Engine detection
continues later via Phases 2-4 (YAML, language scan, fallback) which
operate on the parsed AST.

For non-QMD files (`.jl`, `.py`, `.r`, `.ipynb`), an engine claims the
file, provides QMD text via `markdownForFile`, and that text enters the
pipeline. For TS engines, this requires the Deno subprocess to be running
— it's lazily spawned on first `claimsFile` query.

- [ ] **Move `EngineRegistry` and `Arc<TsEngineHost>` to `ProjectContext`.**
  Currently `EngineExecutionStage` owns the registry (created with built-ins
  only in `new()`). Project rendering (post-merge with `main`) puts every
  per-file render through its own `StageContext`, so the registry — and the
  shared subprocess host inside it — must live above `StageContext` to be
  shared across passes and across files.

  Build them once at `ProjectContext` construction time. Extension discovery
  is already a `ProjectContext` concern (`ctx.extensions`), so registry
  construction is the natural pairing for that data.

  Construction sequence (executed by `ProjectContext::new` or its caller,
  after extensions are discovered and `BinaryDependencies::discover()`
  has run):

  1. **Build the static `EngineHostContext`** from project sources:
     `project_dir`, `is_single_file`, `resource_dir`, `runtime_dir`
     (via `quarto_util::quarto_runtime_dir()` — plan1a-host),
     `pandoc_path: Option<String>` (from `BinaryDependencies.pandoc`,
     stringified if `Some`), `is_interactive_session`, `running_in_ci`,
     `quarto_version` (`env!("CARGO_PKG_VERSION")`).
  2. Construct `Arc::new(TsEngineHost::new(host_context))` once,
     stashing the context. The subprocess is **not** spawned here —
     `TsEngineHost::new` is cheap; first `ensure_started()` (triggered
     by the first protocol round-trip) is what actually launches Deno.
  3. Start with `EngineRegistry::new()` (built-in engines: knitr,
     jupyter, markdown — registered in that order to match Q1's
     tie-break order in engine.ts:49–53). The struct has three
     mutex-protected fields beyond the immutable `engines` map:
     ```rust
     pub struct EngineRegistry {
         engines:     HashMap<String, Arc<dyn ExecutionEngine>>,  // immutable post-construction
         aliases:     Mutex<HashMap<String, ExtensionId>>,        // runtime_name → extension_id
         diagnostics: Mutex<Vec<DiagnosticMessage>>,              // hint-validation, name-collision warnings
     }
     ```
     `aliases` and `diagnostics` are empty at construction; both are
     mutated under their own `lock()` (no cross-locking with each other
     or with `TsEngineHost`'s transport). See plan1a-engine for the
     transactional check-and-insert pattern on `aliases` and the
     `DiagnosticMessage::warning` push pattern on `diagnostics`.
  4. Scan project extensions (`ctx.extensions`) for engine contributions
     (`contributes.engines`).
  5. For each `EngineContribution::External`, create a `TsEngine`
     instance — clone the `Arc<TsEngineHost>` into it, copy the
     `name` / `language_hints` / `file_extension_hints`. Register it
     in the registry under either `name_hint` (if declared) or the
     extension id (if not). On collision, hard error.
  6. For each `EngineContribution::Reorder { name }`, add the name to
     the user-specified ordering list (does not register anything).
  7. Apply Q1-faithful ordering (see the dedicated step further below).
  8. Validate every name in the user-specified order is registered;
     hard error if not.
  9. Store the result on `ProjectContext` as
     `pub registry: Arc<EngineRegistry>`. (The `Arc` wraps the
     registry so that per-file `StageContext` clones are cheap and
     share the same registry instance.) The `Arc<TsEngineHost>` lives
     inside the registry's `TsEngine` instances; the `EngineRegistry`
     value itself is the shared root.
  10. **Drain `registry.diagnostics`** and emit directly to the
      user-facing diagnostic sink. q2's per-document
      `StageContext.diagnostics` aggregator (`stage/context.rs:84`)
      collects execution-time diagnostics and forwards them via
      `RenderOutput.diagnostics`; init-time diagnostics from registry
      construction don't pass through that aggregator because they're
      project-scoped, not per-document. The orchestrator emits them
      directly — same destination as `RenderOutput.diagnostics` but a
      separate channel into the same sink. (Future plan: if a
      cross-document project-render output type emerges, init-time
      diagnostics could be folded in there. Out of scope.)

  **Per-file threading.** `StageContext` gains
  `pub registry: Arc<EngineRegistry>` and is populated when the
  per-file `RenderContext` builds its `StageContext` (see
  `crates/quarto-core/src/pipeline.rs::run_pipeline`, which already
  follows this pattern for `project_index` and `resource_resolver`).
  `EngineExecutionStage` becomes stateless — its `run()` reads
  `ctx.registry`. Remove the `registry` field from
  `EngineExecutionStage`; the `with_registry()` test constructor is
  replaced by tests that build a `ProjectContext` with a custom
  registry and let it flow into `StageContext` naturally.

  **Why `ProjectContext`, not `ProjectPipeline`.** `ProjectContext`
  is the carrier already shared across single-doc and project
  renders; placing the registry there keeps the `Arc<TsEngineHost>`
  reachable for both flows without `ProjectPipeline` having to be
  the only constructor. Single-doc renders go through
  `DefaultProjectType` and pick up the registry the same way.

- [ ] **Wire orchestrator-driven shutdown of the engine subsystem.**
  q2's convention is **explicit shutdown methods, not Drop** (see
  `JupyterDaemon::shutdown_all` at
  `crates/quarto-core/src/engine/jupyter/daemon.rs:272-279`;
  `ProjectContext` does not have a `Drop` impl today). The
  orchestrator (the same code path that drops `ProjectContext` at
  end-of-render) explicitly calls `registry.shutdown_all()` before
  letting the context drop. `registry.shutdown_all()` iterates the
  unique `Arc<TsEngineHost>` clones held by `TsEngine` instances and
  calls `host.shutdown()` on each. `host.shutdown()` is idempotent;
  calling it on a never-spawned host is a no-op. Errors are propagated
  via `Result` to the caller (which can log at WARN and continue with
  teardown — failure to shut down cleanly is not fatal because
  `kill_on_drop(true)` on the child process reaps the subprocess
  unconditionally). The subprocess's stderr-reader thread terminates
  on EOF as part of process exit.

- [ ] **`StageContext` plumbing for `BinaryDependencies`.** The
  `EngineHostContext` built in step 1 of registry construction reads
  `BinaryDependencies.pandoc` for `pandoc_path`. Today
  `BinaryDependencies` is constructed in
  `crates/quarto-core/src/render.rs:53-60` per render and is not on any
  shared context. Move (or alias) it onto `ProjectContext` alongside
  `registry`, so both registry construction (step 1) and any future
  stage that needs binary discovery (sass, esbuild, typst) can read
  from one source. Single-doc renders constructing
  `DefaultProjectType` follow the same pattern.

- [ ] **Add `claimed_engine_name: Option<String>` to `StageContext`.**
  Set by the pre-parse stage (below) when an engine claims a file via `claimsFile`.
  Read by `EngineExecutionStage` — if set, look up by name in registry, skip
  Phases 2-4 detection.

- [ ] **Extend `LoadedSource` with conversion provenance.** Add an
  `Option<ConversionProvenance>` field carrying the bytes of the
  original (pre-conversion) file plus a `SourceInfo` mapping ranges
  in the converted QMD bytes back to ranges in the original. Defined
  alongside `LoadedSource` in `crates/quarto-core/src/stage/data.rs`:
  ```rust
  pub struct LoadedSource {
      pub path: PathBuf,            // user's input path (e.g. foo.jl) — never rewritten
      pub content: Vec<u8>,         // QMD bytes after conversion; raw bytes otherwise
      pub source_type: SourceType,  // Qmd after conversion
      pub conversion: Option<ConversionProvenance>,
  }

  pub struct ConversionProvenance {
      /// Bytes of the original file before conversion. Carried so that
      /// ParseDocumentStage can register it in the source_context for
      /// ariadne snippets pointing at the user's actual source.
      pub original_content: Vec<u8>,
      /// SourceInfo mapping byte ranges in the converted `content`
      /// back to byte ranges in `original_content`. May be
      /// `SourceInfo::default()` for engines that don't compute
      /// provenance — the wiring still works; downstream remap
      /// degrades gracefully (positions land at "origin unknown").
      pub source_info: SourceInfo,
  }
  ```
  This is the carrier from `EngineClaimsFileStage` to
  `ParseDocumentStage`. q2 wires the data through unconditionally
  even though most engines today (matching Q1) return
  `SourceInfo::default()` — see "Conversion provenance" in Design
  Notes.

- [ ] **Create `EngineClaimsFileStage`** — a new `LoadedSource → LoadedSource` pipeline
  stage inserted before `ParseDocumentStage` in `build_html_pipeline_stages()`.
  This stage:
  1. Gets the file extension from `LoadedSource.path`. **Normalize
     the path** to absolute + lexically normalized (no symlink
     resolution) before any engine call — matches plan1a-protocol's "Path
     conventions on the wire" appendix. For TS engines this is
     redundant (TsEngine re-normalizes at the protocol boundary), but
     for built-in engines that grow `claims_file` overrides later
     (Plan 1c "Future Work" section), and for any path-equality
     comparisons in `claims_file_cache`, normalization here keeps the
     stage's behavior consistent regardless of how the path entered
     the pipeline.
  2. For each engine in `ctx.registry` (in order), calls `claims_file(file, ext)`.
     For TS engines, the static-hint pre-filter in `TsEngine::claims_file`
     short-circuits engines whose hints don't match the extension — no
     subprocess load for those.
  3. If an engine claims the file, calls
     `markdown_for_file(file, &ctx.runtime)` to get
     `(qmd_text, source_info)` (the trait method returns
     `(String, SourceInfo)` natively — no protocol-type stitching at
     this layer).
  4. Builds a `ConversionProvenance` containing the original
     `source.content` bytes plus the returned `source_info`. Replaces
     `source.content` with the QMD bytes, sets
     `source.source_type = Qmd`, sets
     `source.conversion = Some(provenance)`. `source.path` stays as
     the user's input path.
  5. Stores `ctx.claimed_engine_name = Some(engine.name().to_string())`.
  6. If no engine claims the file, passes through unchanged (the common case for `.qmd`).
  For TS engines that survive the static-hint filter, this lazily spawns the
  Deno subprocess + sends `LoadEngine` (then `LaunchEngine` if the engine
  claims) on first need.
  **`.qmd` cost note:** for every TS engine in the registry whose
  `file_extension_hints` is `None` (hint-less), this stage triggers a
  `LoadEngine` + `ClaimsFile` round-trip on every render even when
  the file is `.qmd`. Authors avoid this by declaring
  `file-extensions: []` (or a non-empty list). The missing-hints
  warning at extension-discovery time is what nudges them. Worth
  noting in user-facing extension-author docs once those exist.
  **WASM note:** A future plan will need to include this stage in the WASM pipeline
  (built-in engines may eventually claim `.ipynb` etc. without Deno).

- [ ] **Update `ParseDocumentStage` to consume `LoadedSource.conversion`.**
  When `source.conversion.is_some()`:
  1. Register the **original** content in the source_context under
     `source.path` (so ariadne snippets show the user's actual `.jl`
     bytes for that path). Allocate a real FileId — call it
     `original_id`.
  2. Register the **converted** QMD content under a synthetic key
     (e.g., `format!("{}::converted", source.path.display())`) so
     pampa has a place to keep what it's actually parsing. Allocate
     a FileId for this — call it `qmd_id`.
  3. Pass the synthetic key as the parser filename so AST nodes get
     `SourceInfo::Original(qmd_id, qmd_range)`.
  4. **Remap AST source_info via the conversion source_info.** Walk
     the parsed AST and for each node's source_info, translate
     `qmd_range` through `conversion.source_info` so AST nodes end
     up pointing at ranges in the original file
     (`Original(original_id, original_range)`). When
     `conversion.source_info` is `SourceInfo::default()`, the walker
     leaves nodes pointing at `qmd_id` — no worse than Q1's
     percent-script behavior.
  5. After the walk, Plan 0's downstream chain
     (`serialize_ast_to_qmd` → `ExecutionContext.source_info` →
     engine input) composes through naturally; engines that report
     errors at byte X in the QMD they received resolve all the way
     back to a position in the original file, when the conversion
     source_info is real.

  When `source.conversion.is_none()`, `ParseDocumentStage` runs as it
  does today.

- [ ] **Add a byte-range AST source_info remap utility.** This is the
  composition primitive the previous bullet needs. Either extend
  `quarto_ast_reconcile::remap_file_ids` to take an optional
  byte-range translator, or add a sibling `remap_via_source_info`
  alongside it. The walker visits every block and inline, calls
  `node.source_info()`, runs each `Original(_, range)` through
  `conversion.source_info.map_offset(range.start)` and
  `.map_offset(range.end)`, and rewrites the SourceInfo in place.
  Tests: real-provenance (hand-rolled `SourceInfo::Concat` fixture)
  and `SourceInfo::default()` (graceful — nodes end up pointing to
  the synthetic `qmd_id`, not panic).

- [ ] **Remove the `KNOWN_ENGINES` constant and `is_known_engine()` function**
  from `detection.rs`. Currently hardcoded as
  `["markdown", "knitr", "jupyter"]`. With extension engines, the set
  of known engines is dynamic — it's whatever's in the registry.
  Replace usage with a query against the registry's engine names:
  `registry.engine_names()`. `is_known_engine` had no callers outside
  detection itself; just delete it.

- [ ] Implement 4-phase detection (new function or refactor of `detect_engine()`).
  New signature: `detect_engine(metadata, registry, ast, claimed: Option<&str>) → DetectedEngine`
  (takes the registry, parsed AST, and optional pre-claimed engine name).
  If `claimed` is `Some(name)`, skip all phases and look up directly by name (set by
  `EngineClaimsFileStage` via `ctx.claimed_engine_name`).
  1. **Phase 1 — File extension claims**: for each engine in registry
     order, call `claims_file(file, ext)`. First engine to claim wins.
     **In the scope of Plans 1a/1c, no built-in engine implements
     `claims_file` — the trait machinery is in place but built-ins
     decline.** Built-in `.ipynb` / `.Rmd` / percent-script support is
     deferred (see "Future Work" below). The phase still runs because
     TS engine extensions do claim files (e.g., Julia for `.jl`
     percent scripts in Plan 4). For files that flow through this
     phase via the pre-parse flow, the result is already in `claimed`
     and the phase is a no-op here; the explicit recheck in
     `detect_engine` is defensive and exercised only by callers that
     bypass `EngineClaimsFileStage` (none today).
  2. **Phase 2 — YAML declaration**: Check explicit `engine:` key in frontmatter
     (existing logic). Also check engine-name top-level keys — scan
     `registry.engine_names()` (replacing the deleted `KNOWN_ENGINES`).
     Skip phases 3-4.
     **Note on top-level-key collisions:** with extension engines in
     the registry, a document with a top-level YAML key matching an
     extension's name (e.g., `julia: 1.10`) will now be interpreted
     as engine selection. Same behavior Q1 has via
     `markdownExecutionEngine` (engine.ts:161–169); document this in
     user-facing extension docs.
  3. **Phase 3 — Language scanning**: Extract languages + first classes from code blocks
     using the **parsed AST** (not regex — q2 has pampa for this). For each language,
     call each engine's `claims_language(language, first_class)`. Highest `Option<i32>`
     score wins. Engine iteration order breaks ties (user-specified engines first,
     matching Q1 engine.ts:182–192). The Q1 mapping (`false`→skip,
     `true`→score 1, `number`→score-as-is) maps cleanly onto our
     `Option<i32>` (`None`→skip, `Some(1)`→default true, `Some(N)`→custom).
  4. **Phase 4 — Fallback**: If unclaimed computational languages exist (not handler
     languages like `ojs`), default to Jupyter (it may have a kernel). If no
     computational code blocks at all, default to markdown engine.
- [ ] For language extraction from AST: use pampa's existing parsing to get code block
  languages and their classes, rather than regex. Quarto 1 uses
  `languagesWithClasses()` regex on raw markdown; we should use the parsed
  tree-sitter AST instead.
- [ ] **Cache `claimsFile` results per render**, keyed on canonical path.
  Implementations may inspect file content (e.g., Julia engine reads the
  file to check for percent script `# %%` markers), but file contents
  don't change during a single render, so caching across the project
  scan is safe. See plan1a-engine for the `claims_file_cache` field
  on `TsEngine` and its `ProjectContext`-scoped lifetime. **Cache
  `claimsLanguage` results** per engine per `(language, first_class)` pair.
- [ ] When a document has an explicit `engine: julia` in YAML, skip discovery entirely
  — just look up the engine by name in the registry. This is the common case and
  requires zero subprocess calls.
- [ ] Write test: engine claims "julia" language, document with `{julia}` blocks selects it
- [ ] Write test: explicit `engine: julia` in YAML skips discovery, resolves directly
- [ ] Write test: priority scoring — higher score wins over lower score
- [ ] Write test: unclaimed computational language → falls through to Jupyter (Phase 4 fallback)
- [ ] Write test: no code blocks → falls through to markdown engine
- [ ] Write test: extension engine registered in context, discoverable by name

### Phase 3: Echo engine integration test

End-to-end test with a minimal TypeScript engine that exercises **both**
discovery paths: language claiming (Phase 3 of detection) and file
claiming (the pre-parse flow). Without the file-claiming half, the
`EngineClaimsFileStage` + `markdown_for_file` pipeline gets no E2E
coverage in Plan 1c — Plan 4 (Julia + `.jl`) would be its first
end-to-end exercise.

**Dependency note:** The echo engine imports types from `@quarto/types`. If Plan 2
Phase 2D hasn't defined these yet, create a minimal type stub inline in the echo
engine file (just the interfaces it needs: `ExecutionEngineDiscovery`,
`ExecutionEngineInstance`, `QuartoAPI`). These can be replaced with proper imports later.

- [ ] Create test fixture `tests/fixtures/extensions/echo-engine/`:
  ```
  _extension.yml
  src/echo-engine.ts
  fixtures/lang.qmd       # { echo } code block fixture
  fixtures/file.echo      # whole-file echo fixture
  ```
  `_extension.yml` declares `name: echo`, `languages: ["echo"]`,
  `file-extensions: [".echo"]` so the extension exercises the
  zero-subprocess-on-mismatch fast path as well.
- [ ] `echo-engine.ts` — claims `"echo"` language AND `.echo` files:
  ```typescript
  const echoEngine: ExecutionEngineDiscovery = {
      name: "echo",
      claimsLanguage: (lang) => lang === "echo",
      claimsFile: (_file, ext) => ext === ".echo",
      launch: (ctx) => ({
          name: "echo",
          canFreeze: false,
          // For .echo files: wrap whole file as a single {echo} code block
          // so the resulting QMD then runs through the language path.
          markdownForFile: async (file) => {
              const text = await Deno.readTextFile(file);
              return {
                  value: "```{echo}\n" + text + "\n```\n",
                  fileName: file,
                  sourceMap: [],   // no provenance tracking — matches Q1
              };
          },
          execute: async (opts) => ({
              engine: "echo",
              markdown: opts.target.markdown.value.replace(
                  /```\{echo\}[\s\S]*?```/g,
                  "**ECHO_EXECUTED**"
              ),
              supporting: [],
              filters: [],
          }),
          // ... minimal stubs for other methods
      }),
  };
  export default echoEngine;
  ```
- [ ] Write Rust integration test covering **both fixtures**:
  1. Set up project with echo engine extension.
  2. Render `lang.qmd` (a `.qmd` with `{echo}` blocks). Verify output
     contains `ECHO_EXECUTED`. This exercises:
     registry → 4-phase detection (Phase 3, language claim) → execute.
  3. Render `file.echo` (a non-QMD file claimed by extension). Verify
     output contains `ECHO_EXECUTED`. This exercises:
     registry → `EngineClaimsFileStage` → `markdown_for_file` →
     `LoadedSource.conversion` populated → `ParseDocumentStage` dual
     source_context registration + AST source_info remap (with
     graceful-default conversion source_info) → `claimed_engine_name`
     propagated → execute.
  4. Use either `cargo run --bin q2 -- render <file>` (the `quarto`
     crate is the main CLI binary) or a Rust test that programmatically
     drives the render pipeline through `render_document_to_file` —
     check existing tests in `crates/quarto/tests/` for patterns.
- [ ] This pair of tests validates the full pipeline for both discovery
  paths: discovery → subprocess spawn → `LoadEngine` → discovery query
  (claimsLanguage / claimsFile) → `LaunchEngine` → markdownForFile (for
  the `.echo` case) → execute → result.

## Design Notes

### Extension build model

Following Quarto 1's two-step approach:
1. **Build time:** `deno bundle --config=<deno.json> <entry.ts>` bundles the TS engine extension into a single `.js` file. An import map resolves `@quarto/types` (erased as type-only), Deno std lib imports, etc. All dependencies are inlined. `deno bundle` is a stable Deno feature (reintroduced in Deno 2.4, permanently supported; uses esbuild under the hood).
2. **Runtime:** The Deno subprocess loads the bundled `.js` file via dynamic `import()`. No import map or TS transpilation needed — everything is already resolved and bundled.

Note: The **engine-host harness** is built with esbuild (matching existing q2 patterns), while **engine extensions** are built with `deno bundle` (matching Quarto 1's extension build model and handling Deno-specific imports like `jsr:` specifiers). These are different build steps for different artifacts.

This means the Deno subprocess invocation is simple:
```bash
deno run --allow-all <engine-host-deno.js>
```

No `--import-map` flag needed at runtime.

### EngineHostContext field sources

plan1a-protocol defines `EngineHostContext` (sent on every `LaunchEngine`) with
the fields below. Several aren't naturally available in q2 today; this
table fixes their q2-side sources so `TsEngine::launch` is implementable.

| Field | q2 source | Notes |
|---|---|---|
| `project_dir` | `ctx.project.dir` | trivial |
| `is_single_file` | `ctx.project.is_single_file` | trivial |
| `quarto_version` | `env!("CARGO_PKG_VERSION")` from the `quarto` crate, exposed via a `quarto_core::version()` const | one-liner |
| `resource_dir` | `crate::extension::BUILTIN_EXTENSIONS.path()` (existing `ResourceBundle.path()`) | narrower than Q1's "all bundled resources"; document the scope |
| `runtime_dir` | `{project_dir}/.quarto/cache/engines/`, created on demand | reuses the existing `.quarto/cache/` convention; no new persistent-state infra needed for Plan 1c |
| `pandoc_path` | `ctx.runtime.find_binary("pandoc", "QUARTO_PANDOC")` (already exists in render.rs:51 via `BinaryDependencies::discover`) | `Option<String>` — `None` is fine; engines that need pandoc fail with a clear error only if they actually call it. q2 itself does not invoke pandoc on the main render path (pampa replaces it). |
| `is_interactive_session` | new `SystemRuntime::is_interactive(&self) -> bool` (NativeRuntime checks `IsTerminal` on stdin; WasmRuntime returns `false`) | small new method; ~10 lines |
| `running_in_ci` | new `SystemRuntime::running_in_ci(&self) -> bool` (reads `CI` env var via existing `env_get`) | small new method; ~5 lines |

The two new `SystemRuntime` methods are the only genuinely new
infrastructure required for the launch context. Everything else is
existing machinery being pointed at.

### Conversion provenance: wired now, computed later

`EngineClaimsFileStage` populates `LoadedSource.conversion` with the
`SourceInfo` returned by `markdown_for_file`. `ParseDocumentStage`
remaps AST source_info via that mapping so AST nodes ultimately point
to ranges in the original file.

Engines today (matching Q1's percent-script behavior — Q1 produces an
identity-mapped MappedString with no filename) return
`SourceInfo::default()`. The remap walker recognizes default
SourceInfo and leaves AST nodes pointing at the synthetic
`qmd_id` rather than panicking — diagnostics resolve to "origin
unknown," no worse than what Q1 ships. The wiring is in place so that
engines that *do* compute real provenance immediately benefit without
any q2 changes.

Computing accurate conversion source_info is engine-specific
(percent-script syntax, spin syntax, ipynb cell boundaries, etc.) and
is out of scope for these plans. The seam is at the trait return
value: `markdown_for_file` returns `(String, SourceInfo)`. Engines
that fill in real provenance fill in real `SourceInfo`; q2 composes
the rest. See Plan 0's "Open Question: Error remapping responsibility"
for the broader open question of who actually consumes resolved
positions.

### No `partitioned_markdown` on the q2 trait

Q1's `ExecutionEngineInstance.partitionedMarkdown` is **not** ported to
the q2 trait or protocol. `DocumentProfile` (the post-merge,
pre-mutation pipeline checkpoint introduced by the website epic on
`main`) carries the title, heading, and draft data Q1 read via
`partitionedMarkdown.yaml/headingText/draft`, and Q1's pre-execute
filter-YAML harvest folds into the natural `MetadataMergeStage`
cascade once filters run inside `markdown_for_file`. See
`claude-notes/plans/2026-04-23-ipynb-filters-and-engine-partitioning.md`.

### Open: distribution of build-ts-extension assets

`quarto build-ts-extension` resolves `@quarto/api`, `@quarto/types`,
and `deno.json`/`import-map.json` from the q2 source tree today. q2
has no packaged distribution yet; when packaging exists, the
build-time assets need to be embedded (or fetched) and an import map
generated against extracted paths. Versioning of the inlined
`@quarto/api` (frozen into each user's bundle by `deno bundle`)
becomes a real API-stability surface at that point.

## Future Work: Built-in engine percent/spin script support

The pre-parse `claimsFile` → `markdownForFile` flow (Phase 2 above) is
designed for TS engine extensions but also applies to built-in engines.
Currently, q2's built-in engines don't implement `claims_file` or
`markdown_for_file` — they only handle `.qmd` input.

Adding non-QMD file support to built-in engines requires implementing
the trait methods on each engine:

- **Jupyter**: `claims_file(".py") → true`, `claims_file(".jl") → true`,
  `markdown_for_file` with a Rust percent-script converter (port of
  Quarto 1's `markdownFromJupyterPercentScript`)
- **Knitr**: `claims_file(".r") → true` (for spin scripts),
  `markdown_for_file` invoking R's `knitr::spin()` via the R subprocess

No pipeline changes needed — the architecture from Phase 2 supports it.
This is out of scope for this plan (validation target is `.qmd` files)
but is a natural follow-on.

## Success Criteria

- [ ] Extension discovery finds engine extensions in `_extensions/`
- [ ] Both string (reordering) and object (new engine) forms parsed from `contributes.engines`
- [ ] `path` validation: lowercase `.js` accepted; `.ts`, `.JS`, `.mjs`, etc. rejected with actionable error
- [ ] `EngineContribution::External` carries `name: Option<String>`,
  `languages: Option<Vec<String>>`, `file_extensions: Option<Vec<String>>`;
  YAML field-absent vs explicit `[]` distinguished for the list fields
- [ ] Missing-hints warning fires once per extension at discovery time, naming the missing field(s) (any of `name` / `languages` / `file-extensions`) and showing the YAML snippet to add
- [ ] When `name` is declared, registry lookup by name succeeds with zero subprocess load; mismatch with `LoadEngineResult.name` at first load is a hard error
- [ ] When `name` is undeclared, the registry's `runtime_name → extension_id` alias map is populated lazily on first `LoadEngine`, and YAML `engine: foo` lookups succeed via that map
- [ ] No auto-build during render; missing `.js` bundle fails with actionable error pointing to `quarto build-ts-extension`
- [ ] `quarto build-ts-extension` subcommand exists and produces a working bundle in dev (running from a q2 clone); distribution for binary installs deferred
- [ ] `_quarto.yml engines:` list ordering matches Q1: user-specified
  entries first (External engines auto-promoted), then built-ins in
  registration order (knitr → jupyter → markdown). Unknown name in the
  list → hard error listing available engines (matches Q1 engine.ts:275–283).
  Two contributors registering the same name → hard error (q2 strengthens
  Q1's silent-replace asymmetry).
- [ ] `EngineRegistry` (with alias map) lives on `ProjectContext` as
  `Arc<EngineRegistry>` and is populated with extension engines at
  `ProjectContext::new` time (or its caller); per-file `StageContext`
  receives a clone via `RenderContext` threading
- [ ] `Arc<TsEngineHost>` is constructed once at `ProjectContext`
  build time, lives inside the registry's `TsEngine` instances, and
  is shared across every per-file `StageContext` in both Pass 1 and
  Pass 2; subprocess not spawned until first protocol round-trip
- [ ] Single-doc renders use `DefaultProjectType` and pick up the
  same registry/host plumbing; no special case
- [ ] `KNOWN_ENGINES` constant and `is_known_engine()` function removed; detection uses registry dynamically
- [ ] `LoadedSource` extended with `conversion: Option<ConversionProvenance>` (carrying original bytes + conversion `SourceInfo`)
- [ ] `EngineClaimsFileStage` runs before `ParseDocumentStage`; built-in engines decline file claims (deferred to future work); TS engines claim via `claimsFile`/`markdownForFile` end-to-end (covered by the echo `.echo` fixture)
- [ ] `ParseDocumentStage` dual-registers original + converted content in source_context; AST source_info remap utility composes node ranges via `conversion.source_info`; degrades gracefully when `SourceInfo::default()`
- [ ] `claimed_engine_name` propagates from pre-parse stage to `EngineExecutionStage`
- [ ] 4-phase engine detection works: file extension → YAML → language scan → Jupyter fallback (unclaimed langs) / markdown (no code)
- [ ] `EngineHostContext` populated from documented field-source table (incl. two new `SystemRuntime` methods: `is_interactive` and `running_in_ci`)
- [ ] Echo engine integration test exercises **both** discovery paths: language claim (`{echo}` blocks in `.qmd`) and file claim (`.echo` whole-file)
- [ ] Tests requiring Deno are skipped if Deno is absent (runtime `has_deno()`
  check with early return, matching the pandoc test pattern)
- [ ] All existing tests pass (no regressions)
