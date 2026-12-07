# Sample project

A small Rust crate to try Rush on. It is **not** part of the workspace build
(excluded in the root `Cargo.toml`), so a deliberately failing test here doesn't
break `cargo test --workspace`.

Open it with **Ctrl+P → "Open sample project"** (or open this folder directly).
Then try the agent on `src/lib.rs`:

- "Fix the off-by-one so `fizzbuzz(5)` ends with `Buzz`."
- "Add `average(&[i64]) -> Option<f64>` with a unit test."
- "Add doc comments to every public item."

`src/lib.rs` has one intentional bug (`for i in 1..n` skips `n`) and a couple of
TODOs so there is something to review. Use **Ctrl+Alt+R** to review the agent's
changes and **Ctrl+Alt+R → Revert all** to undo them.
