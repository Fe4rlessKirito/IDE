---
name: rust-review
description: Review Rust code for ownership, error-handling and performance problems.
---
When this skill is active:

1. Read the files the user points at with `read_file`.
2. Report only concrete issues, each with `file:line`.
3. Prefer suggestions that keep the existing style.
4. Call out: needless clones, `unwrap` in library code, blocking I/O on async
   paths, and error types that lose context.
5. Do not rewrite files unless explicitly asked; propose a patch instead.