//! A tiny, dependency-free line diff used for reviewing agent edits.
//!
//! The reviewer model here is deliberately simple: a diff is a list of
//! [`Hunk`]s, each describing a contiguous change against the **base** (the
//! file before the turn). Because every hunk is anchored to the base, the set of
//! accepted hunks can be re-applied in any order with [`apply`]. That is what
//! lets the UI toggle individual hunks on and off and rewrite the file
//! deterministically.

use serde::{Deserialize, Serialize};

/// A contiguous change: replace `old_len` base lines at `old_start` with
/// `new_lines`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// 0-based first line in the base that this hunk touches.
    pub old_start: usize,
    /// Number of base lines removed.
    pub old_len: usize,
    /// Lines added in place of the removed ones.
    pub new_lines: Vec<String>,
}

impl Hunk {
    /// Number of added lines.
    pub fn added(&self) -> usize {
        self.new_lines.len()
    }

    /// Number of removed lines.
    pub fn removed(&self) -> usize {
        self.old_len
    }
}

/// One line of a rendered hunk, for display only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Context(String),
    Add(String),
    Remove(String),
}

/// Split into lines without terminators; `join("\n")` round-trips exactly.
fn lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// Compute the changed hunks between two versions of a file.
pub fn diff_hunks(before: &str, after: &str) -> Vec<Hunk> {
    let a = lines(before);
    let b = lines(after);
    if a == b {
        return Vec::new();
    }

    // Trim common prefix/suffix so Myers only sees the interesting middle.
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_a = &a[prefix..a.len() - suffix];
    let mid_b = &b[prefix..b.len() - suffix];

    // Guard against pathological inputs: for a wildly different file, one
    // coarse "replace everything" hunk is both cheaper and clearer.
    if mid_a.len() + mid_b.len() > 20_000 {
        return vec![Hunk {
            old_start: prefix,
            old_len: mid_a.len(),
            new_lines: mid_b.iter().map(|s| s.to_string()).collect(),
        }];
    }

    let ops = myers(mid_a, mid_b);
    group(ops, prefix)
}

/// Group a Myers edit script into contiguous hunks.
fn group(ops: Vec<Op>, base_offset: usize) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    let mut old_index = base_offset;
    let mut current: Option<Hunk> = None;

    for op in ops {
        match op {
            Op::Keep => {
                if let Some(hunk) = current.take() {
                    hunks.push(hunk);
                }
                old_index += 1;
            }
            Op::Remove(_) => {
                let hunk = current.get_or_insert_with(|| Hunk {
                    old_start: old_index,
                    old_len: 0,
                    new_lines: Vec::new(),
                });
                hunk.old_len += 1;
                old_index += 1;
            }
            Op::Add(line) => {
                let hunk = current.get_or_insert_with(|| Hunk {
                    old_start: old_index,
                    old_len: 0,
                    new_lines: Vec::new(),
                });
                hunk.new_lines.push(line);
            }
        }
    }
    if let Some(hunk) = current.take() {
        hunks.push(hunk);
    }
    hunks
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Keep,
    Remove(String),
    Add(String),
}

/// Myers O(ND) shortest edit script over line slices.
fn myers(a: &[&str], b: &[&str]) -> Vec<Op> {
    let n = a.len();
    let m = b.len();
    if n == 0 && m == 0 {
        return Vec::new();
    }
    let max = n + m;
    let offset = max as isize;
    let mut v = vec![0isize; 2 * max + 1];
    let mut trace: Vec<Vec<isize>> = Vec::with_capacity(max + 1);

    for d in 0..=max {
        let di = d as isize;
        let mut k = -di;
        while k <= di {
            let ki = (k + offset) as usize;
            let mut x = if k == -di || (k != di && v[ki - 1] < v[ki + 1]) {
                v[ki + 1]
            } else {
                v[ki - 1] + 1
            };
            let mut y = x - k;
            while (x as usize) < n && (y as usize) < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[ki] = x;
            if x as usize >= n && y as usize >= m {
                trace.push(v.clone());
                return backtrack(&trace, a, b, offset);
            }
            k += 2;
        }
        trace.push(v.clone());
    }
    Vec::new()
}

fn backtrack(trace: &[Vec<isize>], a: &[&str], b: &[&str], offset: isize) -> Vec<Op> {
    let mut x = a.len() as isize;
    let mut y = b.len() as isize;
    let mut ops = Vec::new();

    for (d, v) in trace.iter().enumerate().rev() {
        let di = d as isize;
        let k = x - y;
        let ki = (k + offset) as usize;
        let prev_k = if k == -di || (k != di && v[ki - 1] < v[ki + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + offset) as usize];
        let prev_y = prev_x - prev_k;

        while x > prev_x && y > prev_y {
            ops.push(Op::Keep);
            x -= 1;
            y -= 1;
        }
        if di > 0 {
            if x == prev_x {
                ops.push(Op::Add(b[(y - 1) as usize].to_string()));
                y -= 1;
            } else {
                ops.push(Op::Remove(a[(x - 1) as usize].to_string()));
                x -= 1;
            }
        }
    }

    ops.reverse();
    ops
}

/// Rebuild a file from its base plus the hunks the user accepted.
///
/// `accepted` must be the same length as `hunks` (extra entries are ignored,
/// missing entries are treated as accepted).
pub fn apply(before: &str, hunks: &[Hunk], accepted: &[bool]) -> String {
    let base = lines(before);
    let mut out: Vec<String> = Vec::with_capacity(base.len());
    let mut cursor = 0;

    for (index, hunk) in hunks.iter().enumerate() {
        let keep = accepted.get(index).copied().unwrap_or(true);
        let start = hunk.old_start.min(base.len());
        let end = (hunk.old_start + hunk.old_len).min(base.len());

        out.extend(base[cursor..start].iter().map(|s| s.to_string()));
        if keep {
            out.extend(hunk.new_lines.iter().cloned());
        } else {
            out.extend(base[start..end].iter().map(|s| s.to_string()));
        }
        cursor = end;
    }
    out.extend(base[cursor..].iter().map(|s| s.to_string()));
    out.join("\n")
}

/// Render a hunk with `context` lines of surrounding base on each side.
pub fn render_hunk(before: &str, hunk: &Hunk, context: usize) -> Vec<DiffLine> {
    let base = lines(before);
    let start = hunk.old_start.saturating_sub(context);
    let end = (hunk.old_start + hunk.old_len + context).min(base.len());

    let mut out = Vec::new();
    for line in &base[start..hunk.old_start] {
        out.push(DiffLine::Context(line.to_string()));
    }
    for line in &base[hunk.old_start..(hunk.old_start + hunk.old_len).min(base.len())] {
        out.push(DiffLine::Remove(line.to_string()));
    }
    for line in &hunk.new_lines {
        out.push(DiffLine::Add(line.clone()));
    }
    for line in &base[(hunk.old_start + hunk.old_len).min(base.len())..end] {
        out.push(DiffLine::Context(line.to_string()));
    }
    out
}

/// Rows for a side-by-side render of a hunk with `context` lines each side.
///
/// Each row is `(left, right)`: equal `Some` values are context (shown on both
/// sides), a `None` is a filler on that side. Removed lines land on the left,
/// added lines on the right, paired index-wise.
pub fn render_hunk_side_by_side(
    before: &str,
    hunk: &Hunk,
    context: usize,
) -> Vec<(Option<String>, Option<String>)> {
    let base = lines(before);
    let start = hunk.old_start.saturating_sub(context);
    let end = (hunk.old_start + hunk.old_len + context).min(base.len());

    let mut rows = Vec::new();
    for line in &base[start..hunk.old_start] {
        rows.push((Some(line.to_string()), Some(line.to_string())));
    }

    let removed = &base[hunk.old_start..(hunk.old_start + hunk.old_len).min(base.len())];
    let n = removed.len().max(hunk.new_lines.len());
    for i in 0..n {
        rows.push((
            removed.get(i).map(|line| line.to_string()),
            hunk.new_lines.get(i).cloned(),
        ));
    }

    for line in &base[(hunk.old_start + hunk.old_len).min(base.len())..end] {
        rows.push((Some(line.to_string()), Some(line.to_string())));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_has_no_hunks() {
        assert!(diff_hunks("a\nb\nc\n", "a\nb\nc\n").is_empty());
    }

    #[test]
    fn replace_one_line() {
        let hunks = diff_hunks("a\nb\nc\n", "a\nB\nc\n");
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].old_start, 1);
        assert_eq!(hunks[0].old_len, 1);
        assert_eq!(hunks[0].new_lines, vec!["B".to_string()]);
        assert_eq!(apply("a\nb\nc\n", &hunks, &[true]), "a\nB\nc\n");
        assert_eq!(apply("a\nb\nc\n", &hunks, &[false]), "a\nb\nc\n");
    }

    #[test]
    fn pure_insertion() {
        let hunks = diff_hunks("a\nc\n", "a\nb\nc\n");
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].old_len, 0);
        assert_eq!(apply("a\nc\n", &hunks, &[true]), "a\nb\nc\n");
        assert_eq!(apply("a\nc\n", &hunks, &[false]), "a\nc\n");
    }

    #[test]
    fn pure_deletion() {
        let hunks = diff_hunks("a\nb\nc\n", "a\nc\n");
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].new_lines.len(), 0);
        assert_eq!(apply("a\nb\nc\n", &hunks, &[true]), "a\nc\n");
        assert_eq!(apply("a\nb\nc\n", &hunks, &[false]), "a\nb\nc\n");
    }

    #[test]
    fn create_from_empty() {
        let hunks = diff_hunks("", "hello\nworld\n");
        assert_eq!(apply("", &hunks, &[true]), "hello\nworld\n");
        assert_eq!(apply("", &hunks, &[false]), "");
    }

    #[test]
    fn multiple_hunks_apply_independently() {
        let before = "one\ntwo\nthree\nfour\nfive\nsix\n";
        let after = "one\nTWO\nthree\nfour\nFIVE\nsix\n";
        let hunks = diff_hunks(before, after);
        assert_eq!(hunks.len(), 2);
        assert_eq!(apply(before, &hunks, &[true, true]), after);
        assert_eq!(
            apply(before, &hunks, &[true, false]),
            "one\nTWO\nthree\nfour\nfive\nsix\n"
        );
        assert_eq!(
            apply(before, &hunks, &[false, true]),
            "one\ntwo\nthree\nfour\nFIVE\nsix\n"
        );
        assert_eq!(apply(before, &hunks, &[false, false]), before);
    }

    #[test]
    fn round_trips_arbitrary_pair_without_newline() {
        let before = "a\nb";
        let after = "x\ny\nz";
        let hunks = diff_hunks(before, after);
        assert_eq!(apply(before, &hunks, &vec![true; hunks.len()]), after);
    }

    #[test]
    fn side_by_side_pairs_removed_and_added() {
        let before = "a\nb\nc\nd\n";
        let hunks = diff_hunks(before, "a\nb\nX\nY\nd\n");
        let rows = render_hunk_side_by_side(before, &hunks[0], 1);
        assert_eq!(
            rows,
            vec![
                (Some("b".to_string()), Some("b".to_string())),
                (Some("c".to_string()), Some("X".to_string())),
                (None, Some("Y".to_string())),
                (Some("d".to_string()), Some("d".to_string())),
            ]
        );
    }

    #[test]
    fn render_includes_context_and_changes() {
        let hunks = diff_hunks("a\nb\nc\nd\n", "a\nb\nX\nd\n");
        let lines = render_hunk("a\nb\nc\nd\n", &hunks[0], 1);
        assert_eq!(
            lines,
            vec![
                DiffLine::Context("b".into()),
                DiffLine::Remove("c".into()),
                DiffLine::Add("X".into()),
                DiffLine::Context("d".into()),
            ]
        );
    }

    #[test]
    fn fuzzed_text_pairs_diff_and_render_without_panicking() {
        // Deterministic xorshift.
        let mut state = 0x0bad_c0de_dead_beefu64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabet = ['a', 'b', '\n', ' ', 'é', '布'];
        let make = |next: &mut dyn FnMut() -> u64| {
            let len = (next() % 60) as usize;
            (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect::<String>()
        };
        for _ in 0..400 {
            let before = make(&mut next);
            let after = make(&mut next);
            let hunks = diff_hunks(&before, &after);
            // Rendering must also be safe, including for every hunk.
            for hunk in &hunks {
                let _ = render_hunk(&before, hunk, 3);
                let _ = render_hunk_side_by_side(&before, hunk, 3);
            }
        }
    }
}
