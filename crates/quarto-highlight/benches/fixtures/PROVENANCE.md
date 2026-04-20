# Benchmark fixtures — provenance

Fetched by `../fetch_fixtures.sh`. This file is committed; the rest of
this directory is gitignored. If you modify the fetch script to pin
different sources, update this file in the same commit so the
benchmark numbers can be reproduced later.

## Tree-sitter grammar modules

Emscripten-compiled `.wasm` grammars, published as upstream GitHub
release assets. Pinned to tags that match the Rust crate versions in
`crates/quarto-highlight/Cargo.toml`.

| File | Source | SHA256 |
|---|---|---|
| `tree-sitter-python.wasm` | [tree-sitter/tree-sitter-python, release v0.25.0](https://github.com/tree-sitter/tree-sitter-python/releases/tag/v0.25.0) | `16108b50df4ee9a30168794252ab55e7c93bfc5765d7fa0aa3e335752c515f47` |
| `tree-sitter-javascript.wasm` | [tree-sitter/tree-sitter-javascript, release v0.25.0](https://github.com/tree-sitter/tree-sitter-javascript/releases/tag/v0.25.0) | `5fb488d0cabb4775a594bab85682de5ad6ce83c0d6ac997a9f82dd084d571240` |

## Source corpora

One pinned file per language; the benchmark slices it into small,
medium, and large inputs at line boundaries.

| File | Source | Lines | SHA256 |
|---|---|---|---|
| `typing.py` | [python/cpython, tag v3.12.0, `Lib/typing.py`](https://github.com/python/cpython/blob/v3.12.0/Lib/typing.py) | 3393 | `652cc3084eb22100e1152e99a071bcf73d46b0443f9c81652ce0ec6181212975` |
| `lodash.js` | [lodash/lodash, tag 4.17.21, `lodash.js`](https://github.com/lodash/lodash/blob/4.17.21/lodash.js) | 17209 | `4c04561befdf653aef017a42ac5addf68ea943cdfca6bdee5ce04e04e8139f54` |

## Input sizes used by the benchmark

| Size label | Python | JavaScript |
|---|---|---|
| Small | hardcoded snippet in `grammar_static_vs_wasm.rs` (~20 lines, representative of a `.qmd` code cell) | hardcoded snippet in `grammar_static_vs_wasm.rs` (~20 lines) |
| Medium | first 500 lines of `typing.py` | first 500 lines of `lodash.js` |
| Large | full `typing.py` (3393 lines) | first 5000 lines of `lodash.js` |

The small case is hardcoded rather than sliced because the first 20
lines of `typing.py` / `lodash.js` are dominated by license headers
and docstrings — not representative of code that runs through the
highlighter in a real `.qmd` document. Hardcoding a synthetic cell
that mirrors the kind of Python/JS users write in code blocks is a
better model for the small-input decision criterion.

Medium and large are sliced at line boundaries from the pinned source
files, so their content is fully reproducible from the PROVENANCE SHAs.
