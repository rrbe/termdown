use unicode_width::UnicodeWidthStr;

use super::{Line, LineKind, Span, Style, TableCell};

type Row = Vec<Vec<Span>>;

#[derive(Default)]
pub(super) struct Table {
    // An explicit break in a cell continues in the same column on the next row.
    rows: Vec<Vec<Row>>,
    current: Vec<Row>,
    column: usize,
    part: usize,
}

impl Table {
    pub fn push_cell(&mut self, mut spans: Vec<Span>, end: bool) {
        if self.rows.is_empty() {
            for span in &mut spans {
                if let Span::Text { style, .. } = span {
                    style.bold = true;
                }
            }
        }
        if self.part == self.current.len() {
            self.current.push(Row::new());
        }
        let row = &mut self.current[self.part];
        row.resize_with(self.column, Vec::new);
        row.push(spans);
        if end {
            self.column += 1;
            self.part = 0;
        } else {
            self.part += 1;
        }
    }

    pub fn finish_row(&mut self) {
        self.rows.push(std::mem::take(&mut self.current));
        self.column = 0;
    }

    pub fn finish(self, lines: &mut Vec<Line>) {
        emit_table(lines, &self.rows);
    }
}

/// Render accumulated table rows into `LineKind::Table` lines with padding
/// and separators. Cells start at column 0; the renderer emits the spans
/// verbatim.
fn emit_table(lines: &mut Vec<Line>, rows: &[Vec<Row>]) {
    if rows.is_empty() {
        return;
    }
    let cols = rows.iter().flatten().map(Row::len).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in rows.iter().flatten() {
        for (i, cell) in row.iter().enumerate() {
            let w: usize = cell.iter().map(plain_width).sum();
            if let Some(slot) = widths.get_mut(i) {
                *slot = (*slot).max(w);
            }
        }
    }

    let compact_width = widths.iter().sum::<usize>() + 3 * cols.saturating_sub(1);
    let multiline = rows.iter().any(|parts| parts.len() > 1);
    for (index, parts) in rows.iter().enumerate() {
        if index > 1 {
            lines.push(Line {
                quote_depth: 0,
                spans: Vec::new(),
                kind: if multiline {
                    LineKind::Blank
                } else {
                    LineKind::TableGap {
                        width: compact_width,
                    }
                },
            });
        }
        for row in parts {
            lines.push(table_line(row, &widths, false));
        }
        if index == 0 {
            lines.push(table_line(&[], &widths, true));
        }
    }
}

fn table_line(row: &[Vec<Span>], widths: &[usize], divider: bool) -> Line {
    let mut spans = Vec::new();
    let mut cells = Vec::with_capacity(widths.len());
    let mut offset = 0;
    let separator = if divider { "  ┼  " } else { "  │  " };
    for (i, &width) in widths.iter().enumerate() {
        if i > 0 {
            spans.push(super::html::dim_text(separator.to_owned()));
            offset += separator.len();
        }
        let start = offset;
        let cell = row.get(i).map_or(&[][..], Vec::as_slice);
        if divider {
            let rule = "─".repeat(width);
            offset += rule.len();
            spans.push(super::html::dim_text(rule));
        } else {
            for span in cell {
                offset += span.content().len();
                spans.push(span.clone());
            }
        }
        cells.push(TableCell {
            bytes: start..offset,
            width,
        });
        if !divider {
            let pad = width - cell.iter().map(plain_width).sum::<usize>();
            if pad > 0 {
                spans.push(Span::Text {
                    content: " ".repeat(pad),
                    style: Style::default(),
                });
                offset += pad;
            }
        }
    }
    Line {
        quote_depth: 0,
        spans,
        kind: LineKind::Table { cells, divider },
    }
}

fn plain_width(span: &Span) -> usize {
    span.content().width()
}

impl Line {
    /// Leave short columns at their natural widths and share the remaining
    /// space among longer ones. Fall back to plain text on very narrow screens.
    pub fn wrap_table(&self, text: &str, width: usize) -> Option<Vec<Vec<TableCell>>> {
        let LineKind::Table { cells, divider } = &self.kind else {
            return None;
        };
        let mut available = width.saturating_sub(3 * cells.len().saturating_sub(1));
        if text.width() <= width || available < cells.iter().map(|cell| cell.width.min(2)).sum() {
            return None;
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
            self.wrap_text(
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
        Some(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn emit_table_aligns_columns_using_visual_width() {
        use crate::style::display_width;

        let bold_style = Style {
            bold: true,
            ..Style::default()
        };

        // Header row: ["标题" (bold), "B" (bold)]; body row: ["x", "long"]
        let rows: Vec<Vec<Vec<Span>>> = vec![
            vec![
                vec![Span::Text {
                    content: "标题".into(),
                    style: bold_style.clone(),
                }],
                vec![Span::Text {
                    content: "B".into(),
                    style: bold_style.clone(),
                }],
            ],
            vec![
                vec![Span::Text {
                    content: "x".into(),
                    style: Style::default(),
                }],
                vec![Span::Text {
                    content: "long".into(),
                    style: Style::default(),
                }],
            ],
        ];

        let mut lines: Vec<Line> = Vec::new();
        let mut table = Table::default();
        for row in rows {
            for cell in row {
                table.push_cell(cell, true);
            }
            table.finish_row();
        }
        table.finish(&mut lines);

        // header + separator + body = 3 lines
        assert_eq!(lines.len(), 3);
        assert!(lines
            .iter()
            .all(|l| matches!(l.kind, LineKind::Table { .. })));

        // Separator line should contain only dim spans with box-drawing chars.
        let sep = &lines[1];
        assert!(sep.spans.iter().all(|s| match s {
            Span::Text { content, style } => {
                style.dim
                    && (content
                        .chars()
                        .all(|c| c == '\u{2500}' || c == '\u{253c}' || c == ' '))
            }
            _ => false,
        }));

        // Column widths: "标题" has display_width 4, "long" has display_width 4.
        // Header col-0 plain width = 4, body col-0 plain width = 1 → padded to 4.
        // Verify body row col-0 spans sum to same visual width as header col-0.
        fn row_col_width(line: &Line, col_idx: usize) -> usize {
            // spans are [col0_content, col0_pad?, separator, col1_content, ...]
            // We just measure total display width of non-separator content spans.
            line.spans
                .iter()
                .filter(|s| match s {
                    Span::Text { content, .. } => {
                        !content.contains('\u{2502}') && !content.contains('\u{253c}')
                    }
                    _ => true,
                })
                .map(|s| match s {
                    Span::Text { content, .. } => display_width(content),
                    _ => 0,
                })
                .sum::<usize>()
                / (col_idx + 1) // crude: just check totals are consistent
        }
        // Simpler: ensure header row and body row have the same total display
        // width (i.e., padding was applied correctly).
        let header_width: usize = lines[0]
            .spans
            .iter()
            .map(|s| match s {
                Span::Text { content, .. } => display_width(content),
                _ => 0,
            })
            .sum();
        let body_width: usize = lines[2]
            .spans
            .iter()
            .map(|s| match s {
                Span::Text { content, .. } => display_width(content),
                _ => 0,
            })
            .sum();
        assert_eq!(header_width, body_width);
        let _ = row_col_width; // suppress unused warning
    }
}
