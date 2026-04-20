//! Static-linked Rust grammar crates vs. wasmtime-loaded `.wasm` grammars.
//!
//! Decides whether Phase 3 ships built-in tree-sitter grammars by
//! static-linking (current plan) or by routing them through the same
//! dynamic-loading path Phase 4 already uses for user grammars. The
//! parse + highlight ratio on realistic inputs is the load-bearing
//! unknown; everything else in the tradeoff is qualitative.
//!
//! Plan + decision criteria:
//!   claude-notes/plans/2026-04-20-highlighting-wasm-benchmark.md
//!
//! Requires fixtures under `benches/fixtures/` (gitignored). Fetch with:
//!   ./crates/quarto-highlight/benches/fetch_fixtures.sh
//!
//! Run with:
//!   cargo bench -p quarto-highlight --bench grammar_static_vs_wasm
//!
//! # Faithful comparison to production
//!
//! The static path mirrors `registry::Registry::highlight`: one
//! `HighlightConfiguration` cached across calls, a fresh `Highlighter`
//! per call.
//!
//! The wasm path mirrors `user_grammar::UserGrammars::highlight`: a
//! `WasmStore` owned by the harness, moved *into* the Highlighter's
//! parser at the start of each highlight call and *back out* at the
//! end — because `WasmStore` is not `Clone` and the `Highlighter`
//! needs to own it during `highlight()`. The move-in/move-out is a
//! real part of the dynamic-path cost in production, so it's inside
//! the timed region.

use std::path::{Path, PathBuf};
use std::time::Instant;

use criterion::{BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main};

use tree_sitter::{Language, Parser, WasmStore, wasmtime};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

// ---------------------------------------------------------------------------
// Fixture loading
// ---------------------------------------------------------------------------

fn fixtures_root() -> PathBuf {
    // `CARGO_MANIFEST_DIR` resolves to `crates/quarto-highlight/` when
    // the bench binary is built via `cargo bench`.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("benches")
        .join("fixtures")
}

fn read_fixture(name: &str) -> Vec<u8> {
    let path = fixtures_root().join(name);
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "Benchmark fixture missing: {}\n\
             ({})\n\
             Run `./crates/quarto-highlight/benches/fetch_fixtures.sh` first.",
            path.display(),
            e
        );
    })
}

fn read_fixture_string(name: &str) -> String {
    String::from_utf8(read_fixture(name)).expect("fixture is UTF-8")
}

/// Truncate `s` to the first `max_lines` lines at a line-break boundary.
/// Keeps all lines if the input is shorter.
fn first_n_lines(s: &str, max_lines: usize) -> &str {
    let mut count = 0;
    for (idx, ch) in s.char_indices() {
        if ch == '\n' {
            count += 1;
            if count == max_lines {
                // Include the newline itself so the slice ends on a
                // boundary tree-sitter is comfortable with.
                return &s[..idx + 1];
            }
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Hardcoded small inputs (see PROVENANCE.md for rationale)
// ---------------------------------------------------------------------------

const PYTHON_SMALL: &str = r#"import math
from dataclasses import dataclass

@dataclass
class Point:
    x: float
    y: float

    def norm(self) -> float:
        return math.sqrt(self.x ** 2 + self.y ** 2)

def centroid(points: list[Point]) -> Point:
    if not points:
        raise ValueError("empty input")
    n = len(points)
    sx = sum(p.x for p in points)
    sy = sum(p.y for p in points)
    return Point(sx / n, sy / n)
"#;

const JAVASCRIPT_SMALL: &str = r#"import { readFile } from 'node:fs/promises';

/** Parse a JSON file and sum the 'value' fields. */
export async function sumValues(path) {
    const raw = await readFile(path, 'utf8');
    const data = JSON.parse(raw);
    if (!Array.isArray(data)) {
        throw new TypeError(`expected array, got ${typeof data}`);
    }
    return data.reduce((total, item) => {
        const n = Number(item?.value);
        return Number.isFinite(n) ? total + n : total;
    }, 0);
}

const path = process.argv[2] ?? 'data.json';
sumValues(path).then(n => console.log(`sum=${n}`));
"#;

// ---------------------------------------------------------------------------
// Static harness: `Registry`-shaped. One HighlightConfiguration +
// capture-name list, built once, reused across iterations. Fresh
// Highlighter + Parser per call.
// ---------------------------------------------------------------------------

/// Python's production query string. Matches
/// `crates/quarto-highlight/src/langs/python.rs`.
fn python_highlights_query() -> String {
    tree_sitter_python::HIGHLIGHTS_QUERY.to_string()
}

/// JavaScript's production query string is composite: the base JS
/// query concatenated with the JSX additions (tree-sitter-javascript
/// parses JSX natively, so one grammar handles both). This mirrors
/// `crates/quarto-highlight/src/langs/javascript.rs` so the bench
/// measures the same query the registry uses in production.
fn javascript_highlights_query() -> String {
    format!(
        "{}\n{}",
        tree_sitter_javascript::HIGHLIGHT_QUERY,
        tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
    )
}

struct StaticHarness {
    language: Language,
    // Owned — production's JavaScript query is a runtime concatenation
    // (see `javascript_highlights_query`), so `&'static str` wouldn't
    // fit both paths cleanly.
    #[allow(dead_code)] // kept so the source is inspectable at runtime
    highlights_query: String,
    // `HighlightConfiguration` + its capture-name list, built once at
    // setup. Build cost is amortized outside the timed region.
    config: HighlightConfiguration,
    #[allow(dead_code)] // mirror of the collect-spans walker; kept for parity
    names: Vec<String>,
}

impl StaticHarness {
    fn python() -> Self {
        let language: Language = tree_sitter_python::LANGUAGE.into();
        Self::build(language, python_highlights_query())
    }

    fn javascript() -> Self {
        let language: Language = tree_sitter_javascript::LANGUAGE.into();
        Self::build(language, javascript_highlights_query())
    }

    fn build(language: Language, highlights_query: String) -> Self {
        let mut config =
            HighlightConfiguration::new(language.clone(), "", &highlights_query, "", "")
                .expect("valid highlight query");
        let names: Vec<String> = config.names().iter().map(|n| n.to_string()).collect();
        config.configure(&names);
        Self {
            language,
            highlights_query,
            config,
            names,
        }
    }

    /// Parse-only benchmark body. Builds a fresh `Parser` per call to
    /// match production (the `Parser` inside `Highlighter` is created
    /// per `Highlighter::new()`).
    fn parse(&self, source: &str) {
        let mut parser = Parser::new();
        parser
            .set_language(&self.language)
            .expect("language is valid for this Parser");
        let tree = parser
            .parse(source.as_bytes(), None)
            .expect("parse produces a tree");
        black_box(tree);
    }

    /// Parse + highlight. Mirrors `registry::Registry::highlight` —
    /// fresh Highlighter per call, shared HighlightConfiguration.
    fn highlight(&self, source: &str) {
        let mut highlighter = Highlighter::new();
        let events = highlighter
            .highlight(&self.config, source.as_bytes(), None, |_| None)
            .expect("highlight runs");
        let mut span_count: usize = 0;
        for event in events {
            match event.expect("event is ok") {
                HighlightEvent::Source { .. } => {}
                HighlightEvent::HighlightStart(_) => {}
                HighlightEvent::HighlightEnd => span_count += 1,
            }
        }
        black_box(span_count);
    }
}

// ---------------------------------------------------------------------------
// Wasm harness: `UserGrammars`-shaped. Owns a wasmtime Engine + a
// WasmStore. The store moves into the Highlighter's parser at the
// start of each highlight call and back out at the end (Rust's
// borrow rules — `WasmStore` isn't `Clone`, and `Highlighter` needs
// to own it for `highlight()` to work).
//
// Separate harness for parse-only: the Parser keeps its store for the
// whole bench loop so we measure steady-state parse throughput, not
// per-iteration setup.
// ---------------------------------------------------------------------------

struct WasmHighlightHarness {
    _engine: wasmtime::Engine,
    store: Option<WasmStore>,
    config: HighlightConfiguration,
    names: Vec<String>,
}

struct WasmParseHarness {
    _engine: wasmtime::Engine,
    parser: Parser,
}

fn wasm_bytes_for(grammar: &str) -> Vec<u8> {
    let name = match grammar {
        "python" => "tree-sitter-python.wasm",
        "javascript" => "tree-sitter-javascript.wasm",
        other => panic!("no wasm fixture for grammar `{}`", other),
    };
    read_fixture(name)
}

fn build_wasm_highlight(grammar: &str, highlights_query: &str) -> WasmHighlightHarness {
    let wasm = wasm_bytes_for(grammar);
    let engine = wasmtime::Engine::default();
    let mut store = WasmStore::new(&engine).expect("wasmtime engine yields a WasmStore");
    let language = store
        .load_language(grammar, &wasm)
        .unwrap_or_else(|e| panic!("load_language({}): {}", grammar, e));
    let mut config = HighlightConfiguration::new(language, grammar, highlights_query, "", "")
        .expect("valid highlight query against wasm-loaded language");
    let names: Vec<String> = config.names().iter().map(|n| n.to_string()).collect();
    config.configure(&names);
    WasmHighlightHarness {
        _engine: engine,
        store: Some(store),
        config,
        names,
    }
}

fn build_wasm_parse(grammar: &str) -> WasmParseHarness {
    let wasm = wasm_bytes_for(grammar);
    let engine = wasmtime::Engine::default();
    let mut store = WasmStore::new(&engine).expect("wasmtime engine yields a WasmStore");
    let language = store
        .load_language(grammar, &wasm)
        .unwrap_or_else(|e| panic!("load_language({}): {}", grammar, e));
    let mut parser = Parser::new();
    parser
        .set_wasm_store(store)
        .expect("parser accepts a WasmStore");
    parser
        .set_language(&language)
        .expect("language set on parser");
    WasmParseHarness {
        _engine: engine,
        parser,
    }
}

impl WasmHighlightHarness {
    /// Mirror of `user_grammar::UserGrammars::highlight`: move the
    /// store into the Highlighter's parser, run, take it back out.
    fn highlight(&mut self, source: &str) {
        let mut highlighter = Highlighter::new();
        let store = self
            .store
            .take()
            .expect("store is held between highlight calls");
        highlighter
            .parser
            .set_wasm_store(store)
            .expect("parser accepts store");

        let result = {
            let events = highlighter
                .highlight(&self.config, source.as_bytes(), None, |_| None)
                .expect("highlight runs");
            let mut span_count: usize = 0;
            for event in events {
                match event.expect("event is ok") {
                    HighlightEvent::Source { .. } => {}
                    HighlightEvent::HighlightStart(_) => {}
                    HighlightEvent::HighlightEnd => span_count += 1,
                }
            }
            span_count
        };

        // Always restore the store so the next call can run.
        let returned = highlighter
            .parser
            .take_wasm_store()
            .expect("parser still holds the store");
        self.store = Some(returned);

        black_box(result);
        // Silence unused-field warning on names — kept for parity with
        // the collect-spans walker in production.
        let _ = &self.names;
    }
}

impl WasmParseHarness {
    fn parse(&mut self, source: &str) {
        let tree = self
            .parser
            .parse(source.as_bytes(), None)
            .expect("parse produces a tree");
        black_box(tree);
    }
}

// ---------------------------------------------------------------------------
// Cold-start (load + JIT) measurement, reported outside criterion.
// ---------------------------------------------------------------------------

fn measure_cold_start(grammar: &'static str, highlights_query: &str) {
    let wasm = wasm_bytes_for(grammar);

    // Load + first parse: what a CLI one-shot pays.
    let t0 = Instant::now();
    let engine = wasmtime::Engine::default();
    let mut store = WasmStore::new(&engine).expect("new WasmStore");
    let language = store
        .load_language(grammar, &wasm)
        .expect("load_language ok");
    let mut parser = Parser::new();
    parser.set_wasm_store(store).expect("parser accepts store");
    parser.set_language(&language).expect("set_language ok");
    let small_source = match grammar {
        "python" => PYTHON_SMALL,
        "javascript" => JAVASCRIPT_SMALL,
        _ => unreachable!(),
    };
    let tree = parser
        .parse(small_source.as_bytes(), None)
        .expect("first parse ok");
    let load_and_parse = t0.elapsed();
    black_box(tree);

    // HighlightConfiguration build: what the wasm-highlight harness
    // pays on top of the parse-only cost.
    let returned_store = parser
        .take_wasm_store()
        .expect("store still held after parse");
    let t1 = Instant::now();
    let mut config = HighlightConfiguration::new(language, grammar, highlights_query, "", "")
        .expect("valid query");
    let names: Vec<String> = config.names().iter().map(|n| n.to_string()).collect();
    config.configure(&names);
    let build_config = t1.elapsed();
    black_box(&config);
    black_box(returned_store);

    eprintln!(
        "[cold-start {:>10}]  load+first_parse = {:?}   build_config = {:?}",
        grammar, load_and_parse, build_config
    );
}

// ---------------------------------------------------------------------------
// Bench organization
// ---------------------------------------------------------------------------

struct GrammarInputs {
    name: &'static str,
    small: &'static str,
    medium: String,
    large: String,
}

impl GrammarInputs {
    fn python() -> Self {
        let full = read_fixture_string("typing.py");
        let medium = first_n_lines(&full, 500).to_string();
        GrammarInputs {
            name: "python",
            small: PYTHON_SMALL,
            medium,
            large: full, // 3393 lines — full file is our "large"
        }
    }

    fn javascript() -> Self {
        let full = read_fixture_string("lodash.js");
        let medium = first_n_lines(&full, 500).to_string();
        let large = first_n_lines(&full, 5000).to_string();
        GrammarInputs {
            name: "javascript",
            small: JAVASCRIPT_SMALL,
            medium,
            large,
        }
    }
}

fn bench_one_grammar(
    c: &mut Criterion,
    inputs: &GrammarInputs,
    static_h: &StaticHarness,
    wasm_h: &mut WasmHighlightHarness,
    wasm_parse: &mut WasmParseHarness,
) {
    for (size_label, source) in [
        ("small", inputs.small),
        ("medium", inputs.medium.as_str()),
        ("large", inputs.large.as_str()),
    ] {
        let group_name = format!("{}_{}", inputs.name, size_label);
        let mut group = c.benchmark_group(&group_name);
        group.throughput(Throughput::Bytes(source.len() as u64));

        group.bench_with_input(BenchmarkId::new("parse", "static"), &source, |b, &src| {
            b.iter(|| static_h.parse(src))
        });
        group.bench_with_input(BenchmarkId::new("parse", "wasm"), &source, |b, &src| {
            b.iter(|| wasm_parse.parse(src))
        });
        group.bench_with_input(
            BenchmarkId::new("highlight", "static"),
            &source,
            |b, &src| b.iter(|| static_h.highlight(src)),
        );
        group.bench_with_input(BenchmarkId::new("highlight", "wasm"), &source, |b, &src| {
            b.iter(|| wasm_h.highlight(src))
        });

        group.finish();
    }
}

fn bench_grammars(c: &mut Criterion) {
    // Fail fast if someone ran `cargo bench` without fetching fixtures.
    // (The `read_fixture` callers below would also panic, but the
    // message is clearer here.)
    if !fixtures_root().is_dir() {
        panic!(
            "Benchmark fixtures missing at {}.\n\
             Run this first: ./crates/quarto-highlight/benches/fetch_fixtures.sh",
            fixtures_root().display()
        );
    }

    eprintln!("\n=== cold-start costs (one-shot, outside criterion warmup) ===");
    let py_query = python_highlights_query();
    let js_query = javascript_highlights_query();
    measure_cold_start("python", &py_query);
    measure_cold_start("javascript", &js_query);
    eprintln!();

    let py_inputs = GrammarInputs::python();
    let js_inputs = GrammarInputs::javascript();

    let py_static = StaticHarness::python();
    let js_static = StaticHarness::javascript();

    let mut py_wasm_highlight = build_wasm_highlight("python", &py_query);
    let mut js_wasm_highlight = build_wasm_highlight("javascript", &js_query);

    let mut py_wasm_parse = build_wasm_parse("python");
    let mut js_wasm_parse = build_wasm_parse("javascript");

    bench_one_grammar(
        c,
        &py_inputs,
        &py_static,
        &mut py_wasm_highlight,
        &mut py_wasm_parse,
    );
    bench_one_grammar(
        c,
        &js_inputs,
        &js_static,
        &mut js_wasm_highlight,
        &mut js_wasm_parse,
    );
}

criterion_group!(benches, bench_grammars);
criterion_main!(benches);
