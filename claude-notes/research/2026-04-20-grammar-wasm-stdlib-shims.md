# Tree-sitter grammar WASM stdlib shim audit

**Date:** 2026-04-20
**Scope:** empirical `wasm32-unknown-unknown` compile audit of the 12
grammar crates bundled into `quarto-highlight`, plus a short survey of
how tree-sitter grammars reach JavaScript/WASM environments.
**Supersedes:** the "no blocker" conclusion in
`claude-notes/research/syntax-highlighting-wasm-compatibility.md`
(2026-04-19), which relied on the tree-sitter CLI's `build --wasm`
toolchain and didn't model what cc-rs actually sees when building each
grammar crate under `wasm32-unknown-unknown` in our own workspace.

## TL;DR

- The Phase 3 "blocker" is **one missing function declaration**:
  `towupper` in `crates/wasm-quarto-hub-client/wasm-sysroot/wctype.h`.
- With that one line added, all 12 bundled grammar crates
  (`tree-sitter-bash` through `tree-sitter-yaml`) pass
  `cargo check --target wasm32-unknown-unknown` against our stub
  sysroot. Empirically verified.
- Our pipeline builds grammars as Rust crates via `cc-rs`, not via
  tree-sitter's CLI `build --wasm` path. That's why the agent audit
  that focused on tree-sitter's internal Emscripten stdlib was a red
  herring — our path doesn't use it.
- There's a second copy of the stub sysroot under the defunct
  `wasm-qmd-parser/` crate. That crate is being removed on a separate
  branch; Phase 3 should land the `towupper` fix only in
  `wasm-quarto-hub-client/` and leave `wasm-qmd-parser/` alone.

## Part A — empirical audit

### How hub-client builds C scanners for wasm32

`hub-client/scripts/build-wasm.js` sets:

```
CFLAGS_wasm32_unknown_unknown = -isystem <crate>/wasm-sysroot
CC_wasm32_unknown_unknown     = /opt/homebrew/opt/llvm/bin/clang  (macOS)
                                clang                             (Linux)
```

The `-isystem` path is the **stub sysroot** — a hand-written directory
of `.h` files containing forward declarations only (no C
implementations). When a grammar crate's `build.rs` calls `cc-rs` with
these env vars, clang finds the stub headers and the C scanners
compile cleanly. At link time the WASM runtime resolves the symbols;
our shipping `wasm-qmd-parser` already works this way, so the pattern
is proven.

The existing `wasm-sysroot/wctype.h` declares: `iswspace`, `iswalnum`,
`iswdigit`, `iswalpha`, `towlower`. That covers 11 of the 12 bundled
grammars. The 12th (`tree-sitter-html`) also calls `towupper`.

### Empirical test

Probe: a throwaway Cargo project depending on all 12 grammar crates at
the versions pinned in `crates/quarto-highlight/Cargo.toml`, then
`cargo check --target wasm32-unknown-unknown` with the env vars the
hub-client build script uses.

Result (unmodified `wctype.h`):

```
error: call to undeclared function 'towupper'
  crates/.../tree-sitter-html-0.23.2/src/scanner.c:106
  crates/.../tree-sitter-html-0.23.2/src/scanner.c:154
```

Result after adding `wint_t towupper(wint_t wc);` to `wctype.h`:

```
Checking tree-sitter-html v0.23.2
Checking tree-sitter-yaml v0.7.2
Checking tree-sitter-bash v0.25.1
Checking tree-sitter-python v0.25.0
Checking tree-sitter-typescript v0.23.2
Checking tree-sitter-json v0.24.8
Checking tree-sitter-css v0.25.0
Checking tree-sitter-r v1.2.0
Checking tree-sitter-sequel v0.3.11
Checking tree-sitter-julia v0.23.1
Checking tree-sitter-javascript v0.25.0
Checking ts-wasm-probe v0.0.1
Finished
```

All 12 grammars check clean. **`cargo check` verifies compilation only,
not linking** — a full `cargo build` (or the real hub-client `npm run
build:wasm`) could still surface undefined-symbol errors at link time
or at WASM-module instantiation. The expected outcome, based on how
`wasm-qmd-parser` already ships: the WASM runtime (wasm-bindgen's JS
glue + our loader) will resolve wide-char ctype symbols as imports
backed by JS polyfills, or the symbols will be dead-stripped if the
scanner paths that call them aren't actually reachable from
highlighting. The worst case is we find one or two extra symbols to
polyfill — Phase 3 needs a full link test to know.

### Per-grammar breakdown

| Grammar | Version | External scanner | New stdlib symbols needed beyond current stub |
|---|---|---|---|
| `tree-sitter-bash` | 0.25.1 | yes | — |
| `tree-sitter-css` | 0.25.0 | yes | — |
| `tree-sitter-html` | 0.23.2 | yes | `towupper` |
| `tree-sitter-javascript` | 0.25.0 | yes | — |
| `tree-sitter-json` | 0.24.8 | no | — |
| `tree-sitter-julia` | 0.23.1 | yes (empty) | — |
| `tree-sitter-lua` | 0.5.0 | yes | — |
| `tree-sitter-python` | 0.25.0 | yes | — |
| `tree-sitter-r` | 1.2.0 | yes | — |
| `tree-sitter-sequel` (SQL) | 0.3.11 | yes | — |
| `tree-sitter-typescript` | 0.23.2 | yes (two) | — |
| `tree-sitter-yaml` | 0.7.2 | yes | — |

Grammars whose scanners reference `#include <stdio.h>` (a few do) are
only using it for debug paths that aren't exercised at runtime by
tree-sitter-highlight queries; the stub `stdio.h` provides enough for
them to compile, and if a stub fprintf implementation is absent at
link time it either gets stripped or imported from JS as a no-op.

### Stub-sysroot note

There's a second stub sysroot under the defunct
`crates/wasm-qmd-parser/` crate (its `wctype.h` is byte-for-byte
identical and also missing `towupper`). A separate branch is removing
`wasm-qmd-parser/` entirely; Phase 3 should land the fix only in
`crates/wasm-quarto-hub-client/wasm-sysroot/wctype.h` and not touch
the defunct copy.

## Part B — tree-sitter in JavaScript / WASM environments

### NPM distribution of tree-sitter-html

The NPM package `tree-sitter-html` (version 0.23.2, same as our Rust
crate) ships **native Node bindings only** — `prebuilds/**` for
`node-gyp-build`, plus the C source under `src/`. It does NOT ship a
`.wasm` file to NPM, even though `package.json`'s `files` array
includes `*.wasm` (opportunistic — it'd pick one up if the maintainer
built it locally, but none is committed).

The `.wasm` is published as a **GitHub release asset** instead —
`tree-sitter-html.wasm` attached to each release alongside
`tree-sitter-html.tar.xz`. That's the official drop point. Consumers
who want the WASM grammar download it from GitHub releases, not NPM.

### `tree-sitter build --wasm`: a different toolchain

The tree-sitter CLI's `build --wasm` command is the canonical way to
produce those `.wasm` grammar modules. It does **not** use cc-rs or
the Rust wasm32 target. It uses Emscripten (via a pre-compiled
`wasm-stdlib.h` blob shipped with the `tree_sitter_language_wasm`
crate) to compile the grammar's C source against a full Emscripten
libc — which is why those `.wasm` modules have `towupper`, `iswspace`,
and friends available as linked implementations, not just declarations.

**This is why the earlier "no blocker" note was misleading**: that
note looked at what the Emscripten path provides, not what our
Rust-crate cc-rs path sees. Our path and Emscripten's path share
source (`scanner.c`) but not toolchain, sysroot, or linking strategy.

### web-tree-sitter: the browser runtime

`web-tree-sitter` is a separate JS package that runs the Emscripten-
compiled `.wasm` grammar modules at runtime in a browser or Node.
Current usage in our workspace: **none yet** — it's not in
`hub-client/package.json`. The syntax-highlighting plan (Phase 4)
reserves it for user-grammar loading (dynamic, JS-interop path), not
built-in grammars.

### Two architectural options for Phase 3

The two choices for shipping built-in grammars to the browser are now
clearer:

1. **Static link into `wasm-quarto-hub-client`** (the current plan's
   Phase 3). Each grammar crate is compiled via cc-rs into the single
   hub-client WASM blob. Pre-condition: the stub sysroot must declare
   every libc symbol the scanner calls (the `towupper` finding above).
   At link time: undefined symbols either get resolved by
   wasm-bindgen's JS glue (if imported) or dead-stripped (if
   unreachable). Bundle size: ~150–300 KB per grammar (plan estimate).
   Highlighting code path: direct Rust function calls.

2. **Dynamic load Emscripten-compiled `.wasm` grammars via
   web-tree-sitter**. Skip static linking entirely; fetch
   `tree-sitter-html.wasm` from the GitHub release (or vendor a copy)
   and hand it to web-tree-sitter. Pre-condition: add web-tree-sitter
   as a JS dep, add JS-interop shim code in hub-client. No stub
   sysroot work needed — Emscripten already links everything. Bundle
   size: each grammar is its own ~50–200 KB `.wasm` fetched on
   demand, plus ~2 MB for web-tree-sitter itself. Highlighting code
   path: JS interop (parse on JS side, serialize events back to Rust).

Phase 3 as written picks option 1; Phase 4 picks option 2 (for user
grammars). The empirical finding above — that option 1's blocker is a
one-line stub addition — makes option 1 substantially cheaper than
Phase 3's plan text implies. Option 2 remains attractive as a
uniform path (same code on built-ins and user grammars) if we'd rather
not maintain a stub sysroot at all.

## What we didn't verify

- Full `cargo build --release --target wasm32-unknown-unknown` with
  all 12 grammars. `cargo check` succeeds but doesn't link. A real
  build might turn up undefined symbols that `cc-rs` was happy to
  compile against forward declarations.
- Whether the grammar scanners' wide-char paths are ever reachable
  from `HighlightConfiguration::new()` + `Highlighter::highlight()`.
  If they aren't, the symbols get dead-stripped and no runtime
  polyfill is needed. (Scanners are used during parsing; highlighting
  reuses the same parsing.)
- Runtime correctness of any symbols resolved as imports via JS
  polyfill. If a scanner relies on `towupper` returning a
  locale-aware uppercase, a trivial JS `str.toUpperCase()` polyfill
  may not match. Worth a quick test with a real HTML document that
  exercises case-insensitive tag matching.
