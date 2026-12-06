//! Editor storage benchmark: rope `TextBuffer` vs a flat `String`.
//!
//! This is the "measure before optimizing" harness for the v0.2 editor-perf work.
//! It times the operations the GUI performs every frame/keystroke on realistic
//! file sizes. It is not a criterion benchmark; it just gives quick orders of
//! magnitude on this machine.
//!
//! Run: `cargo run --release -p ide-editor --example editor_bench`

use std::time::Instant;

use ide_editor::TextBuffer;

fn synth(lines: usize) -> String {
    let mut out = String::with_capacity(lines * 48);
    for i in 0..lines {
        out.push_str("    let value_");
        out.push_str(&i.to_string());
        out.push_str(" = compute(alpha, beta, gamma); // line\n");
    }
    out
}

fn micros_per(start: Instant, ops: usize) -> f64 {
    start.elapsed().as_secs_f64() * 1e6 / ops as f64
}

fn main() {
    println!("editor storage benchmark (release):\n");
    println!(
        "{:>7}  {:>10}  {:>12}  {:>12}  {:>10}  {:>10}  {:>8}",
        "lines", "bytes", "rope insert", "str insert", "text()", "slice", "char_at"
    );

    for lines in [1_000usize, 10_000, 100_000] {
        let source = synth(lines);
        let bytes = source.len();
        let ops = 2_000usize;

        // --- rope edits ---
        let mut buffer = TextBuffer::from_str(&source);
        let len = buffer.len_chars();
        let mut at = len / 2;
        let t = Instant::now();
        for i in 0..ops {
            buffer.insert(at, "x");
            // Move the insertion point around so it is not always the same node.
            at = (at + 7_919 + i * 13) % buffer.len_chars();
        }
        let rope_insert = micros_per(t, ops);

        // --- flat String edits (the pre-rope path) for comparison ---
        let mut flat = source.clone();
        let mut byte_at = flat.len() / 2;
        let t = Instant::now();
        for i in 0..ops {
            flat.insert(byte_at, 'x');
            byte_at = (byte_at + 7_919 + i * 13) % flat.len();
        }
        let str_insert = micros_per(t, ops);

        // --- whole-text materialisation (done per frame for highlighting) ---
        let t = Instant::now();
        let rounds = 200usize;
        for _ in 0..rounds {
            std::hint::black_box(buffer.text());
        }
        let text_us = micros_per(t, rounds);

        // --- one-line slice (minimap / line ops) ---
        let t = Instant::now();
        for i in 0..ops {
            let line = i % buffer.len_lines().max(1);
            std::hint::black_box(buffer.line(line));
        }
        let slice_us = micros_per(t, ops);

        // --- random-ish char lookups (motion) ---
        let t = Instant::now();
        for i in 0..ops * 10 {
            std::hint::black_box(buffer.char_at(i % buffer.len_chars().max(1)));
        }
        let char_us = micros_per(t, ops * 10);

        println!(
            "{lines:>7}  {bytes:>10}  {rope_insert:>10.3} µs  {str_insert:>10.3} µs  {text_us:>8.1} µs  {slice_us:>8.2} µs  {char_us:>6.3} µs"
        );
    }

    println!(
        "\nReading: rope insert should stay roughly flat as the file grows, while \
         String insert degrades with size. `text()` is O(n) — it is why highlighting \
         must lay out only the visible viewport (or cache the galley) on large files."
    );
}
