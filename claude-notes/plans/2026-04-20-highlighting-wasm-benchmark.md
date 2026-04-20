# Benchmark: static-linked vs. wasmtime-loaded tree-sitter grammars

- **Date**: 2026-04-20
- **Branch**: `benchmark/highlighting-wasm-options` (off `feature/quarto-2-highlighting`)
- **Beads**: bd-gp8y (discovered-from bd-n7x2)
- **Related plan**: `claude-notes/plans/2026-04-19-syntax-highlighting-design.md`
- **Related research**: `claude-notes/research/2026-04-20-grammar-wasm-stdlib-shims.md`

## Overview

Phase 3 of the syntax-highlighting plan ships "built-in" tree-sitter
grammars to the browser. The plan assumes static linking of the
12 Rust grammar crates into `wasm-quarto-hub-client`. Phase 4 adds
user-supplied grammars loaded dynamically at runtime (via
`tree_sitter::WasmStore` on native, `web-tree-sitter` on browser).

An alternative architecture: **use the dynamic-loading code path for
built-ins too**. Since Phase 4 already forces us to carry wasmtime on
native and web-tree-sitter on browser, the marginal cost of routing
built-ins through the same path is zero in terms of runtime
infrastructure, and the win is one highlighting code path across all
grammar sources + elimination of the stub-sysroot maintenance on
hub-client.

The load-bearing unknown is **native runtime performance**: how much
does wasmtime cost vs. statically-linked Rust grammar crates for the
parse + highlight pipeline on realistic inputs? The other tradeoffs
(bundle size, distribution, debuggability, error modes) are
qualitatively understood — see the "architectural discussion" section
below. Wasmtime perf is the one thing we can't reason about without
numbers.

This plan sets up a focused micro-benchmark, runs it, and records the
decision.

## Decision criteria (stated before running)

Criterion picks the architecture; gray zone triggers a conversation,
not a default.

- **Uniform dynamic path is defensible** when *both* hold:
  - wasmtime/static ratio ≤ 2× on medium *and* large inputs for both
    test grammars, and
  - one-time JIT cost (load + first parse) < 50 ms per grammar.
- **Keep the two-path approach** (static built-ins, dynamic user
  grammars) when *any* hold:
  - wasmtime/static ratio > 5× on medium inputs, or
  - one-time JIT cost > 200 ms per grammar.
- **Gray zone** (2–5× ratio, 50–200 ms JIT): record the numbers and
  re-open the architecture discussion with the user before committing.

Criteria are on the **parse + highlight** path (what we actually use
in `CodeHighlightStage`). Parse-only is reported as a sanity check,
not a decision input.

## Work items

### Phase 1 — scaffolding

- [x] Add `criterion` as a dev-dep in `crates/quarto-highlight/Cargo.toml`,
      and register `[[bench]]` entry
- [x] Create `crates/quarto-highlight/benches/grammar_static_vs_wasm.rs`
      (stub; fleshed out in Phase 3)
- [x] Gitignore `crates/quarto-highlight/benches/fixtures/` (root
      `.gitignore`), keep `PROVENANCE.md` tracked

### Phase 2 — inputs

- [x] Add a `benches/fetch_fixtures.sh` script — deterministic
      (URLs pinned to release tags / git tags), resumable (skip existing
      files whose SHA256 matches), per-file SHA256 verification,
      cross-platform `sha256sum` / `shasum -a 256` fallback, curl
      `--fail --location` so 404s don't land as HTML on disk.
- [x] `.wasm` grammar modules pinned to upstream v0.25.0 releases
      (matching quarto-highlight's `0.25` Cargo deps):
      `tree-sitter-python.wasm`, `tree-sitter-javascript.wasm`. Digests
      cross-checked against the GitHub release asset metadata.
- [x] Source corpora pinned to git tags (single file per language, bench
      slices at line boundaries):
      - `typing.py` — python/cpython tag `v3.12.0`, `Lib/typing.py`
        (3393 lines; covers medium + large).
      - `lodash.js` — lodash/lodash tag `4.17.21`, `lodash.js`
        (17209 lines; first 5000 taken as "large").
- [x] Small inputs (~20 lines) hardcoded in the bench Rust source, not
      sliced from the big files — rationale in PROVENANCE.md: real
      files' first 20 lines are dominated by license/docstring headers
      and don't exercise the grammar representatively.
- [x] `benches/fixtures/PROVENANCE.md` committed with URLs, SHAs, line
      counts, and the slicing scheme.
- [x] End-to-end fetch verified: first run downloads everything, second
      run is all-skip (no re-download).

### Phase 3 — benchmark code

- [x] **Static path** (`StaticHarness`): uses the Rust-crate-provided
      `Language`. Mirrors `registry::Registry::highlight` — one
      `HighlightConfiguration` built at setup, fresh `Highlighter` +
      `Parser` per iteration. Uses production queries including the
      JavaScript composite (`HIGHLIGHT_QUERY` + `JSX_HIGHLIGHT_QUERY`).
- [x] **Dynamic path** (`WasmHighlightHarness`, `WasmParseHarness`):
      loads `.wasm` via `tree_sitter::WasmStore` once at bench setup.
      Mirrors `user_grammar::UserGrammars::highlight` — `WasmStore`
      moves *into* the Highlighter's parser at the start of each
      highlight call and *back out* at the end, so the move-in/move-out
      cost is inside the timed region (that cost exists in production).
- [x] **Four benches** per (grammar, size) inside a criterion
      `BenchmarkGroup`: `parse/static`, `parse/wasm`, `highlight/static`,
      `highlight/wasm`. `Throughput::Bytes(source.len())` set so
      criterion reports MiB/s automatically.
- [x] **Cold-start** (load + first parse, and HighlightConfiguration
      build) measured once at bench launch with `Instant::now()`, printed
      to stderr before any criterion iteration runs. Not a criterion
      bench because criterion's warmup would hide the cold costs.
- [x] Fixtures check fails fast with a clear error pointing the user
      at `fetch_fixtures.sh` when `benches/fixtures/` is missing.
- [x] Smoke-tested end-to-end: single `python_small/parse/static` and
      `python_small/parse/wasm` runs produce sensible numbers
      (~60 µs static, ~155 µs wasm — ratio on the decision-criteria
      boundary; full run needed to draw conclusions).

### Phase 4 — run + report

- [ ] Run `cargo bench -p quarto-highlight` on a quiet machine. Note
      OS + CPU + Rust version in the report.
- [ ] Collect criterion HTML reports from `target/criterion/`.
- [ ] **Write the results into this plan document** under a new
      "Results" section: table of static/wasm/ratio per (grammar,
      size, op), one-time JIT cost per grammar, hardware context.
- [ ] Apply the decision criteria and record the architectural
      decision (with a one-paragraph rationale) in this plan.
- [ ] If decision is "uniform dynamic path", amend
      `claude-notes/plans/2026-04-19-syntax-highlighting-design.md`
      Phase 3 to reflect the new architecture. If "keep two paths",
      note that here and in the design plan's Phase 3.

## Explicit scope caveats

- **Native only.** Browser (web-tree-sitter + JS interop) has
  different performance characteristics and needs its own benchmark.
  Do not conflate. If the native decision is "uniform dynamic path",
  a follow-up benchmark for the browser path is a separate item.
- **Binary size not measured.** Wasmtime is already accepted as
  always-on per the design plan. This benchmark doesn't revisit that
  decision.
- **Micro-benchmark, not end-to-end.** No pipeline I/O, no render
  context, no full document rendering. We're isolating the one
  variable that differs between the two architectures.
- **One wasm runtime.** Only `wasmtime` (via `tree_sitter::WasmStore`
  on native). Not comparing against `wasmer` or any other runtime —
  that's out of scope for this decision.
- **Two grammars.** `tree-sitter-python` + `tree-sitter-javascript`.
  Reasoning: one medium-complexity grammar (representative of the
  common case — Python is what most users will hit), one heavy
  grammar with a nested scanner (stress test). If results diverge
  between the two, expand the sample; otherwise the two are enough
  to support the decision.

## Architectural discussion (recorded from the pre-benchmark chat)

Advantages of a uniform dynamic path (what we'd gain):

- One highlighting code path across built-ins and user grammars.
- `CodeHighlightStage` loses its `#[cfg(not(target_arch = "wasm32"))]`
  gate — the hub-client doesn't compile any grammar scanners, so the
  stub sysroot (`crates/wasm-quarto-hub-client/wasm-sysroot/`) stops
  needing to know about tree-sitter at all.
- A user could override a "built-in" by dropping a grammar with the
  same language name into `_quarto/grammars/` — no special casing.

Disadvantages already understood qualitatively:

- **Distribution**: Rust-crate deps carry automated provenance
  (`Cargo.lock`, cargo-audit). Vendored `.wasm` files require manual
  tracking (upstream commits, refresh cadence, separate vendoring of
  `highlights.scm` queries that today come from the crate's exposed
  `HIGHLIGHTS_QUERY` constant).
- **Bundle size direction unclear**: static Rust grammars ~150–300 KB
  each; Emscripten-compiled `.wasm` ~50–200 KB each. Could go either
  way depending on compression and link-time dead-stripping. Not a
  decision input without measurement.
- **Error modes shift**: static grammar/query mismatches are
  compile-time errors. Dynamic: runtime. Golden snapshots still
  catch behavioral drift, but "broken grammar crate breaks the
  build" is gone.
- **Debuggability**: stepping through a statically-linked scanner
  with a debugger is normal Rust flow. Stepping through a `.wasm`
  scanner inside wasmtime is doable but less smooth. Non-zero
  friction for parser-bug triage.
- **Rework**: Phase 1 delivered built-ins as Rust crates with
  registry, golden snapshots, all-languages smoke tests, query
  composition for JS/TS/TSX. The `Language` abstraction survives,
  but `crates/quarto-highlight/src/langs/` gets rewritten to load
  embedded bytes through a `WasmStore` path, and the golden tests
  need to run against the wasm-loaded parsers to confirm
  equivalence. Meaningful but not huge.

## Results

*(To be filled in after the benchmark runs.)*

## Decision

*(To be filled in after the benchmark runs, per the criteria above.)*
