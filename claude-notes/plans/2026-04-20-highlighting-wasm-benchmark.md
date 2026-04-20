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

- [ ] Add `criterion` as a dev-dep in `crates/quarto-highlight/Cargo.toml`,
      and register `[[bench]]` entries in the same `Cargo.toml`
- [ ] Create `crates/quarto-highlight/benches/grammar_static_vs_wasm.rs`
- [ ] Create `crates/quarto-highlight/benches/fixtures/` directory
      (gitignored — the `.wasm` + sample files are reproducible inputs,
      don't inflate the repo)
- [ ] Add a `benches/fetch_fixtures.sh` script that downloads the
      required `.wasm` files + sample corpora. Script must be
      deterministic (pinned versions / commits) and resumable.

### Phase 2 — inputs

- [ ] Source `.wasm` grammar modules from upstream GitHub releases:
  - `tree-sitter-python.wasm` — pin to a release matching (or close
    to) the `0.25` Cargo dep we use.
  - `tree-sitter-javascript.wasm` — same, matching `0.25`.
- [ ] Source sample corpora (mirror locally via the fetch script):
  - Small (~20 lines): a representative `.qmd` code cell — pull from
    the docs fixtures or construct from `highlight-python.qmd`.
  - Medium (~500 lines): real file from a real project (e.g. a
    stdlib module excerpt). Pin the commit hash so the corpus is
    reproducible.
  - Large (~5000 lines): single heavyweight file (e.g. CPython's
    `typing.py` or similar).
- [ ] Record provenance + commit hashes of the sample files in a
      `benches/fixtures/PROVENANCE.md` so the numbers can be
      reproduced later.

### Phase 3 — benchmark code

- [ ] **Static path**: uses the Rust-crate-provided `Language` (same
      call as `quarto-highlight::registry`).
- [ ] **Dynamic path**: loads the `.wasm` via `tree_sitter::WasmStore`
      at bench-setup time; reuses the same `HighlightConfiguration`
      construction API downstream.
- [ ] **Four criterion benchmark groups** per (grammar, input-size):
  - `<grammar>_<size>_parse_static`
  - `<grammar>_<size>_parse_wasm`
  - `<grammar>_<size>_highlight_static`
  - `<grammar>_<size>_highlight_wasm`
- [ ] **One-time JIT cost** reported separately (outside criterion's
      warmup window). Measure: `WasmStore::new() + language_for() +
      first parse of a one-line snippet`. Report in absolute ms, not
      a ratio.
- [ ] Bench file must fail-fast with a clear error if fixtures are
      missing, pointing the user at `fetch_fixtures.sh`.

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
