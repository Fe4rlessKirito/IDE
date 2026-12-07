//! Editor storage benchmark: rope `TextBuffer` vs a flat `String`.
//!
//! This is the "measure before optimizing" harness for the v0.2 editor-perf work
//! and the basis for the perf gate. Run it plainly for numbers, or with
//! `--check` to fail (exit 1) when a budget is exceeded — that is what CI runs.
//!
//! Run: `cargo run --release -p ide-editor --example editor_bench [--check]`

use std::time::Instant;

use ide_editor::TextBuffer;

fn synth(lines: usize) -> String {
    let mut out = String::with_capacity(lines * 52);
    for i in 0..lines {
        out.push_str("    let value_");
        out.push_str(&i.to_string());
        out.push_str(" = compute(alpha, beta, gamma); // line\n");
    }
    out
}

/// A synthetic file of at least `target` bytes.
fn synth_bytes(target: usize) -> String {
    let mut out = String::with_capacity(target + 64);
    let mut i = 0usize;
    while out.len() < target {
        out.push_str("    let value_");
        out.push_str(&i.to_string());
        out.push_str(" = compute(alpha, beta, gamma); // line\n");
        i += 1;
    }
    out
}

fn micros_per(start: Instant, ops: usize) -> f64 {
    start.elapsed().as_secs_f64() * 1e6 / ops as f64
}

/// Budgets for `--check`. Deliberately loose (slow CI can pass, real
/// regressions — e.g. a `String` regression — cannot).
const MAX_ROPE_INSERT_US: f64 = 10.0;
// The GitHub windows-latest runner measures ~6 ms for `text()` at 100k lines
// (local ~5 ms), so 5 ms was a flaky fail. A real regression is much larger.
const MAX_TEXT_MS_100K: f64 = 12.0;
const MAX_OPEN_10MB_MS: f64 = 1_500.0;

fn main() {
    let check = std::env::args().any(|arg| arg == "--check");
    let mut failures: Vec<String> = Vec::new();

    println!("editor storage benchmark (release):\n");
    println!(
        "{:>7}  {:>10}  {:>12}  {:>12}  {:>10}  {:>10}  {:>8}",
        "lines", "bytes", "rope insert", "str insert", "text()", "slice", "char_at"
    );

    for lines in [1_000usize, 10_000, 100_000] {
        let source = synth(lines);
        let bytes = source.len();
        let ops = 2_000usize;

        let mut buffer = TextBuffer::from_str(&source);
        let len = buffer.len_chars();
        let mut at = len / 2;
        let t = Instant::now();
        for i in 0..ops {
            buffer.insert(at, "x");
            at = (at + 7_919 + i * 13) % buffer.len_chars();
        }
        let rope_insert = micros_per(t, ops);

        let mut flat = source.clone();
        let mut byte_at = flat.len() / 2;
        let t = Instant::now();
        for i in 0..ops {
            flat.insert(byte_at, 'x');
            byte_at = (byte_at + 7_919 + i * 13) % flat.len();
        }
        let str_insert = micros_per(t, ops);

        let t = Instant::now();
        let rounds = 200usize;
        for _ in 0..rounds {
            std::hint::black_box(buffer.text());
        }
        let text_us = micros_per(t, rounds);

        let t = Instant::now();
        for i in 0..ops {
            let line = i % buffer.len_lines().max(1);
            std::hint::black_box(buffer.line(line));
        }
        let slice_us = micros_per(t, ops);

        let t = Instant::now();
        for i in 0..ops * 10 {
            std::hint::black_box(buffer.char_at(i % buffer.len_chars().max(1)));
        }
        let char_us = micros_per(t, ops * 10);

        println!(
            "{lines:>7}  {bytes:>10}  {rope_insert:>10.3} µs  {str_insert:>10.3} µs  {text_us:>8.1} µs  {slice_us:>8.2} µs  {char_us:>6.3} µs"
        );

        if check && lines == 100_000 {
            if rope_insert > MAX_ROPE_INSERT_US {
                failures.push(format!(
                    "rope insert {rope_insert:.3} µs > {MAX_ROPE_INSERT_US} µs at 100k lines"
                ));
            }
            let text_ms = text_us / 1000.0;
            if text_ms > MAX_TEXT_MS_100K {
                failures.push(format!(
                    "text() {text_ms:.2} ms > {MAX_TEXT_MS_100K} ms at 100k lines"
                ));
            }
        }
    }

    // The 10 MB file gate.
    let big = synth_bytes(10 * 1024 * 1024);
    let t = Instant::now();
    let buffer = TextBuffer::from_str(&big);
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    println!(
        "\nopen {} MB / {} lines: {open_ms:.1} ms",
        big.len() / (1024 * 1024),
        buffer.len_lines()
    );
    if check && open_ms > MAX_OPEN_10MB_MS {
        failures.push(format!(
            "10 MB open {open_ms:.1} ms > {MAX_OPEN_10MB_MS} ms"
        ));
    }

    println!(
        "\nReading: rope insert stays roughly flat as the file grows, while \
         String insert degrades with size. `text()` is O(n) — it is why \
         highlighting must lay out only the visible viewport (or cache the \
         galley) on large files."
    );

    if check {
        if failures.is_empty() {
            println!("\nPERF OK");
        } else {
            for failure in &failures {
                eprintln!("PERF FAIL: {failure}");
            }
            std::process::exit(1);
        }
    }
}
