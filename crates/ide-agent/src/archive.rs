//! A searchable archive of older conversation turns, backing context folding.
//!
//! The agent keeps the full transcript; when a request nears the token budget it
//! replaces older interaction groups with a compact, deterministic summary block
//! and lets the model pull the originals back with `search_archive` /
//! `read_archive`. Nothing is deleted — this is only a view of the history.

use ide_core::message::{ContentBlock, Message, Role};

/// One interaction group: a user request through its tool cycle.
#[derive(Clone)]
pub struct ArchiveGroup {
    /// Stable id (index in [`Archive::groups`]).
    pub id: usize,
    /// The user's request, truncated.
    pub request: String,
    /// Tool names used in the group.
    pub tools: Vec<String>,
    /// The assistant's final text, truncated.
    pub outcome: String,
    /// The original messages, for `read_archive`.
    pub messages: Vec<Message>,
}

#[derive(Clone, Default)]
pub struct Archive {
    pub groups: Vec<ArchiveGroup>,
}

impl Archive {
    /// Group `messages` at `User` boundaries (each group starts with a user turn).
    pub fn build(messages: &[Message]) -> Self {
        let mut groups = Vec::new();
        let mut start = 0usize;
        let push = |slice: &[Message], groups: &mut Vec<ArchiveGroup>| {
            if slice.is_empty() {
                return;
            }
            groups.push(make_group(groups.len(), slice));
        };
        for (index, message) in messages.iter().enumerate() {
            if index > 0 && message.role == Role::User {
                push(&messages[start..index], &mut groups);
                start = index;
            }
        }
        if start < messages.len() {
            push(&messages[start..], &mut groups);
        }
        Self { groups }
    }

    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// A compact block summarising the first `folded` groups. The header does
    /// not mention the count, so a block for `n` groups is a byte prefix of the
    /// block for `n + k` — folding only ever appends, which keeps the prompt
    /// cache warm between folds.
    pub fn block(&self, folded: usize) -> String {
        let folded = folded.min(self.groups.len());
        let mut out = String::from(
            "[Archived context: earlier exchanges are summarised below because the conversation \
             is long. The full text is still available: use search_archive(query) to find a \
             group and read_archive(id) to read its original messages.]\n",
        );
        for group in &self.groups[..folded] {
            out.push_str(&format!(
                "#{} user: \"{}\"{}",
                group.id,
                group.request,
                if group.tools.is_empty() {
                    String::new()
                } else {
                    format!(" · tools: {}", group.tools.join(", "))
                }
            ));
            if !group.outcome.is_empty() {
                out.push_str(&format!(" → \"{}\"", group.outcome));
            }
            out.push('\n');
        }
        out
    }

    /// Groups whose summary or message text contains `query` (case-insensitive).
    pub fn search(&self, query: &str, limit: usize) -> Vec<(usize, String)> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for group in &self.groups {
            let haystack = format!(
                "{} {} {}",
                group.request,
                group.tools.join(" "),
                group.outcome
            );
            let hit = haystack.to_lowercase().contains(&needle)
                || group
                    .messages
                    .iter()
                    .any(|message| message.text_content().to_lowercase().contains(&needle));
            if hit {
                out.push((group.id, one_line(&haystack, 160)));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn read(&self, id: usize) -> Option<&ArchiveGroup> {
        self.groups.get(id)
    }
}

fn make_group(id: usize, messages: &[Message]) -> ArchiveGroup {
    let request = messages
        .iter()
        .find(|message| message.role == Role::User)
        .map(|message| one_line(&message.text_content(), 120))
        .unwrap_or_default();
    let mut tools: Vec<String> = Vec::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolUse { name, .. } = block {
                if !tools.contains(name) {
                    tools.push(name.clone());
                }
            }
        }
    }
    let outcome = messages
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant)
        .map(|message| one_line(&message.text_content(), 120))
        .unwrap_or_default();
    ArchiveGroup {
        id,
        request,
        tools,
        outcome,
        messages: messages.to_vec(),
    }
}

fn one_line(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(max).collect();
    if collapsed.chars().count() > max {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::message::Message;

    fn history() -> Vec<Message> {
        vec![
            Message::user("first request"),
            Message::assistant("done one"),
            Message::user("second request about auth"),
            Message::assistant("done two"),
            Message::user("third request"),
            Message::assistant("done three"),
        ]
    }

    #[test]
    fn groups_start_at_user_turns() {
        let archive = Archive::build(&history());
        assert_eq!(archive.len(), 3);
        assert_eq!(archive.read(0).unwrap().request, "first request");
        assert_eq!(
            archive.read(1).unwrap().request,
            "second request about auth"
        );
        assert_eq!(archive.read(1).unwrap().messages.len(), 2);
    }

    #[test]
    fn block_lists_folded_groups_and_is_deterministic() {
        let archive = Archive::build(&history());
        let block = archive.block(2);
        assert!(block.contains("#0") && block.contains("#1"), "{block}");
        assert!(!block.contains("#2"), "kept groups are not in the block");
        assert_eq!(block, archive.block(2), "block must be stable");
    }

    #[test]
    fn search_matches_text_and_read_returns_originals() {
        let archive = Archive::build(&history());
        let hits = archive.search("auth", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 1);
        let group = archive.read(1).unwrap();
        assert!(group
            .messages
            .iter()
            .any(|m| m.text_content().contains("auth")));
        assert!(archive.search("nope", 5).is_empty());
    }
}
