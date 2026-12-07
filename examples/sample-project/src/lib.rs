//! A tiny sample crate for trying Rush's editor and agent.
//!
//! It contains one deliberate bug and a couple of TODOs. Ask the agent things
//! like:
//!   * "Fix the off-by-one bug in `fizzbuzz` so the range includes `n`."
//!   * "Add `average(&[i64]) -> Option<f64>` with a test."
//!   * "Add doc comments to every public item."

pub fn fizzbuzz(n: u32) -> String {
    let mut out = String::new();
    for i in 1..n {
        // TODO: this excludes `n` — fix the range.
        if i % 15 == 0 {
            out.push_str("FizzBuzz\n");
        } else if i % 3 == 0 {
            out.push_str("Fizz\n");
        } else if i % 5 == 0 {
            out.push_str("Buzz\n");
        } else {
            out.push_str(&format!("{i}\n"));
        }
    }
    out
}

pub fn add(a: i64, b: i64) -> i64 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_works() {
        assert_eq!(add(2, 3), 5);
    }

    // Fails until the off-by-one is fixed.
    #[test]
    fn fizzbuzz_includes_n() {
        assert!(fizzbuzz(5).ends_with("Buzz\n"));
    }
}
