//! Memory search, link extraction and slug helpers.

use super::parse::truncate_chars;
use super::*;

/// Search a vault. Case-insensitive; every query term must appear somewhere,
/// scored title > description > body.
pub fn search_vault(vault: &Vault, query: &str, limit: usize) -> Vec<SearchHit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for note in vault.notes() {
        let title = note.title.to_lowercase();
        let description = note.description.to_lowercase();
        let body = note.authored_body().to_lowercase();
        if !terms
            .iter()
            .all(|term| title.contains(term) || description.contains(term) || body.contains(term))
        {
            continue;
        }
        let mut score = 0;
        for term in &terms {
            if title.contains(term) {
                score += 3;
            }
            if description.contains(term) {
                score += 2;
            }
            if body.contains(term) {
                score += 1;
            }
        }
        let snippet = snippet_for(&note.authored_body(), &terms);
        hits.push(SearchHit {
            scope: "project",
            slug: note.slug,
            title: note.title,
            description: note.description,
            score,
            snippet,
        });
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.title.cmp(&b.title)));
    hits.truncate(limit);
    hits
}

/// Slugs referenced with `[[…]]` in a body, ignoring code fences.
pub fn links_in(body: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut fenced = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("[[") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("]]") else {
                break;
            };
            let link = after[..end].split('|').next().unwrap_or("").trim();
            if !link.is_empty() {
                links.push(link.to_string());
            }
            rest = &after[end + 2..];
        }
    }
    links
}

pub(crate) fn snippet_for(body: &str, terms: &[String]) -> String {
    for line in body.lines() {
        let lower = line.to_lowercase();
        if terms.iter().any(|term| lower.contains(term)) {
            return truncate_chars(line.trim(), 120);
        }
    }
    truncate_chars(body.lines().next().unwrap_or("").trim(), 120)
}

/// Lowercase and strip separators so links resolve case-insensitively.
pub(crate) fn normalize_name(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Deterministic slug: lowercase, alphanumerics kept, runs of everything else
/// collapse to a single `-`.
pub fn slugify(title: &str) -> String {
    let slug = normalize_name(title);
    if slug.is_empty() {
        "note".to_string()
    } else {
        slug
    }
}
