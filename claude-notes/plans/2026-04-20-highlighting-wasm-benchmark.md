# Benchmark: static-linked vs. wasmtime-loaded tree-sitter grammars

- **Date**: 2026-04-20
- **Branch**: `benchmark/highlighting-wasm-options` (off `feature/quarto-2-highlighting`)
- **Status**: **Done 2026-04-20 — keep native static-linking path.**
  Highlight ratios landed at ~2× (1.95–2.38×), cold-start 31–39 ms,
  gray zone per pre-stated criteria; architectural call was to keep
  the common path on static-linked Rust grammars and route only user
  grammars through wasmtime. Phase 3 of the syntax-highlighting
  design plan stays as originally written. Full numbers + rationale
  below under Results / Decision.
- **Beads**: bd-gp8y (discovered-from bd-n7x2), closed 2026-04-20.
- **Related plan**: `claude-notes/plans/2026-04-19-syntax-highlighting-design.md`
  (unchanged by this benchmark).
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

- [x] Run `cargo bench -p quarto-highlight` (Apple M1 Max, macOS
      Darwin 24.6.0, rustc 1.94.0-nightly 2026-01-14). Hardware +
      toolchain recorded in the Results section.
- [x] Criterion HTML reports produced under `target/criterion/`
      (gitignored via `target/`; not committed).
- [x] Results section filled in with all 24 criterion medians + 2
      cold-start measurements + wasm/static ratios.
- [x] Decision criteria applied. Outcome: **gray zone** (4 of 6
      highlight ratios land between 2.0× and 2.4×, JIT is
      comfortably under threshold) — re-opens the architectural
      conversation with the user rather than defaulting.
- [x] Architectural decision recorded (2026-04-20: keep native
      static-linking path; see Decision section below). No amendment
      to the syntax-highlighting design plan needed — Phase 3 there
      stays as originally written.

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

Benchmark run: 2026-04-20.

**Hardware / toolchain:**

- Apple M1 Max, 10 performance + efficiency cores.
- macOS Darwin 24.6.0 (arm64).
- rustc 1.94.0-nightly (86a49fd71 2026-01-14).
- criterion 0.5; release profile; default criterion settings
  (warmup 3 s, measurement ≥ 5 s, 100 samples).
- Raw criterion log: `/tmp/bench-results.txt` (local during run);
  HTML reports under `target/criterion/`.

### Cold-start (one-shot, outside criterion warmup)

| grammar | load + first parse | `HighlightConfiguration::new` | total first-use |
|---|---|---|---|
| python | 25.8 ms | 5.3 ms | 31.1 ms |
| javascript | 31.0 ms | 7.9 ms | 38.9 ms |

Both are well under the plan's 50 ms "uniform dynamic defensible"
threshold. This component of the decision is unambiguous.

### Criterion median timings and wasm/static ratios

All times are criterion medians. Ratio = wasm ÷ static.

**Parse only** (sanity check; not the decision metric):

| (grammar, size) | static | wasm | ratio |
|---|---|---|---|
| python small (476 B) | 59.1 µs | 155.1 µs | **2.63×** |
| python medium (~15 KB) | 1.295 ms | 3.521 ms | **2.72×** |
| python large (~115 KB) | 9.154 ms | 26.21 ms | **2.86×** |
| javascript small (641 B) | 57.0 µs | 168.3 µs | **2.95×** |
| javascript medium (~20 KB) | 1.867 ms | 5.010 ms | **2.68×** |
| javascript large (~155 KB) | 9.513 ms | 32.78 ms | **3.45×** |

**Parse + highlight** (the decision metric):

| (grammar, size) | static | wasm | ratio |
|---|---|---|---|
| python small (476 B) | 103.0 µs | 201.1 µs | **1.95×** |
| python medium (~15 KB) | 2.024 ms | 4.251 ms | **2.10×** |
| python large (~115 KB) | 13.84 ms | 31.29 ms | **2.26×** |
| javascript small (641 B) | 117.7 µs | 232.1 µs | **1.97×** |
| javascript medium (~20 KB) | 3.172 ms | 6.352 ms | **2.00×** |
| javascript large (~155 KB) | 16.74 ms | 39.77 ms | **2.38×** |

**Observations:**

- **Highlight ratios are remarkably consistent** — 1.95–2.38× across
  every (grammar, size) pair. The wasmtime penalty is roughly a flat
  2×, not a constant overhead that fades with larger inputs.
- **Highlight ratios are *better* than parse-only ratios** (1.95–2.38×
  vs. 2.63–3.45×). Reason: the query/event-walking cost after the
  parse is identical in both paths; only the parse is slower under
  wasmtime, so as highlight adds shared work on top of parse, the
  ratio narrows. Confirmed arithmetically: python/small parse costs
  59 µs static / 155 µs wasm (diff 96 µs); highlight adds ~44 µs of
  query work to either path, shrinking the end-to-end ratio.
- **Cold-start is not a concern.** 31–39 ms per grammar. Well under
  the 50 ms "defensible" threshold.
- **Absolute static-path perf** is reasonable: ~8 MiB/s on small
  highlight, ~9 MiB/s on large highlight. Real code blocks (~500 B
  typical) highlight in ~100 µs on the static path. Even at 2.3×, the
  wasmtime path is ~230 µs per small block — imperceptible for one
  cell, but noticeable when a document has dozens of cells.

## Decision

**2026-04-20: keep the native static-linking path for built-in grammars.**

The gray-zone numbers (highlight ratios 1.95–2.38×, cold-start
31–39 ms) didn't force a choice, so the decision came down to
architectural taste. We're keeping built-ins statically linked
(Phase 3 as originally planned in
`claude-notes/plans/2026-04-19-syntax-highlighting-design.md` is
unchanged). User grammars continue to go through the dynamic
`WasmStore` / `web-tree-sitter` path; that's Phase 4 work.

**Why this call:**

- The ~2× highlight cost compounds on documents with many code
  cells or long-running `quarto preview` sessions. The common path
  deserves the headroom.
- The Phase 1/2 investment (registry, per-grammar builder modules,
  golden snapshots, all-languages smoke tests, query composition for
  JS/TS/TSX) is real and the benchmark didn't produce a reason to
  rework it.
- The uniformity win (one code path across built-ins and user
  grammars) is genuine but not load-bearing. Two code paths are
  manageable — `Registry` for built-ins, `UserGrammars` for dynamic
  — and they already share `HighlightConfiguration` + the
  `collect_spans` walker.
- The stub-sysroot maintenance on hub-client (one `towupper` line,
  per the companion research note
  `claude-notes/research/2026-04-20-grammar-wasm-stdlib-shims.md`)
  is a smaller tax than we feared when we opened this question.

**What this decision does NOT foreclose:**

- User grammars still come in dynamically via `WasmStore` on native
  and `web-tree-sitter` on browser (Phase 4). Nothing here says
  "avoid wasmtime" — just "don't route the common case through it
  when we don't have to."
- Future benchmarks on the browser side (web-tree-sitter + JS
  interop) are still worth doing before committing to hub-client's
  user-grammar architecture. This benchmark covered native only.
- If the two-path maintenance cost turns out higher than expected,
  or if browser numbers look different enough to change the picture,
  revisiting this is on the table.

**Not follow-up work from this benchmark:**

- No amendment to the syntax-highlighting design plan. Phase 3 as
  written still reflects the intended architecture.
- No code changes merging from this branch. The benchmark code,
  fetch script, and fixtures are the artifact; they stay on this
  branch for reproducibility if the question comes back up.

**Follow-up benches (if this decision is ever revisited):**

- Browser (web-tree-sitter + JS interop) perf — separate unknown;
  native numbers do not generalize.
- Multi-grammar cost: if we did ever move built-ins to dynamic, one
  `WasmStore` holding 12 Languages amortizes work differently than
  12 separate static Languages.
