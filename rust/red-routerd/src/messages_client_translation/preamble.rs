//! Opt-in request directive and response echo suppression. State belongs
//! to one answer, including all buffered chunks until the first divergence.

use super::{js_trim, Value};
use regex::Regex;
use serde_json::json;
use std::sync::LazyLock;

const TAGS: [(&str, &str); 3] = [
    ("<analysis>", "</analysis>"),
    ("<system-reminder>", "</system-reminder>"),
    ("<summary>", "</summary>"),
];
const HEADS: [&str; 4] = [
    "# Verification Process",
    "# Skill usage",
    "Skill usage (when superpowers skills are installed)",
    "Required skills for implementation work",
];
// ECMAScript whitespace includes BOM and excludes NEXT LINE.
fn js_space(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

static BOUNDARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n[ \t]*\n[ \t]*(?:<|#{1,6} |[-=]{3,})").unwrap());

pub(super) fn directive() -> String {
    std::env::var("OMNIROUTE_SYSTEM_INSTRUCTION_APPEND")
        .map(|text| js_trim(&text).to_owned())
        .unwrap_or_default()
}

pub(super) fn append(messages: &mut Vec<Value>, instruction: &str) {
    if instruction.is_empty() {
        return;
    }
    let Some(system) = messages.first_mut() else {
        messages.push(json!({ "role": "system", "content": instruction }));
        return;
    };
    match &mut system["content"] {
        Value::Array(blocks) => blocks.push(json!({ "type": "text", "text": instruction })),
        Value::String(text) => {
            text.push_str("\n\n");
            text.push_str(instruction);
        }
        content => *content = json!(instruction),
    }
}

#[derive(Default)]
pub(super) struct Filter {
    directive: String,
    strip_system: bool,
    buffered: String,
}

impl Filter {
    pub(super) fn configured() -> Self {
        Self::new(
            directive(),
            std::env::var("OMNIROUTE_STRIP_SYSTEM_PREAMBLE").as_deref() == Ok("1"),
        )
    }

    pub(super) fn new(directive: String, strip_system: bool) -> Self {
        Self {
            directive,
            strip_system,
            buffered: String::new(),
        }
    }

    pub(super) fn push(&mut self, text: String) -> String {
        if self.directive.is_empty() && !self.strip_system {
            return text;
        }
        self.buffered.push_str(&text);
        if !self.directive.is_empty() {
            if self.buffered.starts_with(&self.directive) {
                self.buffered.drain(..self.directive.len());
            } else if self.directive.starts_with(&self.buffered) {
                return String::new();
            }
            self.directive.clear();
        }
        while self.strip_system {
            let head = self.buffered.trim_start_matches(js_space);
            if let Some((open, close)) = TAGS.into_iter().find(|(open, _)| head.starts_with(*open))
            {
                let inner = &head[open.len()..];
                let Some(end) = inner.find(close) else {
                    if inner.encode_utf16().count() < 1000 + close.len() {
                        return String::new();
                    }
                    break;
                };
                let tail = inner[end + close.len()..].trim_start_matches([' ', '\t', '\r', '\n']);
                // Preserve long autocompact summaries, and summaries that
                // constitute the entire answer, exactly like the legacy.
                if inner[..end].encode_utf16().count() >= 1000 || tail.is_empty() {
                    // Once a closed block is classified as the answer, the
                    // legacy emits the opening tag through the final byte.
                    let leading = self.buffered.len() - head.len();
                    self.buffered.drain(..leading);
                    break;
                }
                let consumed = self.buffered.len() - tail.len();
                self.buffered.drain(..consumed);
            } else if HEADS.into_iter().any(|prefix| {
                head.strip_prefix(prefix).is_some_and(|rest| {
                    rest.is_empty()
                        || rest.starts_with(|c: char| js_space(c) || ";:.,-".contains(c))
                })
            }) {
                let Some(boundary) = BOUNDARY.find(head) else {
                    if head.len() >= 16 * 1024 {
                        break;
                    }
                    return String::new();
                };
                let consumed = self.buffered.len() - head.len() + boundary.start();
                self.buffered.drain(..consumed);
            } else if TAGS.iter().any(|(open, _)| open.starts_with(head))
                || HEADS.iter().any(|prefix| prefix.starts_with(head))
            {
                if self.buffered.len() >= 16 * 1024 {
                    break;
                }
                return String::new();
            } else {
                break;
            }
        }
        self.flush()
    }

    pub(super) fn flush(&mut self) -> String {
        self.directive.clear();
        self.strip_system = false;
        std::mem::take(&mut self.buffered)
    }
}

#[cfg(test)]
mod tests {
    use super::Filter;

    #[test]
    fn preamble_preserves_the_only_answer_and_matches_javascript_whitespace() {
        let mut filter = Filter::new(String::new(), true);
        assert_eq!(
            filter.push("\u{feff}  <summary>answer</summary>".into()),
            "<summary>answer</summary>"
        );
        let mut filter = Filter::new(String::new(), true);
        let visible = "\u{85}<summary>answer</summary>tail";
        assert_eq!(filter.push(visible.into()), visible);
    }

    #[test]
    fn preamble_flushes_undecided_prefix_once_and_never_rearms() {
        for prefix in ["<analys", " <summary>unfinished", "# Skill usage\nnotes"] {
            let mut filter = Filter::new(String::new(), true);
            assert!(filter.push(prefix.into()).is_empty());
            assert_eq!(filter.flush(), prefix);
            assert!(filter.flush().is_empty());
            assert_eq!(
                filter.push("<analysis>a</analysis>b".into()),
                "<analysis>a</analysis>b"
            );
        }
    }

    #[test]
    fn directive_handles_every_chunk_boundary_without_repeating_a_prefix() {
        let instruction = "Use only ASCII";
        for cut in 0..=instruction.len() {
            let mut filter = Filter::new(instruction.into(), false);
            assert!(filter.push(instruction[..cut].into()).is_empty());
            assert_eq!(
                filter.push(format!("{} answer", &instruction[cut..])),
                " answer"
            );
            assert!(filter.flush().is_empty());
        }
        let mut filter = Filter::new(instruction.into(), false);
        assert!(filter.push("Use ".into()).is_empty());
        assert_eq!(filter.push("only digits".into()), "Use only digits");
    }
}
