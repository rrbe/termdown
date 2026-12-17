//! Scroll state + wrap cache for the TUI body.
//!
//! Logical lines are split into width-aware visual lines for display.

use std::ops::Range;

use crate::layout::{Line, LineKind, RenderedDoc, Span, TableCell};
use crate::render::{CellMetrics, CellSize, ImageFit, ImageScale};

/// Only text and image rows refer to the document. Text ranges are UTF-8
/// byte offsets into the same line text searched by SearchState.
#[derive(Debug, Clone)]
pub enum VisualLine {
    Text {
        line: usize,
        bytes: Range<usize>,
        indent: usize,
    },
    Table {
        line: usize,
        cells: Vec<TableCell>,
    },
    Image {
        line: usize,
        row: u16,
    },
    Metadata(MetadataVisualRow),
    MetadataGap,
}

impl VisualLine {
    pub fn logical(&self) -> Option<usize> {
        match self {
            Self::Text { line, .. } | Self::Table { line, .. } | Self::Image { line, .. } => {
                Some(*line)
            }
            Self::Metadata(_) | Self::MetadataGap => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataVisualRow {
    /// Single dim line when collapsed.
    Folded,
    /// Top border of the expanded box.
    ExpandedTop,
    /// `usize` is the index into `MetadataInfo.pairs` (or 0 when falling back).
    ExpandedField(usize),
    /// Bottom border of the expanded box.
    ExpandedBottom,
}

pub struct Viewport {
    pub top: usize,
    pub height: u16,
    pub width: u16,
    pub cell_pixels: CellMetrics,
    anchor: Option<VisualLine>,
    selected_heading: Option<usize>,
    visual_lines: Vec<VisualLine>,
    cached_area: Option<(CellSize, CellMetrics)>,
    cache_metadata_expanded: bool,
    cache_metadata_shown: bool,
}

impl Viewport {
    pub fn new(height: u16, width: u16) -> Self {
        Self {
            top: 0,
            height,
            width,
            cell_pixels: CellMetrics::default(),
            anchor: None,
            selected_heading: None,
            visual_lines: Vec::new(),
            cached_area: None,
            cache_metadata_expanded: false,
            cache_metadata_shown: false,
        }
    }

    fn area(&self) -> CellSize {
        CellSize {
            cols: self.width,
            rows: self.height,
        }
    }

    pub fn image(&self, doc: &RenderedDoc, index: usize) -> Option<(usize, u32, ImageFit)> {
        match doc.lines[index].kind {
            LineKind::BodyImage { image, .. } => {
                let img = &doc.images[image];
                let fit = self
                    .cell_pixels
                    .body_fit(img.px_width, img.px_height, self.area());
                Some((image, img.px_height, fit))
            }
            LineKind::Heading {
                level,
                image: Some(image),
            } => {
                let img = &doc.images[image];
                let height = img.px_height;
                let fit = if let Some(cell) = self.cell_pixels.heading {
                    cell.heading_fit(img, self.width, doc.heading_before_paragraph(index))
                } else {
                    let rows = match level {
                        1 => 6,
                        2 => 4,
                        _ => 3,
                    };
                    ImageFit {
                        offset_y: 0,
                        rows,
                        source_pixels_per_row: f64::from(height) / f64::from(rows),
                        scale: Some(ImageScale::Rows(rows)),
                    }
                };

                Some((image, height, fit))
            }
            _ => None,
        }
    }

    /// (Re)compute the wrap cache if dimensions, metadata visibility, or fold
    /// state have changed since the last call. `show_metadata` and `expanded` come
    /// from `Config.metadata` and `DocEntry.metadata_expanded` respectively.
    pub fn ensure_wrap(&mut self, doc: &RenderedDoc, show_metadata: bool, expanded: bool) {
        let area = self.area();
        if self.cached_area == Some((area, self.cell_pixels))
            && self.cache_metadata_expanded == expanded
            && self.cache_metadata_shown == show_metadata
            && !self.visual_lines.is_empty()
        {
            return;
        }

        let mut lines = Vec::with_capacity(doc.lines.len());
        if show_metadata {
            if let Some(meta) = &doc.metadata {
                metadata_visual_lines(&mut lines, meta, expanded);
            }
        }
        let metadata_rows = lines.len();
        self.wrap_all(doc, &mut lines);
        self.visual_lines = lines;
        self.cached_area = Some((area, self.cell_pixels));
        self.cache_metadata_expanded = expanded;
        self.cache_metadata_shown = show_metadata;
        let top = match &self.anchor {
            Some(VisualLine::Metadata(_) | VisualLine::MetadataGap) => {
                self.top.min(metadata_rows.saturating_sub(1))
            }
            Some(VisualLine::Text { line, bytes, .. }) => {
                self.row_at(*line, bytes.start, 0).unwrap_or(self.top)
            }
            Some(VisualLine::Table { line, cells }) => {
                let byte = cells
                    .iter()
                    .find(|cell| !cell.bytes.is_empty())
                    .map_or(0, |cell| cell.bytes.start);
                self.row_at(*line, byte, 0).unwrap_or(self.top)
            }
            Some(VisualLine::Image { line, row }) => {
                self.row_at(*line, 0, *row).unwrap_or(self.top)
            }
            None => 0,
        };
        let target = self
            .selected_heading
            .and_then(|line| self.visual_line_for_logical(line));
        self.top = target.unwrap_or(top).min(self.max_top());
    }

    pub fn invalidate_wrap(&mut self) {
        self.cached_area = None;
        self.selected_heading = None;
    }

    fn max_top(&self) -> usize {
        self.visual_lines.len().saturating_sub(self.height as usize)
    }

    pub fn set_top(&mut self, top: usize) {
        self.top = top.min(self.max_top());
        self.anchor = self.visual_lines.get(self.top).cloned();
        self.selected_heading = None;
    }

    pub fn scroll_by(&mut self, delta: i32) {
        let top = self
            .top
            .saturating_add_signed(delta as isize)
            .min(self.max_top());
        if top != self.top {
            self.set_top(top);
        }
    }

    /// Keep a body image fully visible on at least one page as we scroll past it.
    pub fn scroll_page(&mut self, doc: &RenderedDoc, delta: i32) {
        let before = self.top;
        self.scroll_by(delta);
        let edge = if delta > 0 {
            self.visible().first()
        } else {
            self.visible().last()
        };

        let Some(VisualLine::Image { line, .. }) = edge else {
            return;
        };
        if !matches!(doc.lines[*line].kind, LineKind::BodyImage { .. }) {
            return;
        }
        let range = self.rows_for_line(*line);
        let start = range.start;
        let earliest_top = range.end.saturating_sub(usize::from(self.height));

        if delta > 0 && before < earliest_top && self.top > start {
            self.set_top(start);
        } else if delta < 0 && before > start && self.top < earliest_top {
            self.set_top(earliest_top);
        }
    }

    pub fn visible(&self) -> &[VisualLine] {
        let end = (self.top + self.height as usize).min(self.visual_lines.len());
        &self.visual_lines[self.top..end]
    }

    pub fn total_visual_lines(&self) -> usize {
        self.visual_lines.len()
    }

    // Metadata precedes all logical lines. Hidden separators leave gaps in
    // the indices, but rows belonging to a logical line are always contiguous.
    fn rows_for_line(&self, logical: usize) -> Range<usize> {
        let start = self
            .visual_lines
            .partition_point(|row| row.logical() < Some(logical));
        let count =
            self.visual_lines[start..].partition_point(|row| row.logical() == Some(logical));
        start..start + count
    }

    pub fn visual_line_for_logical(&self, logical: usize) -> Option<usize> {
        self.rows_for_line(logical).next()
    }

    fn row_at(&self, logical: usize, byte: usize, image_row: u16) -> Option<usize> {
        let rows = self.rows_for_line(logical);
        if rows.is_empty() {
            return None;
        }
        // A wrapped table row has one disjoint byte range per column.
        if matches!(self.visual_lines[rows.start], VisualLine::Table { .. }) {
            let offset = self.visual_lines[rows.clone()].iter().position(|row| {
                matches!(row, VisualLine::Table { cells, .. }
                    if cells.iter().any(|cell| cell.bytes.contains(&byte)))
            });
            return Some(rows.start + offset.unwrap_or(0));
        }
        let count = self.visual_lines[rows.clone()].partition_point(|row| match row {
            VisualLine::Text { bytes, .. } => bytes.start <= byte,
            VisualLine::Image { row, .. } => *row <= image_row,
            _ => false,
        });
        Some(rows.start + count - 1)
    }

    pub fn center_on_match(&mut self, logical: usize, byte: usize) {
        if let Some(row) = self.row_at(logical, byte, 0) {
            let height = usize::from(self.height);
            let mut offset = height / 3;
            if matches!(self.visual_lines[row], VisualLine::Image { .. }) {
                offset = offset.min(height.saturating_sub(self.rows_for_line(logical).len()));
            }
            self.set_top(row.saturating_sub(offset));
        }
    }

    pub fn top_logical(&self) -> Option<usize> {
        self.visual_lines.get(self.top)?.logical()
    }

    /// A wrapped link appears once. An image link is selectable whenever
    /// any part of the image is on screen, including a cropped slice.
    pub fn visible_links(&self, doc: &RenderedDoc) -> Vec<(String, String)> {
        let mut links = Vec::new();
        for group in self.visible().chunk_by(|a, b| a.logical() == b.logical()) {
            let Some(line) = group[0].logical() else {
                continue;
            };
            let mut start = 0;
            for spans in doc.lines[line].spans.chunk_by(Span::same_link) {
                let end = start + spans.iter().map(|s| s.content().len()).sum::<usize>();
                if let Span::Link { url, .. } = &spans[0] {
                    let overlaps = |bytes: &Range<usize>| {
                        if start == end {
                            (bytes.start..=bytes.end).contains(&start)
                        } else {
                            start < bytes.end && end > bytes.start
                        }
                    };
                    if group.iter().any(|row| match row {
                        VisualLine::Text { bytes, .. } => overlaps(bytes),
                        VisualLine::Table { cells, .. } => {
                            cells.iter().any(|cell| overlaps(&cell.bytes))
                        }
                        _ => true,
                    }) {
                        let label = spans.iter().map(Span::content).collect();
                        links.push((label, url.to_string()));
                    }
                }
                start = end;
            }
        }
        links
    }

    pub fn heading_position(&self) -> Option<usize> {
        self.selected_heading.or_else(|| self.top_logical())
    }

    fn jump_to_heading(&mut self, line: usize) {
        if let Some(row) = self.visual_line_for_logical(line) {
            self.set_top(row);
            self.selected_heading = Some(line);
        }
    }

    pub fn jump_to_next_heading(&mut self, doc: &RenderedDoc) {
        let current = self.heading_position();
        let next = doc
            .headings
            .partition_point(|h| Some(h.line_index) <= current);
        if let Some(heading) = doc.headings.get(next) {
            self.jump_to_heading(heading.line_index);
        }
    }

    pub fn jump_to_prev_heading(&mut self, doc: &RenderedDoc) {
        let current = self.heading_position();
        let end = doc
            .headings
            .partition_point(|h| Some(h.line_index) < current);
        if let Some(heading) = doc.headings[..end].last() {
            self.jump_to_heading(heading.line_index);
        }
    }

    fn wrap_all(&self, doc: &RenderedDoc, out: &mut Vec<VisualLine>) {
        use unicode_segmentation::UnicodeSegmentation;
        use unicode_width::UnicodeWidthStr;

        let width = usize::from(self.width);
        for (line, logical) in doc.display_lines(self.cell_pixels.heading, self.width) {
            if let Some((_, _, fit)) = self.image(doc, line) {
                out.extend((0..fit.rows).map(|row| VisualLine::Image { line, row }));
                continue;
            }
            let indent = match logical.kind {
                LineKind::BlockQuote { depth } => {
                    (usize::from(depth) * 3).min(width.saturating_sub(2))
                }
                _ => 0,
            };
            let width = width - indent;
            let text = logical.text();
            let mut start = 0;
            if width > 0 && text.width() > width {
                if wrap_table(out, line, logical, &text, width) {
                    continue;
                }
                if matches!(
                    logical.kind,
                    LineKind::Body
                        | LineKind::ListItem { .. }
                        | LineKind::Heading { .. }
                        | LineKind::BlockQuote { .. }
                ) {
                    logical.wrap_text(&text, width, true, |padding, bytes| {
                        out.push(VisualLine::Text {
                            line,
                            bytes,
                            indent: indent + padding,
                        });
                    });
                    continue;
                }
                let mut used = 0;
                for (i, glyph) in text.grapheme_indices(true) {
                    let cells = glyph.width();
                    if used + cells > width && i > start {
                        out.push(VisualLine::Text {
                            line,
                            bytes: start..i,
                            indent,
                        });
                        start = i;
                        used = 0;
                    }
                    used += cells;
                }
            }
            out.push(VisualLine::Text {
                line,
                bytes: start..text.len(),
                indent,
            });
        }
    }
}

/// Leave short columns at their natural widths and share the remaining
/// space among longer ones. Below two cells per column, wrap as plain text.
fn wrap_table(
    out: &mut Vec<VisualLine>,
    line: usize,
    logical: &Line,
    text: &str,
    width: usize,
) -> bool {
    let LineKind::Table { cells, divider } = &logical.kind else {
        return false;
    };
    let mut available = width.saturating_sub(3 * cells.len().saturating_sub(1));
    if available < 2 * cells.len() {
        return false;
    }
    let mut order: Vec<_> = (0..cells.len()).collect();
    order.sort_by_key(|&i| cells[i].width);
    let mut columns = cells.to_vec();
    for (n, i) in order.into_iter().enumerate() {
        let column = &mut columns[i];
        column.width = column.width.min(available / (cells.len() - n));
        available -= column.width;
    }

    // Split each column independently, retaining offsets into the original row.
    let blank: Vec<_> = columns
        .iter()
        .map(|cell| TableCell {
            width: cell.width,
            bytes: cell.bytes.end..cell.bytes.end,
        })
        .collect();
    let mut rows = vec![blank.clone()];
    for (index, column) in columns.iter().enumerate() {
        let start = column.bytes.start;
        if *divider {
            rows[0][index].bytes = start..start + column.width * '─'.len_utf8();
            continue;
        }
        let mut row = 0;
        logical.wrap_text(
            &text[column.bytes.clone()],
            column.width,
            true,
            |_, bytes| {
                if row == rows.len() {
                    rows.push(blank.clone());
                }
                rows[row][index].bytes = start + bytes.start..start + bytes.end;
                row += 1;
            },
        );
    }
    out.extend(
        rows.into_iter()
            .map(|cells| VisualLine::Table { line, cells }),
    );
    true
}

fn metadata_visual_lines(
    out: &mut Vec<VisualLine>,
    meta: &crate::frontmatter::MetadataInfo,
    expanded: bool,
) {
    use VisualLine::Metadata;
    if expanded {
        out.push(Metadata(MetadataVisualRow::ExpandedTop));
        for index in 0..meta.pairs.len().max(1) {
            out.push(Metadata(MetadataVisualRow::ExpandedField(index)));
        }
        out.push(Metadata(MetadataVisualRow::ExpandedBottom));
    } else {
        out.push(Metadata(MetadataVisualRow::Folded));
    }
    out.push(VisualLine::MetadataGap);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Line, LineKind, Span, Style};

    fn make_doc(n: usize) -> RenderedDoc {
        let lines = (0..n)
            .map(|i| Line {
                spans: vec![Span::Text {
                    content: format!("line {i}"),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            })
            .collect();
        RenderedDoc {
            lines,
            headings: vec![],
            images: vec![],
            metadata: None,
        }
    }

    #[test]
    fn wrapped_link_labels_are_selected_once_and_only_when_visible() {
        let doc = crate::layout::build(
            "[ab**cd**ef](x.md)[**gh**](x.md)",
            &crate::config::Config::default(),
            crate::theme::Theme::Dark.into(),
            false,
            None,
        );
        let mut view = Viewport::new(2, 3);
        view.ensure_wrap(&doc, false, false);
        let first = ("abcdef".to_owned(), "x.md".to_owned());
        assert_eq!(view.visible_links(&doc), std::slice::from_ref(&first));
        view.scroll_by(1);
        assert_eq!(
            view.visible_links(&doc),
            [first, ("gh".to_owned(), "x.md".to_owned())]
        );
    }

    #[test]
    fn scroll_respects_bounds() {
        let doc = make_doc(10);
        let mut vp = Viewport::new(4, 40);
        vp.ensure_wrap(&doc, false, false);

        assert_eq!(vp.top, 0);
        vp.scroll_by(-3);
        assert_eq!(vp.top, 0, "negative delta should clamp at 0");

        vp.scroll_by(100);
        assert_eq!(
            vp.top, 6,
            "positive delta should clamp at total - height (10 - 4)"
        );
        assert_eq!(vp.visible().len(), 4);
    }

    #[test]
    fn empty_doc_visible_is_empty() {
        let doc = make_doc(0);
        let mut vp = Viewport::new(4, 40);
        vp.ensure_wrap(&doc, false, false);
        assert!(vp.visible().is_empty());
        assert_eq!(vp.total_visual_lines(), 0);
    }

    #[test]
    fn top_logical_round_trips_with_visual_line_for_logical() {
        let doc = make_doc(10);
        let mut vp = Viewport::new(4, 40);
        vp.ensure_wrap(&doc, false, false);
        // Short lines: one visual row per logical line, so top == logical here.
        vp.scroll_by(3);
        let logical = vp.top_logical().expect("top row maps to a logical line");
        assert_eq!(logical, 3);
        assert_eq!(vp.visual_line_for_logical(logical), Some(vp.top));
    }

    #[test]
    fn top_logical_is_none_on_empty_doc() {
        let doc = make_doc(0);
        let mut vp = Viewport::new(4, 40);
        vp.ensure_wrap(&doc, false, false);
        assert_eq!(vp.top_logical(), None);
    }

    #[test]
    fn height_exceeds_total_shows_all() {
        let doc = make_doc(3);
        let mut vp = Viewport::new(10, 40);
        vp.ensure_wrap(&doc, false, false);
        assert_eq!(vp.visible().len(), 3);
        // max_top = total - height = 3 - 10 = 0 (saturating)
        vp.scroll_by(100);
        assert_eq!(vp.top, 0);
    }

    #[test]
    fn heading_jump_moves_to_heading_line() {
        use crate::layout::{HeadingEntry, Line, LineKind, Span, Style};

        let lines: Vec<Line> = (0..10)
            .map(|i| Line {
                spans: vec![Span::Text {
                    content: format!("row {i}"),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            })
            .collect();
        let headings = vec![
            HeadingEntry {
                level: 1,
                line_index: 3,
            },
            HeadingEntry {
                level: 1,
                line_index: 7,
            },
        ];
        let doc = RenderedDoc {
            lines,
            headings,
            images: vec![],
            metadata: None,
        };
        let mut vp = Viewport::new(3, 40);
        vp.ensure_wrap(&doc, false, false);

        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 3);

        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 7);

        vp.jump_to_prev_heading(&doc);
        assert_eq!(vp.top, 3);
    }

    #[test]
    fn heading_jump_accounts_for_metadata_rows() {
        use crate::frontmatter::{MetadataInfo, MetadataKind};
        use crate::layout::{HeadingEntry, Line, LineKind, Span, Style};

        // A doc whose very first body line (logical 0) is a heading, preceded
        // by a shown frontmatter block. The folded metadata occupies visual
        // rows 0 (summary) + 1 (trailing blank), so the heading at logical 0
        // lands on visual row 2 — jumps must resolve to the real heading, not
        // a metadata row that also (formerly) carried logical_index 0.
        let lines: Vec<Line> = (0..5)
            .map(|i| Line {
                spans: vec![Span::Text {
                    content: format!("row {i}"),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            })
            .collect();
        let headings = vec![
            HeadingEntry {
                level: 1,
                line_index: 0,
            },
            HeadingEntry {
                level: 1,
                line_index: 3,
            },
        ];
        let doc = RenderedDoc {
            lines,
            headings,
            images: vec![],
            metadata: Some(MetadataInfo {
                kind: MetadataKind::Yaml,
                pairs: vec![("title".into(), "T".into())],
                fallback_oneline: String::new(),
            }),
        };
        let mut vp = Viewport::new(3, 40);
        vp.ensure_wrap(&doc, true, false);

        // Two metadata visual rows precede the body.
        assert!(matches!(
            vp.visual_lines[0],
            VisualLine::Metadata(MetadataVisualRow::Folded)
        ));
        assert_eq!(vp.visual_lines[0].logical(), None);

        // From the metadata top row, "next heading" finds the first heading
        // (logical 0), which sits at visual row 2.
        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 2);

        // Heading B is on row 5, within the last full page starting at row 4.
        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 4);

        // Prev from a metadata top row is a no-op (nothing above).
        vp.set_top(0);
        vp.jump_to_prev_heading(&doc);
        assert_eq!(vp.top, 0);
    }

    #[test]
    fn heading_jump_no_op_when_nothing_in_direction() {
        use crate::layout::{HeadingEntry, Line, LineKind, Span, Style};
        let lines = (0..5)
            .map(|i| Line {
                spans: vec![Span::Text {
                    content: format!("r{i}"),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            })
            .collect();
        let headings = vec![HeadingEntry {
            level: 1,
            line_index: 2,
        }];
        let doc = RenderedDoc {
            lines,
            headings,
            images: vec![],
            metadata: None,
        };
        let mut vp = Viewport::new(3, 40);
        vp.ensure_wrap(&doc, false, false);
        vp.set_top(2);

        // No heading after the current heading.
        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 2);

        // No heading before line 0 — expect top unchanged.
        vp.set_top(0);
        vp.jump_to_prev_heading(&doc);
        assert_eq!(vp.top, 0);
    }

    #[test]
    fn wrap_splits_long_body_line() {
        use crate::layout::{Line, LineKind, Span, Style};
        let doc = RenderedDoc {
            lines: vec![Line {
                spans: vec![Span::Text {
                    content: "alpha beta gamma delta epsilon zeta eta theta".into(),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            }],
            headings: vec![],
            images: vec![],
            metadata: None,
        };
        let mut vp = Viewport::new(10, 20);
        vp.ensure_wrap(&doc, false, false);
        assert!(
            vp.total_visual_lines() > 1,
            "expected multiple visual lines"
        );
    }

    #[test]
    fn links_in_wrapped_table_cells_follow_the_visible_rows() {
        let doc = crate::layout::build(
            "| Name | Value |\n|---|---|\n| [A](a.md) | 12345678901234567890[tail](b.md) |",
            &crate::config::Config::default(),
            crate::theme::Theme::Dark.into(),
            false,
            None,
        );
        let mut vp = Viewport::new(1, 16);
        vp.ensure_wrap(&doc, false, false);
        let row = doc.lines.last().unwrap().text();
        vp.center_on_match(2, row.find("tail").unwrap());
        assert_eq!(vp.visible_links(&doc), [("tail".into(), "b.md".into())]);
        vp.center_on_match(2, 0);
        assert_eq!(vp.visible_links(&doc), [("A".into(), "a.md".into())]);
    }

    #[test]
    fn wrap_cjk_accounts_for_double_width() {
        use crate::layout::{Line, LineKind, Span, Style};
        // 10 CJK characters = 20 columns of display width.
        let content: String = "你好世界测试内容断行示例".into(); // 12 chars * 2 = 24 cols
        let doc = RenderedDoc {
            lines: vec![Line {
                spans: vec![Span::Text {
                    content: content.clone(),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            }],
            headings: vec![],
            images: vec![],
            metadata: None,
        };
        let mut vp = Viewport::new(10, 20);
        vp.ensure_wrap(&doc, false, false);
        // With max width 20 cols, 24 cols should split into 2 visual lines.
        assert!(
            vp.total_visual_lines() >= 2,
            "CJK content should wrap across lines"
        );
    }
}
