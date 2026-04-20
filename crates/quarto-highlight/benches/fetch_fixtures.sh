#!/usr/bin/env bash
#
# Fetch benchmark fixtures for `grammar_static_vs_wasm.rs`.
#
# Deterministic (URLs pinned to specific release tags / commits),
# resumable (skips files whose SHA256 already matches), and checks
# integrity on every run. Safe to re-run; safe to Ctrl-C and resume.
#
# Usage:
#   ./crates/quarto-highlight/benches/fetch_fixtures.sh
#
# See: claude-notes/plans/2026-04-20-highlighting-wasm-benchmark.md

set -euo pipefail

# Anchor at the script's own directory so you can run it from anywhere.
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FIXTURES="$HERE/fixtures"
mkdir -p "$FIXTURES"

# Cross-platform SHA256. macOS ships `shasum -a 256`; Linux ships both
# `sha256sum` and `shasum`. Prefer `sha256sum` if present (faster), fall
# back to `shasum -a 256`. Emit `<hash>  <filename>`-formatted output.
sha256_of() {
    local file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print $1}'
    else
        echo "Error: neither sha256sum nor shasum is installed." >&2
        exit 1
    fi
}

# fetch <url> <dest-filename> <expected-sha256>
# - If the file exists and matches the expected SHA256, skip (resumable).
# - Otherwise download with curl --fail --location and verify.
# - On mismatch: delete the file and fail loudly so retry starts clean.
fetch() {
    local url="$1"
    local dest_name="$2"
    local expected="$3"
    local dest="$FIXTURES/$dest_name"

    if [[ -f "$dest" ]]; then
        local actual
        actual="$(sha256_of "$dest")"
        if [[ "$actual" == "$expected" ]]; then
            echo "  ok   $dest_name"
            return 0
        fi
        echo "  re-fetch (checksum changed for $dest_name)"
        rm -f "$dest"
    fi

    echo "  fetch $dest_name  <-  $url"
    # --fail: treat HTTP errors as command failures so we don't write a
    # 404 HTML body to disk and then check its SHA256.
    # --location: follow GitHub release redirects.
    # --silent --show-error: quiet progress but still show errors.
    if ! curl --fail --location --silent --show-error --output "$dest" "$url"; then
        rm -f "$dest"
        echo "Error: curl failed for $url" >&2
        exit 1
    fi

    local actual
    actual="$(sha256_of "$dest")"
    if [[ "$actual" != "$expected" ]]; then
        echo "Error: SHA256 mismatch for $dest_name" >&2
        echo "  expected: $expected" >&2
        echo "  actual:   $actual" >&2
        echo "  source:   $url" >&2
        rm -f "$dest"
        exit 1
    fi
    echo "  ok   $dest_name  ($(sha256_of "$dest"))"
}

echo "Fetching benchmark fixtures into $FIXTURES ..."

# --- tree-sitter grammar .wasm modules (Emscripten-compiled upstream) ---
# Pinned to release tags matching the Cargo deps (quarto-highlight uses
# tree-sitter-python = 0.25 and tree-sitter-javascript = 0.25). Both
# digests come from the upstream release-asset metadata.
fetch \
    "https://github.com/tree-sitter/tree-sitter-python/releases/download/v0.25.0/tree-sitter-python.wasm" \
    "tree-sitter-python.wasm" \
    "16108b50df4ee9a30168794252ab55e7c93bfc5765d7fa0aa3e335752c515f47"

fetch \
    "https://github.com/tree-sitter/tree-sitter-javascript/releases/download/v0.25.0/tree-sitter-javascript.wasm" \
    "tree-sitter-javascript.wasm" \
    "5fb488d0cabb4775a594bab85682de5ad6ce83c0d6ac997a9f82dd084d571240"

# --- source corpora (single pinned file per language; benchmark slices) ---
# Python: CPython 3.12.0's `Lib/typing.py` — a dense stdlib module with
# generic aliases, typed decorators, private helpers. 3393 lines.
fetch \
    "https://raw.githubusercontent.com/python/cpython/v3.12.0/Lib/typing.py" \
    "typing.py" \
    "652cc3084eb22100e1152e99a071bcf73d46b0443f9c81652ce0ec6181212975"

# JavaScript: lodash 4.17.21's single-file distribution bundle. 17209
# lines of hand-written ES5-style library code — dense closures, lots
# of variety, exercises most of the grammar.
fetch \
    "https://raw.githubusercontent.com/lodash/lodash/4.17.21/lodash.js" \
    "lodash.js" \
    "4c04561befdf653aef017a42ac5addf68ea943cdfca6bdee5ce04e04e8139f54"

echo "All fixtures present and verified."
