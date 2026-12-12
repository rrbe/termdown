use super::{Line, LineKind, Span, Style};

#[derive(Default)]
pub(super) struct Table {
    rows: Vec<Vec<Vec<Span>>>,
    row: Vec<Vec<Span>>,
}

impl Table {
    pub fn push_cell(&mut self, mut spans: Vec<Span>) {
        if self.rows.is_empty() {
            for span in &mut spans {
                if let Span::Text { style, .. } = span {
                    style.bold = true;
                }
            }
        }
        self.row.push(spans);
    }

    pub fn finish_row(&mut self) {
        self.rows.push(std::mem::take(&mut self.row));
    }

    pub fn finish(self, lines: &mut Vec<Line>) {
        emit_table(lines, &self.rows);
    }
}

/// Render accumulated table rows into `LineKind::Table` lines with padding
/// and separators. Cells start at column 0; the renderer emits the spans
/// verbatim.
fn emit_table(lines: &mut Vec<Line>, rows: &[Vec<Vec<Span>>]) {
    if rows.is_empty() {
        return;
    }
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            let w: usize = cell.iter().map(plain_width).sum();
            if let Some(slot) = widths.get_mut(i) {
                *slot = (*slot).max(w);
            }
        }
    }

    for (ri, row) in rows.iter().enumerate() {
        let mut out_spans: Vec<Span> = Vec::new();
        for (i, cell) in row.iter().enumerate() {
            for s in cell {
                out_spans.push(s.clone());
            }
            let w: usize = cell.iter().map(plain_width).sum();
            let pad = widths[i].saturating_sub(w);
            if pad > 0 {
                out_spans.push(Span::Text {
                    content: " ".repeat(pad),
                    style: Style::default(),
                });
            }
            if i < row.len() - 1 {
                let dim_style = Style {
                    dim: true,
                    ..Style::default()
                };
                out_spans.push(Span::Text {
                    content: "  \u{2502}  ".into(),
                    style: dim_style,
                });
            }
        }
        lines.push(Line {
            spans: out_spans,
            kind: LineKind::Table,
        });

        // Separator after header row.
        if ri == 0 {
            let mut sep_spans: Vec<Span> = Vec::new();
            let dim_style = Style {
                dim: true,
                ..Style::default()
            };
            for (i, &w) in widths.iter().enumerate() {
                sep_spans.push(Span::Text {
                    content: "\u{2500}".repeat(w),
                    style: dim_style.clone(),
                });
                if i < widths.len() - 1 {
                    sep_spans.push(Span::Text {
                        content: "  \u{253c}  ".into(),
                        style: dim_style.clone(),
                    });
                }
            }
            lines.push(Line {
                spans: sep_spans,
                kind: LineKind::Table,
            });
        }
    }
}

fn plain_width(span: &Span) -> usize {
    crate::style::display_width(span.content())
}

#[cfg(test)]
mod tests {
    use super::*;
    // Adapted from markdown::render_table_aligns_columns_using_visual_width.
    // `emit_table` now takes `Vec<Vec<Vec<Span>>>` (rows of cells of spans)
    // and appends `LineKind::Table` lines.  We verify the column count and
    // that the separator row is inserted after the header.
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
        emit_table(&mut lines, &rows);

        // header + separator + body = 3 lines
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| matches!(l.kind, LineKind::Table)));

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
