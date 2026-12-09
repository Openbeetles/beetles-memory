//! 外部受证据锚定的只读知识片段契约与脱敏规范化。
//! External grounded read-only knowledge snippet contract and marker sanitization.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_EXTERNAL_GROUNDED_SNIPPETS: usize = 8;
pub const MAX_EXTERNAL_SNIPPET_ID_BYTES: usize = 128;
pub const MAX_EXTERNAL_SNIPPET_SOURCE_SYSTEM_BYTES: usize = 64;
pub const MAX_EXTERNAL_SNIPPET_COLLECTION_ID_BYTES: usize = 128;
pub const MAX_EXTERNAL_SNIPPET_TITLE_BYTES: usize = 256;
pub const MAX_EXTERNAL_SNIPPET_LOCATOR_BYTES: usize = 512;
pub const MAX_EXTERNAL_SNIPPET_CONTENT_BYTES: usize = 4_096;
pub const MAX_EXTERNAL_SNIPPET_TOTAL_CONTENT_BYTES: usize = 16_384;

pub const FORBIDDEN_PROJECTION_PRIVATE_MARKERS: [&str; 8] = [
    "private_raw:",
    "private-garden-raw:",
    "private garden raw:",
    "<private_raw>",
    "private://",
    "backend_trace:",
    "memory_facet_indexes",
    "memory_facet_postings",
];

const REDACTED_MARKER: &str = "[redacted-external-marker]";

/// Read-only external RAG / knowledge snippet supplied per projection call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalGroundedSnippetV1 {
    pub snippet_id: String,
    pub source_system: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relevance_score_bps: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<u64>,
}

fn find_first_forbidden_marker(bytes_lower: &[u8]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for marker in FORBIDDEN_PROJECTION_PRIVATE_MARKERS {
        let needle = marker.as_bytes();
        if let Some(pos) = bytes_lower
            .windows(needle.len())
            .position(|window| window == needle)
        {
            if best.is_none_or(|(best_pos, best_len)| {
                pos < best_pos || (pos == best_pos && needle.len() > best_len)
            }) {
                best = Some((pos, needle.len()));
            }
        }
    }
    best
}

fn contains_forbidden_marker(raw: &str) -> bool {
    let lower: Vec<u8> = raw.as_bytes().iter().map(u8::to_ascii_lowercase).collect();
    find_first_forbidden_marker(&lower).is_some()
}

/// Collapses ASCII whitespace/control and Unicode line separators into single ASCII spaces
/// without dropping `#`-prefixed lines.
pub fn flatten_external_snippet_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Replaces any forbidden internal disclosure markers case-insensitively without altering UTF-8 text outside matches.
pub fn sanitize_external_snippet_text(raw: &str) -> String {
    let mut current = raw.to_string();
    for _ in 0..4 {
        let lower: Vec<u8> = current
            .as_bytes()
            .iter()
            .map(u8::to_ascii_lowercase)
            .collect();
        let Some((mut pos, mut len)) = find_first_forbidden_marker(&lower) else {
            return current;
        };
        let mut next = String::with_capacity(current.len());
        let mut cursor = 0;
        loop {
            next.push_str(&current[cursor..pos]);
            next.push_str(REDACTED_MARKER);
            cursor = pos + len;
            match find_first_forbidden_marker(&lower[cursor..]) {
                Some((rel_pos, match_len)) => {
                    pos = cursor + rel_pos;
                    len = match_len;
                }
                None => break,
            }
        }
        next.push_str(&current[cursor..]);
        current = next;
    }
    current
}

fn validate_identifier(
    field_value: &str,
    max_bytes: usize,
    forbid_uri_delims: bool,
    code: &'static str,
) -> Result<String> {
    let trimmed = field_value.trim();
    if trimmed.is_empty()
        || trimmed.len() > max_bytes
        || trimmed.bytes().any(|b| b.is_ascii_control())
        || (forbid_uri_delims && trimmed.bytes().any(|b| matches!(b, b':' | b'/' | b'\\')))
        || contains_forbidden_marker(trimmed)
    {
        return Err(Error::config("external_grounded_snippets", code));
    }
    Ok(trimmed.to_string())
}

fn normalize_optional_field(
    value: Option<&str>,
    max_bytes: usize,
    reject_control_chars: bool,
    code: &'static str,
) -> Result<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > max_bytes
        || (reject_control_chars && trimmed.bytes().any(|b| b.is_ascii_control()))
    {
        return Err(Error::config("external_grounded_snippets", code));
    }
    let flattened = flatten_external_snippet_whitespace(trimmed);
    let sanitized = sanitize_external_snippet_text(&flattened);
    if sanitized.is_empty() || sanitized.len() > max_bytes {
        return Err(Error::config("external_grounded_snippets", code));
    }
    Ok(Some(sanitized))
}

/// Validates, sanitizes, and orders external snippets deterministically by descending relevance.
pub fn normalize_external_grounded_snippets(
    snippets: &[ExternalGroundedSnippetV1],
) -> Result<Vec<ExternalGroundedSnippetV1>> {
    if snippets.is_empty() {
        return Ok(Vec::new());
    }
    if snippets.len() > MAX_EXTERNAL_GROUNDED_SNIPPETS {
        return Err(Error::config(
            "external_grounded_snippets",
            "external_grounded_snippet_count_exceeded",
        ));
    }
    let mut seen_ids = BTreeSet::new();
    let mut normalized = Vec::with_capacity(snippets.len());
    let mut total_content_bytes = 0usize;
    for snippet in snippets {
        let snippet_id = validate_identifier(
            &snippet.snippet_id,
            MAX_EXTERNAL_SNIPPET_ID_BYTES,
            false,
            "external_grounded_snippet_id_invalid",
        )?;
        if !seen_ids.insert(snippet_id.clone()) {
            return Err(Error::config(
                "external_grounded_snippets",
                "external_grounded_snippet_duplicate_id",
            ));
        }
        let source_system = validate_identifier(
            &snippet.source_system,
            MAX_EXTERNAL_SNIPPET_SOURCE_SYSTEM_BYTES,
            true,
            "external_grounded_snippet_source_system_invalid",
        )?;
        let collection_id = normalize_optional_field(
            snippet.collection_id.as_deref(),
            MAX_EXTERNAL_SNIPPET_COLLECTION_ID_BYTES,
            true,
            "external_grounded_snippet_collection_id_invalid",
        )?;
        let title = normalize_optional_field(
            snippet.title.as_deref(),
            MAX_EXTERNAL_SNIPPET_TITLE_BYTES,
            true,
            "external_grounded_snippet_title_invalid",
        )?;
        let locator = normalize_optional_field(
            snippet.locator.as_deref(),
            MAX_EXTERNAL_SNIPPET_LOCATOR_BYTES,
            true,
            "external_grounded_snippet_locator_invalid",
        )?;
        let raw_content = snippet.content.trim();
        if raw_content.is_empty() || raw_content.len() > MAX_EXTERNAL_SNIPPET_CONTENT_BYTES {
            return Err(Error::config(
                "external_grounded_snippets",
                "external_grounded_snippet_content_invalid",
            ));
        }
        let flattened = flatten_external_snippet_whitespace(raw_content);
        let content = sanitize_external_snippet_text(&flattened);
        if content.is_empty() || content.len() > MAX_EXTERNAL_SNIPPET_CONTENT_BYTES {
            return Err(Error::config(
                "external_grounded_snippets",
                "external_grounded_snippet_content_invalid",
            ));
        }
        if snippet
            .relevance_score_bps
            .is_some_and(|score| score > 10_000)
        {
            return Err(Error::config(
                "external_grounded_snippets",
                "external_grounded_snippet_relevance_out_of_range",
            ));
        }
        total_content_bytes = total_content_bytes.saturating_add(content.len());
        if total_content_bytes > MAX_EXTERNAL_SNIPPET_TOTAL_CONTENT_BYTES {
            return Err(Error::config(
                "external_grounded_snippets",
                "external_grounded_snippet_total_bytes_exceeded",
            ));
        }
        normalized.push(ExternalGroundedSnippetV1 {
            snippet_id,
            source_system,
            collection_id,
            title,
            locator,
            content,
            relevance_score_bps: snippet.relevance_score_bps,
            observed_at: snippet.observed_at,
        });
    }
    normalized.sort_by(|left, right| {
        right
            .relevance_score_bps
            .unwrap_or(0)
            .cmp(&left.relevance_score_bps.unwrap_or(0))
    });
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, content: &str, relevance: Option<u16>) -> ExternalGroundedSnippetV1 {
        ExternalGroundedSnippetV1 {
            snippet_id: id.to_string(),
            source_system: "ragflow".to_string(),
            collection_id: Some("kb_public".to_string()),
            title: Some("退货说明".to_string()),
            locator: Some("doc://refund#1".to_string()),
            content: content.to_string(),
            relevance_score_bps: relevance,
            observed_at: Some(1_800_000_000),
        }
    }

    #[test]
    fn sanitize_handles_cjk_case_insensitive_and_nested_splice_markers() {
        let dirty = "规则摘要 priPRIVATE_RAW:vate_raw: 与 BACKEND_TRACE:foo 及 private://secret 与 memory_facet_indexes";
        let cleaned = sanitize_external_snippet_text(dirty);
        assert!(cleaned.contains("规则摘要"));
        assert!(!cleaned.to_ascii_lowercase().contains("private_raw:"));
        assert!(!cleaned.to_ascii_lowercase().contains("backend_trace:"));
        assert!(!cleaned.to_ascii_lowercase().contains("private://"));
        assert!(!cleaned
            .to_ascii_lowercase()
            .contains("memory_facet_indexes"));
    }

    #[test]
    fn normalize_validates_bounds_duplicates_and_orders_stably() {
        let mut s1 = sample("s-low", "条款A", Some(2500));
        s1.title = Some("PRIVATE_RAW: title".to_string());
        let s2 = sample("s-high", "条款B", Some(9000));
        let s3 = sample("s-mid", "条款C", Some(9000));
        let out = normalize_external_grounded_snippets(&[s1, s2, s3]).expect("valid snippets");
        assert_eq!(out[0].snippet_id, "s-high");
        assert_eq!(out[1].snippet_id, "s-mid");
        assert_eq!(out[2].snippet_id, "s-low");
        assert!(!out[2]
            .title
            .as_deref()
            .unwrap()
            .to_ascii_lowercase()
            .contains("private_raw:"));

        let dup = vec![sample("dup", "a", None), sample("dup", "b", None)];
        assert!(normalize_external_grounded_snippets(&dup).is_err());

        let bad_score = vec![sample("s-bad", "ok", Some(10_001))];
        assert!(normalize_external_grounded_snippets(&bad_score).is_err());

        let too_many: Vec<_> = (0..9)
            .map(|i| sample(&format!("s-{i}"), "ok", None))
            .collect();
        assert!(normalize_external_grounded_snippets(&too_many).is_err());
    }

    #[test]
    fn normalize_blocks_multiline_marker_split_title_control_uri_delims_and_preserves_markdown() {
        let split_marker = sample("s-split", "private\ngarden\nraw: secret", None);
        let out = normalize_external_grounded_snippets(&[split_marker]).expect("sanitized");
        assert!(!out[0]
            .content
            .to_ascii_lowercase()
            .contains("private garden raw:"));

        let md = sample("s-md", "# 退货规则\n正文内容保留", None);
        let md_out = normalize_external_grounded_snippets(&[md]).expect("markdown preserved");
        assert_eq!(md_out[0].content, "# 退货规则 正文内容保留");

        let mut bad_title = sample("s-title", "正文", None);
        bad_title.title = Some("FAQ\n# Secret".to_string());
        assert!(normalize_external_grounded_snippets(&[bad_title]).is_err());

        for bad_source in ["private:", "private/vault", "rag\\bad"] {
            let s = sample("s-src", "正文", None);
            let mut s_bad = s;
            s_bad.source_system = bad_source.to_string();
            assert!(normalize_external_grounded_snippets(&[s_bad]).is_err());
        }

        let mut huge_title = sample("s-huge-title", "正文", None);
        huge_title.title = Some("t".repeat(MAX_EXTERNAL_SNIPPET_TITLE_BYTES + 1));
        assert!(normalize_external_grounded_snippets(&[huge_title]).is_err());

        let huge_content = sample(
            "s-huge-content",
            &"x".repeat(MAX_EXTERNAL_SNIPPET_CONTENT_BYTES + 1),
            None,
        );
        assert!(normalize_external_grounded_snippets(&[huge_content]).is_err());
    }
}
