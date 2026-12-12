//! TUI search state — smart-case literal substring matching across
//! `RenderedDoc.lines`. Regex support is deferred to v2.

use std::{borrow::Cow, ops::Range};

use crate::layout::{Line, LineKind, RenderedDoc, Span};

#[derive(Debug, Clone)]
pub struct MatchPos {
    pub line_index: usize,
    pub byte_range: Range<usize>,
}

pub struct SearchState {
    /// The committed query string, retained so the match set can be rebuilt
    /// against new content after a live reload.
    pub query: String,
    pub matches: Vec<MatchPos>,
    pub current: Option<usize>,
}

impl SearchState {
    pub fn new(query: &str, doc: &RenderedDoc) -> Self {
        Self {
            query: query.to_string(),
            matches: find_all(query, doc),
            current: None,
        }
    }

    /// Rebuild the match set against `doc` from the retained query — used after
    /// a live reload — keeping focus on the match nearest the previously-current
    /// one so `n` / `N` resume roughly where the user was rather than snapping
    /// back to the top.
    pub fn rebuilt_for(&self, doc: &RenderedDoc) -> Self {
        let matches = find_all(&self.query, doc);
        let current = self
            .current
            .and_then(|i| self.matches.get(i))
            .and_then(|prev| nearest_match_index(&matches, prev));
        Self {
            query: self.query.clone(),
            matches,
            current,
        }
    }
}

/// Index of the first match at or after `anchor` in document order (line, then
/// byte offset), falling back to the last match when `anchor` sits past the end.
/// `None` only when there are no matches.
fn nearest_match_index(matches: &[MatchPos], anchor: &MatchPos) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let key = |m: &MatchPos| (m.line_index, m.byte_range.start);
    let a = key(anchor);
    Some(
        matches
            .iter()
            .position(|m| key(m) >= a)
            .unwrap_or(matches.len() - 1),
    )
}

/// Scan the document and return every match position (line index + byte range).
pub fn find_all(query: &str, doc: &RenderedDoc) -> Vec<MatchPos> {
    if query.is_empty() {
        return Vec::new();
    }
    let case_insensitive = !query.chars().any(|c| c.is_uppercase());
    let mut out = Vec::new();
    for (i, line) in doc.lines.iter().enumerate() {
        let haystack = line_text(line);
        find_in_line(&haystack, query, case_insensitive, i, &mut out);
    }
    out
}

fn line_text(line: &Line) -> Cow<'_, str> {
    if let LineKind::BodyImage { labels, .. } = &line.kind {
        return Cow::Borrowed(labels);
    }
    let mut s = String::new();
    for sp in &line.spans {
        match sp {
            Span::Text { content, .. } | Span::Link { content, .. } => s.push_str(content),
            Span::HeadingImage { .. } => {}
        }
    }
    Cow::Owned(s)
}

fn find_in_line(
    haystack: &str,
    needle: &str,
    case_insensitive: bool,
    line_index: usize,
    out: &mut Vec<MatchPos>,
) {
    if case_insensitive {
        let lower = haystack.to_lowercase();
        let nlow = needle.to_lowercase();
        // NOTE: for ASCII, to_lowercase preserves byte positions so match
        // offsets in `lower` map 1-to-1 to offsets in the original haystack.
        // For non-ASCII, to_lowercase can change byte lengths (e.g. 'Ä' → 'ä'
        // differs in byte length), so reported ranges may be off. This is a
        // known v1 limitation; revisit if snapshot tests reveal issues.
        find_all_offsets(&lower, &nlow, line_index, needle.len(), out);
    } else {
        find_all_offsets(haystack, needle, line_index, needle.len(), out);
    }
}

fn find_all_offsets(
    haystack: &str,
    needle: &str,
    line_index: usize,
    needle_len: usize,
    out: &mut Vec<MatchPos>,
) {
    let mut start = 0usize;
    while let Some(off) = haystack[start..].find(needle) {
        let abs = start + off;
        out.push(MatchPos {
            line_index,
            byte_range: abs..abs + needle_len,
        });
        start = abs + needle_len.max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Line, LineKind, RenderedDoc, Span, Style};

    fn doc_with(lines: &[&str]) -> RenderedDoc {
        RenderedDoc {
            lines: lines
                .iter()
                .map(|t| Line {
                    spans: vec![Span::Text {
                        content: (*t).into(),
                        style: Style::default(),
                    }],
                    kind: LineKind::Body,
                })
                .collect(),
            headings: vec![],
            images: vec![],
            metadata: None,
        }
    }

    #[test]
    fn smart_case_lowercase_query_is_case_insensitive() {
        let doc = doc_with(&["Hello World", "hello there"]);
        let m = find_all("hello", &doc);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].line_index, 0);
        assert_eq!(m[1].line_index, 1);
    }

    #[test]
    fn mixed_case_query_is_case_sensitive() {
        let doc = doc_with(&["Hello World", "hello there"]);
        let m = find_all("Hello", &doc);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].line_index, 0);
    }

    #[test]
    fn multiple_matches_on_same_line() {
        let doc = doc_with(&["foo bar foo baz foo"]);
        let m = find_all("foo", &doc);
        assert_eq!(m.len(), 3);
        // Byte ranges should cover 0..3, 8..11, 16..19.
        assert_eq!(m[0].byte_range, 0..3);
        assert_eq!(m[1].byte_range, 8..11);
        assert_eq!(m[2].byte_range, 16..19);
    }

    #[test]
    fn empty_query_returns_no_matches() {
        let doc = doc_with(&["anything"]);
        assert!(find_all("", &doc).is_empty());
    }

    #[test]
    fn finds_visible_mermaid_label() {
        let doc = crate::layout::build(
            "```mermaid\nflowchart LR\nA[Ready & set] --> B[Done]\n```",
            &crate::config::Config::default(),
            crate::theme::Theme::Dark.into(),
            true,
            None,
        );
        let matches = find_all("ready & set", &doc);
        assert_eq!(matches.len(), 1);
        assert!(matches!(
            doc.lines[matches[0].line_index].kind,
            LineKind::BodyImage { .. }
        ));
    }

    #[test]
    fn case_insensitive_byte_range_uses_original_needle_length() {
        // In case-insensitive mode we search a lowercased haystack but the
        // reported byte range must still refer to the original haystack.
        // For ASCII queries like this, lowercased and original positions align.
        let doc = doc_with(&["HELLO"]);
        let m = find_all("hello", &doc);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].byte_range, 0..5);
    }

    #[test]
    fn rebuilt_for_keeps_focus_near_previous_current() {
        // Three matches; focus the middle one, then reload against a doc where
        // a line was inserted above so the same text shifts down by one line.
        let before = doc_with(&["foo", "bar", "foo", "baz", "foo"]);
        let mut st = SearchState::new("foo", &before);
        assert_eq!(st.matches.len(), 3);
        st.current = Some(1); // the "foo" on line 2

        let after = doc_with(&["NEW", "foo", "bar", "foo", "baz", "foo"]);
        let rebuilt = st.rebuilt_for(&after);
        assert_eq!(rebuilt.matches.len(), 3);
        // The previously-current match now lives on line 3; focus follows it.
        let cur = rebuilt.current.expect("focus should be retained");
        assert_eq!(rebuilt.matches[cur].line_index, 3);
    }

    #[test]
    fn rebuilt_for_drops_focus_when_matches_disappear() {
        let before = doc_with(&["foo", "foo"]);
        let mut st = SearchState::new("foo", &before);
        st.current = Some(1);
        let after = doc_with(&["nothing here"]);
        let rebuilt = st.rebuilt_for(&after);
        assert!(rebuilt.matches.is_empty());
        assert_eq!(rebuilt.current, None);
    }

    #[test]
    fn rebuilt_for_with_no_prior_focus_stays_unfocused() {
        let before = doc_with(&["foo", "foo"]);
        let st = SearchState::new("foo", &before); // current is None
        let rebuilt = st.rebuilt_for(&before);
        assert_eq!(rebuilt.current, None);
    }
}
