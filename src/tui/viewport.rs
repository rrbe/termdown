//! Scroll state + wrap cache for the TUI body.
//!
//! Logical lines are split into width-aware visual lines for display.

use crate::layout::{Line, LineKind, RenderedDoc, Span};
use crate::render::{CellMetrics, CellSize, ImageFit, ImageScale};

/// Sentinel `logical_index` for VisualLines that don't map to any `doc.lines`
/// entry — the metadata block's rows and its trailing blank. Using `usize::MAX`
/// (no real line ever reaches it) keeps logical→visual lookups used by search
/// and heading navigation from matching real line 0.
pub const NO_LOGICAL: usize = usize::MAX;

/// A wrapped visual line, pointing back to a logical `Line` and the byte
/// range of its content that this visual slice covers.
#[derive(Debug, Clone)]
pub struct VisualLine {
    pub logical_index: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    /// Row offset inside an image, zero for text.
    pub image_row: u16,
    /// Set on rows that visualize the document's frontmatter metadata block.
    /// `logical_index` is [`NO_LOGICAL`] for these rows — `draw()` consults
    /// `doc.metadata` instead.
    pub metadata_row: Option<MetadataVisualRow>,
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

    pub fn diagram_fit(&self, width: u32, height: u32) -> ImageFit {
        self.cell_pixels
            .diagram
            .unwrap_or_default()
            .fit(width, height, self.area())
    }

    pub fn heading_width(&self) -> Option<u32> {
        self.cell_pixels
            .heading
            .map(|cell| cell.width_for(self.width))
    }

    pub fn image(&self, doc: &RenderedDoc, index: usize) -> Option<(u32, u32, ImageFit)> {
        let line = doc.lines.get(index)?;
        match line.kind {
            LineKind::Mermaid {
                id, width, height, ..
            } => Some((id, height, self.diagram_fit(width, height))),
            LineKind::Heading {
                level,
                id: Some(id),
            } => {
                let img = doc.image(id)?;
                let height = img.height_at_width(self.heading_width().unwrap_or(img.px_width));
                let fit = if let Some(cell) = self.cell_pixels.heading {
                    cell.heading_fit(height, doc.heading_before_paragraph(index))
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
                Some((id, height, fit))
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
        let mut lines = Vec::new();
        if show_metadata {
            if let Some(meta) = &doc.metadata {
                lines.extend(metadata_visual_lines(meta, expanded));
            }
        }
        let metadata_rows = lines.len();
        lines.extend(wrap_all(doc, self));
        self.visual_lines = lines;
        self.cached_area = Some((area, self.cell_pixels));
        self.cache_metadata_expanded = expanded;
        self.cache_metadata_shown = show_metadata;
        let top = match &self.anchor {
            Some(row) if row.logical_index == NO_LOGICAL => {
                self.top.min(metadata_rows.saturating_sub(1))
            }
            Some(row) => self
                .row_at(row.logical_index, row.byte_start, row.image_row)
                .unwrap_or(self.top),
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

    /// Keep a diagram fully visible on at least one page as we scroll past it.
    pub fn scroll_page(&mut self, doc: &RenderedDoc, delta: i32) {
        let before = self.top;
        self.scroll_by(delta);
        let edge = if delta > 0 {
            self.visible().first()
        } else {
            self.visible().last()
        };
        let Some(edge) = edge else {
            return;
        };
        let logical = edge.logical_index;
        let Some(Line {
            kind: LineKind::Mermaid { width, height, .. },
            ..
        }) = doc.lines.get(logical)
        else {
            return;
        };
        let start = self
            .visual_line_for_logical(logical)
            .expect("diagram at viewport edge has a visual row");
        let rows = usize::from(self.diagram_fit(*width, *height).rows);
        let earliest_top = (start + rows).saturating_sub(usize::from(self.height));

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

    /// Find the first `VisualLine` index whose logical_index matches the
    /// given logical line (the first visual row of that logical).
    pub fn visual_line_for_logical(&self, logical: usize) -> Option<usize> {
        self.visual_lines
            .iter()
            .position(|vl| vl.logical_index == logical)
    }

    pub fn row_at(&self, logical: usize, byte: usize, image_row: u16) -> Option<usize> {
        let first = self.visual_line_for_logical(logical)?;
        let offset = self.visual_lines[first + 1..]
            .iter()
            .take_while(|row| {
                row.logical_index == logical && row.byte_start <= byte && row.image_row <= image_row
            })
            .count();
        Some(first + offset)
    }

    /// Logical index of the line currently at the top of the viewport, or
    /// `None` when that row is a metadata/sentinel row ([`NO_LOGICAL`]).
    pub fn top_logical(&self) -> Option<usize> {
        self.visual_lines
            .get(self.top)
            .map(|vl| vl.logical_index)
            .filter(|&l| l != NO_LOGICAL)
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
        if let Some(h) = doc
            .headings
            .iter()
            .find(|h| current.is_none_or(|line| h.line_index > line))
        {
            self.jump_to_heading(h.line_index);
        }
    }

    pub fn jump_to_prev_heading(&mut self, doc: &RenderedDoc) {
        let current = self.heading_position();
        if let Some(h) = doc
            .headings
            .iter()
            .rev()
            .find(|h| current.is_some_and(|line| h.line_index < line))
        {
            self.jump_to_heading(h.line_index);
        }
    }
}

/// Build the VisualLines that visualize a document's frontmatter at the top
/// of the viewport. One row when folded, top-border + N-field + bottom-border
/// when expanded. When the heuristic produced no pairs, expanded still emits
/// a single field row carrying the fallback string.
fn metadata_visual_lines(
    meta: &crate::frontmatter::MetadataInfo,
    expanded: bool,
) -> Vec<VisualLine> {
    // All metadata rows carry the sentinel logical index — they don't map to
    // any `doc.lines` entry. See [`NO_LOGICAL`].
    let row = |metadata_row: Option<MetadataVisualRow>| VisualLine {
        logical_index: NO_LOGICAL,
        byte_start: 0,
        byte_end: 0,
        image_row: 0,
        metadata_row,
    };

    let mut out = Vec::new();
    if !expanded {
        out.push(row(Some(MetadataVisualRow::Folded)));
    } else {
        let row_count = if meta.has_pairs() {
            meta.pairs.len()
        } else {
            1
        };
        out.reserve(row_count + 2);
        out.push(row(Some(MetadataVisualRow::ExpandedTop)));
        for i in 0..row_count {
            out.push(row(Some(MetadataVisualRow::ExpandedField(i))));
        }
        out.push(row(Some(MetadataVisualRow::ExpandedBottom)));
    }
    out.push(row(None));
    out
}

fn wrap_all(doc: &RenderedDoc, viewport: &Viewport) -> Vec<VisualLine> {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

    let max = usize::from(viewport.width);

    let mut out = Vec::with_capacity(doc.lines.len());
    for (li, line) in doc.display_lines(viewport.cell_pixels.heading, viewport.width) {
        // Reserve the same row count used by the graphics placements.
        if let Some((_, _, fit)) = viewport.image(doc, li) {
            for image_row in 0..fit.rows {
                out.push(VisualLine {
                    logical_index: li,
                    byte_start: 0,
                    byte_end: 0,
                    image_row,
                    metadata_row: None,
                });
            }
            continue;
        }
        match line.kind {
            LineKind::Blank
            | LineKind::BeforeH3
            | LineKind::HeadingGap
            | LineKind::Heading { .. }
            | LineKind::HorizontalRule
            | LineKind::Table => {
                out.push(VisualLine {
                    logical_index: li,
                    byte_start: 0,
                    byte_end: line_byte_len(line),
                    image_row: 0,
                    metadata_row: None,
                });
                continue;
            }
            _ => {}
        }

        // Flatten text content for wrapping. Link content is treated as plain
        // text; HeadingImage contributes nothing.
        let text: String = line
            .spans
            .iter()
            .filter_map(|s| match s {
                crate::layout::Span::Text { content, .. }
                | crate::layout::Span::Link { content, .. } => Some(content.as_str()),
                crate::layout::Span::HeadingImage { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("");

        if max == 0 || UnicodeWidthStr::width(text.as_str()) <= max {
            out.push(VisualLine {
                logical_index: li,
                byte_start: 0,
                byte_end: text.len(),
                image_row: 0,
                metadata_row: None,
            });
            continue;
        }

        // Width-aware break: accumulate per-char display width, break when
        // next char would exceed `max`. Break at character boundaries (no
        // word-wrap awareness in v1 — simplest correct behavior).
        let mut byte_start = 0usize;
        let mut cur_width = 0usize;
        let mut cur_byte = 0usize;
        for (i, ch) in text.char_indices() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if cur_width + cw > max && cur_byte > byte_start {
                out.push(VisualLine {
                    logical_index: li,
                    byte_start,
                    byte_end: cur_byte,
                    image_row: 0,
                    metadata_row: None,
                });
                byte_start = cur_byte;
                cur_width = 0;
            }
            cur_byte = i + ch.len_utf8();
            cur_width += cw;
        }
        // Flush tail.
        if byte_start < text.len() {
            out.push(VisualLine {
                logical_index: li,
                byte_start,
                byte_end: text.len(),
                image_row: 0,
                metadata_row: None,
            });
        } else if text.is_empty() {
            // Empty logical line (e.g. a `Body` with no content) — emit one empty visual.
            out.push(VisualLine {
                logical_index: li,
                byte_start: 0,
                byte_end: 0,
                image_row: 0,
                metadata_row: None,
            });
        }
    }
    out
}

fn line_byte_len(line: &Line) -> usize {
    line.spans
        .iter()
        .map(|s| match s {
            Span::Text { content, .. } | Span::Link { content, .. } => content.len(),
            Span::HeadingImage { .. } => 0,
        })
        .sum()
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
                text: "A".into(),
                line_index: 3,
            },
            HeadingEntry {
                level: 1,
                text: "B".into(),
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
                text: "A".into(),
                line_index: 0,
            },
            HeadingEntry {
                level: 1,
                text: "B".into(),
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
            vp.visual_lines[0].metadata_row,
            Some(MetadataVisualRow::Folded)
        ));
        assert_eq!(vp.visual_lines[0].logical_index, NO_LOGICAL);

        // From the metadata top row, "next heading" finds the first heading
        // (logical 0), which sits at visual row 2.
        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 2);

        // Heading B is on row 5, within the last full page starting at row 4.
        vp.jump_to_next_heading(&doc);
        assert_eq!(vp.top, 4);

        // Prev from a metadata/sentinel top row is a no-op (nothing above).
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
            text: "A".into(),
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
    fn wrap_leaves_table_lines_intact() {
        use crate::layout::{Line, LineKind, Span, Style};
        let doc = RenderedDoc {
            lines: vec![Line {
                spans: vec![Span::Text {
                    content: "col1 | col2 | col3 | col4 | col5 | col6".into(),
                    style: Style::default(),
                }],
                kind: LineKind::Table,
            }],
            headings: vec![],
            images: vec![],
            metadata: None,
        };
        let mut vp = Viewport::new(10, 20);
        vp.ensure_wrap(&doc, false, false);
        assert_eq!(vp.total_visual_lines(), 1, "table lines should not wrap");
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
