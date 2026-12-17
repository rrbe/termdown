//! TUI search state — smart-case literal substring matching across
//! `RenderedDoc.lines`. Regex support is deferred to v2.

use std::ops::Range;

use crate::layout::RenderedDoc;

#[derive(Debug, Clone)]
pub struct MatchPos {
    pub line_index: usize,
    pub byte_range: Range<usize>,
}

pub struct SearchState {
    /// The committed query string, retained so the match set can be rebuilt
    /// against new content after a live reload.
    query: String,
    matches: Vec<MatchPos>,
    current: Option<usize>,
}

pub(super) struct VisibleMatch {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) is_current: bool,
}

impl SearchState {
    pub(super) fn jump_from(&mut self, line: usize, reverse: bool) -> Option<&MatchPos> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let index = if reverse {
            let end = self.matches.partition_point(|m| m.line_index <= line);
            end.checked_sub(1).unwrap_or(len - 1)
        } else {
            self.matches.partition_point(|m| m.line_index < line) % len
        };
        self.current = Some(index);
        self.matches.get(index)
    }

    pub(super) fn advance(&mut self, delta: i32) -> Option<&MatchPos> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let index =
            (self.current.unwrap_or(0) as isize + delta as isize).rem_euclid(len as isize) as usize;
        self.current = Some(index);
        self.matches.get(index)
    }

    /// Matches are non-overlapping and sorted by line, then byte offset.
    pub(super) fn visible_matches(
        &self,
        line: usize,
        bytes: &Range<usize>,
    ) -> impl Iterator<Item = VisibleMatch> + '_ {
        let first = self
            .matches
            .partition_point(|m| (m.line_index, m.byte_range.end) <= (line, bytes.start));
        let end = bytes.end;
        self.matches[first..]
            .iter()
            .take_while(move |m| m.line_index == line && m.byte_range.start < end)
            .enumerate()
            .map(move |(i, m)| VisibleMatch {
                start: m.byte_range.start,
                end: m.byte_range.end,
                is_current: self.current == Some(first + i),
            })
    }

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
            .partition_point(|m| key(m) < a)
            .min(matches.len() - 1),
    )
}

/// Scan the document and return every match position (line index + byte range).
fn find_all(query: &str, doc: &RenderedDoc) -> Vec<MatchPos> {
    if query.is_empty() {
        return Vec::new();
    }
    let case_insensitive = !query.chars().any(|c| c.is_uppercase());
    let needle = if case_insensitive {
        query.to_lowercase()
    } else {
        query.to_string()
    };
    let mut out = Vec::new();
    for (line_index, line) in doc.lines.iter().enumerate() {
        let text = line.text();
        let lower;
        let haystack = if case_insensitive {
            lower = text.to_lowercase();
            lower.as_str()
        } else {
            &text
        };
        let needs_mapping = case_insensitive && !text.is_ascii() && haystack != text;
        let mut original_bytes = lowercase_byte_map(&text);
        for (start, _) in haystack.match_indices(&needle) {
            let end = start + needle.len();
            let byte_range = if needs_mapping {
                original_bytes(start).start..original_bytes(end - 1).end
            } else {
                start..end
            };
            out.push(MatchPos {
                line_index,
                byte_range,
            });
        }
    }
    out
}

/// Unicode lowercasing can expand or shrink a character. Walk the original
/// once as matches arrive in order, mapping both ends to whole characters.
fn lowercase_byte_map(text: &str) -> impl FnMut(usize) -> Range<usize> + '_ {
    let mut chars = text.char_indices();
    let mut folded_end = 0;
    let mut original = 0..0;
    move |byte| {
        while folded_end <= byte {
            let (i, ch) = chars.next().expect("match inside lowercased line");
            folded_end += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            original = i..i + ch.len_utf8();
        }
        original.clone()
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
                    quote_depth: 0,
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
    fn lowercase_matches_use_original_utf8_offsets() {
        let text = "İK Foo";
        let doc = doc_with(&[text]);
        for (query, expected) in [("i", "İ"), ("k", "K"), ("foo", "Foo")] {
            let m = find_all(query, &doc);
            assert_eq!(&text[m[0].byte_range.clone()], expected);
        }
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
    fn matching_rows_include_overlaps_and_keep_the_current_match() {
        let doc = doc_with(&["foo", "foo bar foo baz foo", "foo"]);
        let mut state = SearchState::new("foo", &doc);
        assert_eq!(state.jump_from(1, false).unwrap().byte_range, 0..3);
        state.advance(1);
        let visible: Vec<_> = state.visible_matches(1, &(2..16)).collect();
        assert_eq!(visible.len(), 2);
        assert!(!visible[0].is_current);
        assert!(visible[1].is_current);
        assert_eq!(visible[1].start, 8);
        assert_eq!(state.visible_matches(1, &(3..8)).count(), 0);
        assert_eq!(state.jump_from(1, true).unwrap().byte_range, 16..19);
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
            crate::layout::Output::Tui,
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
