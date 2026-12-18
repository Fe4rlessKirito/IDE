//! Note frontmatter parsing/rendering and generated hub sections.

use super::*;

pub(crate) fn load_note(path: &Path) -> Result<Note, MemoryError> {
    let raw = std::fs::read_to_string(path)?;
    let (front, body) = split_frontmatter(&raw).ok_or_else(|| {
        MemoryError::Invalid(format!("{} has no `---` frontmatter", path.display()))
    })?;
    let mut title = None;
    let mut description = String::new();
    let mut hubs = Vec::new();
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "title" => title = Some(unquote(value)),
            "description" => description = unquote(value),
            "hubs" => hubs = parse_list(value),
            _ => {}
        }
    }
    let slug = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_string();
    Ok(Note {
        title: title.unwrap_or_else(|| slug.clone()),
        description,
        hubs,
        body: body.trim().to_string(),
        raw,
        slug,
        path: path.to_path_buf(),
    })
}

pub(crate) fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?;
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    let end = rest.find("\n---")?;
    let front = &rest[..end];
    let body_start = end + 4; // skip "\n---"
    let body = rest.get(body_start..).unwrap_or("");
    Some((front, body))
}

pub(crate) fn parse_list(value: &str) -> Vec<String> {
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

pub(crate) fn unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string()
}

pub(crate) fn render_note(title: &str, description: &str, hubs: &[String], body: &str) -> String {
    format!(
        "---\ntitle: {}\ndescription: {}\nhubs: [{}]\n---\n\n{}\n",
        title.trim(),
        description.trim(),
        hubs.join(", "),
        body.trim()
    )
}

/// Replace (or add) the generated member section in a note's raw text.
pub(crate) fn with_members_section(raw: &str, members: &[Note]) -> String {
    let mut block = String::from(MEMBERS_START);
    block.push('\n');
    for member in members {
        block.push_str(&format!("- [[{}]] — {}\n", member.slug, member.description));
    }
    block.push_str(MEMBERS_END);

    if let Some(start) = raw.find(MEMBERS_START) {
        if let Some(rel_end) = raw[start..].find(MEMBERS_END) {
            let end = start + rel_end + MEMBERS_END.len();
            return format!("{}{}{}", &raw[..start], block, &raw[end..]);
        }
    }
    if let Some(heading) = raw.find(NOTES_HEADING) {
        let insert_at = raw[heading..]
            .find('\n')
            .map(|offset| heading + offset + 1)
            .unwrap_or(raw.len());
        let before = raw[..insert_at].trim_end();
        let after = raw[insert_at..].trim_start();
        return if after.is_empty() {
            format!("{before}\n\n{block}\n")
        } else {
            format!("{before}\n\n{block}\n\n{after}\n")
        };
    }
    format!("{}\n\n{NOTES_HEADING}\n\n{block}\n", raw.trim_end())
}

pub(crate) fn strip_member_section(body: &str) -> String {
    if let Some(start) = body.find(MEMBERS_START) {
        if let Some(rel_end) = body[start..].find(MEMBERS_END) {
            let end = start + rel_end + MEMBERS_END.len();
            return format!("{}{}", &body[..start], &body[end..])
                .trim()
                .to_string();
        }
    }
    body.to_string()
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
