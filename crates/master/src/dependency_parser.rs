//! Strict `## Blocked by` dependency-block parser (#142).
//! Consumes the #114 / ADR-0001 body contract as frozen input.

use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// The only GitHub labels the dependency reconciler may mutate.
pub const LABEL_READY: &str = "ready-for-agent";
pub const LABEL_BLOCKED: &str = "dependency-blocked";
pub const LABEL_ATTENTION: &str = "dependency-attention";
/// The marker label identifying an AFK slice.
pub const LABEL_AFK_SLICE: &str = "afk-slice";

/// SHA-256 hex of the raw issue body. Used to detect body drift so a
/// cached resolution can be invalidated when the source body changes.
pub fn body_hash(body: &str) -> String {
    let mut h = Sha256::new();
    h.update(body.as_bytes());
    format!("{:x}", h.finalize())
}

/// A single upstream dependency ref: bare `#N` or `owner/repo#N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyRef {
    pub repo: Option<String>,
    pub number: u64,
    pub raw: String,
}

/// Parsed `## Blocked by` outcome. `Root` = no real upstream edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepBlock {
    Root,
    Edges(Vec<DependencyRef>),
}

/// Closed reason an issue body fails the strict block contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepParseError {
    /// A bullet under `## Blocked by` was not a single bare ref.
    MalformedBullet { line_index: usize },
    /// Non-bullet prose appeared inside the section.
    ProseInSection { line_index: usize },
    /// The same ref appeared twice in one block.
    DuplicateRef { raw: String },
}

// `- #142` or `- owner/repo#7`. Exactly one ref, nothing trailing.
static BULLET_RE: OnceLock<Regex> = OnceLock::new();
fn bullet_re() -> &'static Regex {
    BULLET_RE.get_or_init(|| {
        Regex::new(r"^[ \t]*[-*][ \t]+(?P<ref>(?:[A-Za-z0-9._-]+/[A-Za-z0-9._-]+)?#\d{1,9})[ \t]*$")
            .expect("BULLET_RE valid")
    })
}

static HEADING_RE: OnceLock<Regex> = OnceLock::new();
fn heading_re() -> &'static Regex {
    HEADING_RE.get_or_init(|| Regex::new(r"^[ \t]*##[ \t]+(.+?)[ \t]*$").expect("HEADING_RE valid"))
}

fn parse_ref(raw: &str) -> DependencyRef {
    match raw.split_once('#') {
        Some((repo, num)) if !repo.is_empty() => DependencyRef {
            repo: Some(repo.to_string()),
            number: num.parse().expect("1-9 digits guaranteed by BULLET_RE"),
            raw: raw.to_string(),
        },
        _ => DependencyRef {
            repo: None,
            number: raw
                .trim_start_matches('#')
                .parse()
                .expect("1-9 digits guaranteed by BULLET_RE"),
            raw: raw.to_string(),
        },
    }
}

/// Parse the top-level `## Blocked by` section. Missing section ⇒ `Root`.
/// A section containing only the `None - ...` sentinel ⇒ `Root`.
/// Otherwise every non-blank line must be a single ref-only bullet.
pub fn parse_blocked_by(body: &str) -> Result<DepBlock, DepParseError> {
    let lines: Vec<&str> = body.lines().collect();
    let mut start: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(c) = heading_re().captures(line) {
            if c.get(1)
                .unwrap()
                .as_str()
                .eq_ignore_ascii_case("Blocked by")
            {
                start = Some(i + 1);
                break;
            }
        }
    }
    let Some(start) = start else {
        return Ok(DepBlock::Root);
    };

    let mut refs: Vec<DependencyRef> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (offset, line) in lines[start..].iter().enumerate() {
        let line_index = start + offset;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if heading_re().is_match(line) {
            break;
        }
        let lower = trimmed.to_ascii_lowercase();
        if refs.is_empty() && (lower == "none" || lower.starts_with("none -")) {
            return Ok(DepBlock::Root);
        }
        let Some(caps) = bullet_re().captures(line) else {
            if trimmed.starts_with('-') || trimmed.starts_with('*') {
                return Err(DepParseError::MalformedBullet { line_index });
            }
            return Err(DepParseError::ProseInSection { line_index });
        };
        let raw = caps.name("ref").unwrap().as_str().to_string();
        if seen.contains(&raw) {
            return Err(DepParseError::DuplicateRef { raw });
        }
        seen.push(raw.clone());
        refs.push(parse_ref(&raw));
    }
    if refs.is_empty() {
        Ok(DepBlock::Root)
    } else {
        Ok(DepBlock::Edges(refs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_hash_changes_with_body() {
        assert_ne!(body_hash("a"), body_hash("b"));
        assert_eq!(body_hash("same"), body_hash("same"));
    }
}
