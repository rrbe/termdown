use crate::theme::Theme;

const HELP_SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Scroll",
        &[
            ("j  k  ↓  ↑", "line down / up"),
            ("d  u", "half page down / up"),
            ("f  b  space  PgDn  PgUp", "full page down / up"),
            ("gg  G", "jump to top / bottom"),
        ],
    ),
    (
        "Headings",
        &[
            ("]  [", "next / previous heading"),
            ("t", "toggle Table of Contents"),
        ],
    ),
    (
        "Search",
        &[("/", "search forward"), ("n  N", "next / previous match")],
    ),
    (
        "Links & history",
        &[
            ("Enter", "follow visible link"),
            ("1–9", "pick numbered link in overlay"),
            ("o  i", "back / forward in history"),
        ],
    ),
    (
        "Other",
        &[
            ("m", "toggle metadata fold (if frontmatter)"),
            ("?", "toggle this help"),
            ("q  Ctrl-C", "quit"),
        ],
    ),
];

/// Intrinsic `(width, height)` of the help popup including its border,
/// derived from `HELP_SECTIONS`. Used by both the renderer and the image
/// placement filter so they agree on the popup footprint.
fn intrinsic_size() -> (u16, u16) {
    let key_col: usize = HELP_SECTIONS
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(k, _)| k.chars().count()))
        .max()
        .unwrap_or(0);

    let mut line_count: usize = 0;
    let mut max_line_w: usize = 0;
    for (i, (title, rows)) in HELP_SECTIONS.iter().enumerate() {
        if i > 0 {
            line_count += 1; // blank separator
        }
        line_count += 1; // title row
        max_line_w = max_line_w.max(title.chars().count());
        for (k, desc) in *rows {
            line_count += 1;
            // Row layout: "  " + key_col + "   " + desc
            let w = 2 + key_col.max(k.chars().count()) + 3 + desc.chars().count();
            max_line_w = max_line_w.max(w);
        }
    }
    (max_line_w as u16 + 4, line_count as u16 + 2) // +2/+4 for border+padding
}

pub(super) fn popup_rect(body: ratatui::layout::Rect) -> ratatui::layout::Rect {
    let (inner_w, inner_h) = intrinsic_size();
    let max_w = (body.width as f32 * 0.9) as u16;
    let max_h = (body.height as f32 * 0.9) as u16;
    let w = inner_w.min(max_w.max(20));
    let h = inner_h.min(max_h.max(6));
    let x = body.x + (body.width.saturating_sub(w)) / 2;
    let y = body.y + (body.height.saturating_sub(h)) / 2;
    ratatui::layout::Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

pub(super) fn render(frame: &mut ratatui::Frame, popup: ratatui::layout::Rect, theme: Theme) {
    use ratatui::style::{Modifier, Style as RStyle};
    use ratatui::text::{Line as RLine, Span as RSpan};
    use ratatui::widgets::{Block, Borders, Clear, Paragraph};

    let accent = match theme {
        Theme::Dark => ratatui::style::Color::Cyan,
        Theme::Light => ratatui::style::Color::Blue,
    };
    let section = RStyle::default()
        .fg(accent)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let key = RStyle::default().add_modifier(Modifier::BOLD);
    let dim = RStyle::default().add_modifier(Modifier::DIM);

    let key_col: usize = HELP_SECTIONS
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(k, _)| k.chars().count()))
        .max()
        .unwrap_or(0);

    let mut lines: Vec<RLine<'static>> = Vec::new();
    for (i, (title, rows)) in HELP_SECTIONS.iter().enumerate() {
        if i > 0 {
            lines.push(RLine::from(""));
        }
        lines.push(RLine::from(RSpan::styled(title.to_string(), section)));
        for (k, desc) in *rows {
            let pad = " ".repeat(key_col.saturating_sub(k.chars().count()));
            lines.push(RLine::from(vec![
                RSpan::raw("  "),
                RSpan::styled(format!("{k}{pad}"), key),
                RSpan::raw("   "),
                RSpan::styled(desc.to_string(), dim),
            ]));
        }
    }

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Keyboard shortcuts ");
    let para = Paragraph::new(lines).block(block);
    frame.render_widget(para, popup);
}

#[cfg(test)]
mod help_popup_tests {
    use super::{intrinsic_size, popup_rect};
    use ratatui::layout::Rect;

    #[test]
    fn intrinsic_size_is_positive_and_bounded() {
        let (w, h) = intrinsic_size();
        assert!(w > 4, "width should include border+padding, got {w}");
        assert!(
            h > 2,
            "height should include at least one content row, got {h}"
        );
        // Sanity: the popup is small enough to fit inside a typical 80x25 terminal.
        assert!(w <= 80);
        assert!(h <= 25);
    }

    #[test]
    fn popup_centers_within_body() {
        let body = Rect {
            x: 0,
            y: 0,
            width: 120,
            height: 40,
        };
        let p = popup_rect(body);
        // Left and right gutters should be equal within 1 cell (rounding).
        let right_gutter = body.width - (p.x + p.width);
        assert!(p.x.abs_diff(right_gutter) <= 1);
        let bottom_gutter = body.height - (p.y + p.height);
        assert!(p.y.abs_diff(bottom_gutter) <= 1);
    }

    #[test]
    fn popup_caps_at_ninety_percent_of_tiny_body() {
        // Tiny body: popup should cap at 90% and still fit.
        let body = Rect {
            x: 0,
            y: 0,
            width: 30,
            height: 10,
        };
        let p = popup_rect(body);
        assert!(p.width <= 27, "width {} should cap at 90% of 30", p.width);
        assert!(p.height <= 9, "height {} should cap at 90% of 10", p.height);
        assert!(p.x + p.width <= body.x + body.width);
        assert!(p.y + p.height <= body.y + body.height);
    }

    #[test]
    fn popup_respects_body_offset() {
        let body = Rect {
            x: 10,
            y: 5,
            width: 80,
            height: 30,
        };
        let p = popup_rect(body);
        assert!(p.x >= body.x);
        assert!(p.y >= body.y);
        assert!(p.x + p.width <= body.x + body.width);
        assert!(p.y + p.height <= body.y + body.height);
    }
}
