//! Render text, overlays and the image placements for one frame.
mod help;
mod status;

use ratatui::text::{Line as RLine, Span as RSpan};
use ratatui::widgets::Paragraph;
use std::collections::HashMap;

use super::{
    app::{App, Mode},
    browser::{FileBrowser, Preview},
    document::looks_like_local_md,
    kitty,
    search::VisibleMatch,
    viewport::{self, VisualLine},
};
#[cfg(test)]
use crate::config::Config;
use crate::{layout, render::CellMetrics, theme::Theme};

/// Width of the Table-of-Contents side panel when it is open.
const TOC_PANEL_WIDTH: u16 = 30;

/// Visual style for a link span. Local `.md` links (followed in-TUI) and
/// external links (delegated to the OS opener) render differently so the user
/// can tell them apart before pressing Enter.
fn link_style_for(url: &str, theme: Theme) -> ratatui::style::Style {
    use ratatui::style::{Color, Modifier, Style};
    let fg = match theme {
        Theme::Dark => Color::Cyan,
        Theme::Light => Color::Blue,
    };
    let mut style = Style::default().fg(fg).add_modifier(Modifier::UNDERLINED);
    if !looks_like_local_md(url) {
        style = style.add_modifier(Modifier::ITALIC);
    }
    style
}

/// Render one VisualLine row that visualizes the document's frontmatter.
/// The role determines what shows up: folded summary, expanded top/bottom
/// border, or a single field row inside the expanded box.
fn render_metadata_row(
    meta: &crate::frontmatter::MetadataInfo,
    role: viewport::MetadataVisualRow,
    body_cols: usize,
) -> RLine<'static> {
    use ratatui::style::{Modifier, Style as RStyle};

    let dim = RStyle::default().add_modifier(Modifier::DIM);

    match role {
        viewport::MetadataVisualRow::Folded => {
            // Identical construction/truncation as `--cat` — shared so the two
            // folded renderings can never drift apart.
            let text = crate::frontmatter::folded_summary(meta, body_cols);
            RLine::from(RSpan::styled(text, dim))
        }
        viewport::MetadataVisualRow::ExpandedTop => {
            // Width follows the body area, capped so the box doesn't dominate
            // narrow terminals; minimum 12 for a sensible visual.
            let inner_w = expanded_box_width(body_cols);
            let title = " metadata ";
            let mut s = String::from("┌─");
            s.push_str(title);
            let remaining = inner_w.saturating_sub(s.chars().count() + 1).max(1);
            s.push_str(&"─".repeat(remaining));
            s.push('┐');
            RLine::from(RSpan::styled(s, dim))
        }
        viewport::MetadataVisualRow::ExpandedField(idx) => {
            use unicode_width::UnicodeWidthStr;
            let inner_w = expanded_box_width(body_cols);
            // 2 border chars + 1 leading space + 1 trailing space = 4 chrome.
            let field_budget = inner_w.saturating_sub(4);
            let (k_text, v_text) = if meta.has_pairs() {
                let (k, v) = &meta.pairs[idx];
                (k.clone(), v.clone())
            } else {
                ("metadata".to_string(), meta.fallback_oneline.clone())
            };
            // All widths are display columns (not char counts) so CJK / wide
            // characters in keys or values keep the box border aligned.
            // Right-pad the key column to the widest key (capped) so values align.
            let key_col = meta
                .pairs
                .iter()
                .map(|(k, _)| UnicodeWidthStr::width(k.as_str()))
                .max()
                .unwrap_or(0)
                .min(field_budget.saturating_sub(3));
            let key_pad = key_col.saturating_sub(UnicodeWidthStr::width(k_text.as_str()));
            let line_body = format!("{}{}: ", k_text, " ".repeat(key_pad));
            let val_budget =
                field_budget.saturating_sub(UnicodeWidthStr::width(line_body.as_str()));
            let value = truncate_to_cols(&v_text, val_budget);
            let inside = format!("{line_body}{value}");
            let pad = field_budget.saturating_sub(UnicodeWidthStr::width(inside.as_str()));
            let row = format!("│ {inside}{} │", " ".repeat(pad));
            RLine::from(RSpan::styled(row, dim))
        }
        viewport::MetadataVisualRow::ExpandedBottom => {
            let inner_w = expanded_box_width(body_cols);
            let mut s = String::from("└");
            s.push_str(&"─".repeat(inner_w.saturating_sub(2)));
            s.push('┘');
            RLine::from(RSpan::styled(s, dim))
        }
    }
}

fn expanded_box_width(body_cols: usize) -> usize {
    body_cols.clamp(12, 80)
}

fn truncate_to_cols(s: &str, max_cols: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if max_cols == 0 {
        return String::new();
    }
    let mut width = 0;
    let mut acc = String::new();
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + cw > max_cols.saturating_sub(1) {
            // Reserve 1 col for the ellipsis.
            acc.push('…');
            return acc;
        }
        acc.push(ch);
        width += cw;
    }
    acc
}

fn terminal_color(color: layout::Color) -> ratatui::style::Color {
    match color {
        layout::Color::Indexed(index) => ratatui::style::Color::Indexed(index),
        layout::Color::Rgb(r, g, b) => ratatui::style::Color::Rgb(r, g, b),
    }
}

fn clipped_spans(
    line: &layout::Line,
    byte_start: usize,
    byte_end: usize,
    matches: impl Iterator<Item = VisibleMatch>,
    theme: Theme,
) -> Vec<RSpan<'static>> {
    use ratatui::style::{Color as RColor, Modifier, Style as RStyle};

    let mut out: Vec<RSpan<'static>> = Vec::new();
    let mut cursor = 0usize;
    let mut matches = matches.peekable();

    // Search highlight styles are intentionally distinct from document colors.
    let current_style = RStyle::default().bg(RColor::Yellow).fg(RColor::Black);
    let other_style = RStyle::default()
        .bg(RColor::Rgb(80, 80, 0))
        .fg(RColor::White);

    for span in &line.spans {
        let (style, mut base_style) = match span {
            layout::Span::Text { style, .. } => (style, RStyle::default()),
            layout::Span::Link { style, url, .. } => (style, link_style_for(url, theme)),
        };
        if let Some(fg) = style.fg {
            base_style = base_style.fg(terminal_color(fg));
        }
        if let Some(bg) = style.bg {
            base_style = base_style.bg(terminal_color(bg));
        }
        let content = span.content();
        let span_start = cursor;
        let span_end = cursor + content.len();
        cursor = span_end;

        let clip_start = span_start.max(byte_start);
        let clip_end = span_end.min(byte_end);
        if clip_start >= clip_end {
            continue;
        }

        // Walk through the visible slice [clip_start, clip_end) emitting
        // alternating plain/highlighted sub-strings.
        let mut pos = clip_start;
        while pos < clip_end {
            // Find the next match range that contains `pos` or starts after it.
            while matches.peek().is_some_and(|m| m.end <= pos) {
                matches.next();
            }
            let next_match = matches.peek().filter(|m| m.start < clip_end);

            let (region_end, style) = match next_match {
                Some(m) if m.start <= pos => {
                    // Currently inside a match.
                    let region_end = m.end.min(clip_end);
                    let style = if m.is_current {
                        current_style
                    } else {
                        other_style
                    };
                    (region_end, Some(style))
                }
                Some(m) => {
                    // There's a match further ahead; emit plain text up to its start.
                    (m.start.min(clip_end), None)
                }
                None => {
                    // No more matches — emit plain text to clip_end.
                    (clip_end, None)
                }
            };

            let slice_start = pos - span_start;
            let slice_end = region_end - span_start;
            if !content.is_char_boundary(slice_start) || !content.is_char_boundary(slice_end) {
                break; // defensive — shouldn't happen since wrap breaks at char boundaries
            }
            let slice = &content[slice_start..slice_end];
            let resolved = match style {
                Some(st) => {
                    // Search highlight wins on fg/bg, but keep the link
                    // underline so it stays identifiable under the highlight.
                    if matches!(span, layout::Span::Link { .. }) {
                        st.add_modifier(Modifier::UNDERLINED)
                    } else {
                        st
                    }
                }
                None => base_style,
            };
            out.push(RSpan::styled(slice.to_string(), resolved));
            pos = region_end;
        }
    }
    out
}

fn draw_files(frame: &mut ratatui::Frame, area: ratatui::layout::Rect, browser: &FileBrowser) {
    use ratatui::style::{Modifier, Style};
    use ratatui::widgets::{Block, Borders, List, ListItem, ListState};

    let items = browser
        .entries
        .iter()
        .map(|path| ListItem::new(path.file_name().unwrap().to_string_lossy()));
    let list = List::new(items)
        .block(Block::default().borders(Borders::RIGHT).title(" Files "))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(browser.cursor));
    frame.render_stateful_widget(list, area, &mut state);
}

pub(super) fn draw(
    frame: &mut ratatui::Frame,
    app: &mut App,
    cell_pixels: CellMetrics,
) -> HashMap<u32, kitty::Placement> {
    use ratatui::layout::{Constraint, Direction, Layout};
    use ratatui::style::Stylize;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(frame.area());

    let (toc_area, body_area) = if let Mode::Browse(browser) = &app.mode {
        use ratatui::style::{Modifier, Style};
        let [files, body] =
            Layout::horizontal([Constraint::Length(32), Constraint::Min(20)]).areas(chunks[0]);
        draw_files(frame, files, browser);
        let message = match browser.preview {
            Preview::Loading => Some("  ⟳ 加载中…"),
            Preview::Unreadable => Some("  (无法读取该文件)"),
            Preview::Ready => None,
        };
        if let Some(message) = message {
            let dim = Style::default().add_modifier(Modifier::DIM);
            frame.render_widget(Paragraph::new(message).style(dim), body);
            status::render(frame, chunks[1], app);
            return HashMap::new();
        }
        (None, body)
    } else if app.active().toc_open {
        let [toc, body] =
            Layout::horizontal([Constraint::Length(TOC_PANEL_WIDTH), Constraint::Min(20)])
                .areas(chunks[0]);
        (Some(toc), body)
    } else {
        (None, chunks[0])
    };
    let show_metadata = app.config.metadata.unwrap_or(true);
    let active = app.active_mut();
    active.viewport.width = body_area.width;
    active.viewport.height = body_area.height;
    active.viewport.cell_pixels = cell_pixels;
    active
        .viewport
        .ensure_wrap(&active.doc, show_metadata, active.metadata_expanded);
    let active = app.active();

    let render_text = |line: usize, bytes: &std::ops::Range<usize>| {
        let matches = active
            .search
            .iter()
            .flat_map(|s| s.visible_matches(line, bytes));
        clipped_spans(
            &active.doc.lines[line],
            bytes.start,
            bytes.end,
            matches,
            app.theme.base,
        )
    };
    let mut rendered = Vec::with_capacity(active.viewport.visible().len());
    for visual in active.viewport.visible() {
        let mut row = match visual {
            VisualLine::Metadata(role) => render_metadata_row(
                active
                    .doc
                    .metadata
                    .as_ref()
                    .expect("metadata row requires document metadata"),
                *role,
                active.viewport.width as usize,
            ),
            VisualLine::MetadataGap | VisualLine::Image { .. } => RLine::default(),
            VisualLine::Table { line, cells } => {
                let divider = matches!(
                    active.doc.lines[*line].kind,
                    layout::LineKind::Table { divider: true, .. }
                );
                let mut spans = Vec::new();
                for (index, cell) in cells.iter().enumerate() {
                    if index > 0 {
                        spans.push(RSpan::raw(if divider { " ┼ " } else { " │ " }).dim());
                    }
                    let content = render_text(*line, &cell.bytes);
                    let used = content.iter().map(RSpan::width).sum::<usize>();
                    spans.extend(content);
                    if used < cell.width {
                        spans.push(RSpan::raw(" ".repeat(cell.width - used)));
                    }
                }
                RLine::from(spans)
            }
            VisualLine::Text {
                line,
                bytes,
                indent,
            } => {
                let mut spans = render_text(*line, bytes);
                let logical = &active.doc.lines[*line];
                let width = logical.content_width(usize::from(body_area.width));
                if *indent > 0 {
                    spans.insert(0, RSpan::raw(" ".repeat(*indent)));
                }
                let row = RLine::from(spans);
                match logical.kind {
                    layout::LineKind::HorizontalRule => {
                        RLine::from(crate::style::horizontal_rule(width)).dim()
                    }
                    layout::LineKind::Heading { .. } => row.bold(),
                    layout::LineKind::CodeBlock { .. } => {
                        let [r, g, b] = app.theme.base.code_background();
                        let padding = width.saturating_sub(row.width());
                        (row + RSpan::raw(" ".repeat(padding)))
                            .bg(ratatui::style::Color::Rgb(r, g, b))
                    }
                    _ => row,
                }
            }
        };
        if let Some(line) = visual
            .logical()
            .map(|i| &active.doc.lines[i])
            .filter(|line| line.quote_depth > 0)
        {
            use ratatui::style::Color;
            let bars = line.quote_bars(usize::from(body_area.width));
            row = row.fg(Color::Indexed(app.theme.base.quote_foreground()));
            row.spans.insert(0, RSpan::raw(bars).dim().bg(Color::Reset));
        }
        rendered.push(row);
    }

    if let Some(area) = toc_area {
        let toc_items: Vec<ratatui::widgets::ListItem> = active
            .doc
            .headings
            .iter()
            .map(|h| {
                let indent = "  ".repeat((h.level as usize).saturating_sub(1));
                let text = active.doc.lines[h.line_index].text();
                ratatui::widgets::ListItem::new(format!("{indent}{text}"))
            })
            .collect();
        let position = active.viewport.heading_position().unwrap_or(0);
        let selected = active
            .doc
            .headings
            .partition_point(|h| h.line_index <= position)
            .checked_sub(1);
        let toc = ratatui::widgets::List::new(toc_items)
            .block(
                ratatui::widgets::Block::default()
                    .borders(ratatui::widgets::Borders::RIGHT)
                    .title("Contents"),
            )
            .highlight_style(
                ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::REVERSED),
            );
        let mut toc_state = ratatui::widgets::ListState::default();
        toc_state.select(selected);
        frame.render_stateful_widget(toc, area, &mut toc_state);
    }

    let para = Paragraph::new(rendered);
    frame.render_widget(para, body_area);

    let popup = matches!(app.mode, Mode::Help).then(|| help::popup_rect(chunks[0]));
    if let Some(area) = popup {
        help::render(frame, area, app.theme.base);
    }

    status::render(frame, chunks[1], app);
    desired_image_placements(app, body_area.x, popup)
}

fn desired_image_placements(
    app: &App,
    col_offset: u16,
    popup: Option<ratatui::layout::Rect>,
) -> HashMap<u32, kitty::Placement> {
    let active = app.active();
    let mut out = HashMap::new();
    let mut row = 0;
    for group in active
        .viewport
        .visible()
        .chunk_by(|a, b| a.logical() == b.logical())
    {
        let vr = row;
        let visible_rows = group.len() as u16;
        row += visible_rows;
        let VisualLine::Image {
            line,
            row: image_row,
        } = group[0]
        else {
            continue;
        };
        let Some((image, height, fit)) = active.viewport.image(&active.doc, line) else {
            continue;
        };
        if active.viewport.width == 0
            || popup.is_some_and(|area| vr < area.bottom() && row > area.y)
        {
            continue;
        }
        let (scale, crop) = fit.visible_slice(height, image_row, visible_rows);
        let body_image = matches!(
            active.doc.lines[line].kind,
            layout::LineKind::BodyImage { .. }
        );
        let pixels = active.viewport.cell_pixels;
        let scale = if body_image && crop.is_some() && pixels.body.is_none() && !pixels.iterm2 {
            Some(crate::render::ImageScale::Rows(visible_rows))
        } else {
            scale
        };
        out.insert(
            active.image_id(image),
            kitty::Placement {
                col: col_offset
                    + active.doc.lines[line].quote_indent(usize::from(active.viewport.width))
                        as u16,
                row: vr,
                offset_y: if image_row == 0 { fit.offset_y } else { 0 },
                scale,
                crop,
            },
        );
    }
    out
}

#[cfg(test)]
mod placement_tests {
    use super::*;
    use crate::frontmatter::{MetadataInfo, MetadataKind};
    use crate::layout::{Line, LineKind, RenderedDoc};
    use crate::render::CellPixels;
    use crossterm::event;
    use ratatui::Terminal;

    fn heading_doc() -> RenderedDoc {
        let line = |image: usize, level: u8| Line {
            quote_depth: 0,
            spans: vec![],
            kind: LineKind::Heading {
                level,
                image: Some(image),
            },
        };
        RenderedDoc {
            lines: vec![line(0, 1), line(1, 2)],
            headings: vec![],
            images: vec![
                crate::render::DocumentImage {
                    png: vec![].into(),
                    px_width: 1,
                    px_height: 48,
                },
                crate::render::DocumentImage {
                    png: vec![].into(),
                    px_width: 1,
                    px_height: 48,
                },
            ],
            metadata: None,
        }
    }

    #[test]
    fn image_placements_ignore_metadata_rows() {
        let mut doc = heading_doc();
        doc.metadata = Some(MetadataInfo {
            kind: MetadataKind::Yaml,
            pairs: vec![("title".into(), "T".into())],
            fallback_oneline: String::new(),
        });
        let mut app = App::new_with_initial_doc(
            "fixture.md".into(),
            doc,
            10,
            40,
            Config::default(),
            Theme::Dark.into(),
        );
        let active = app.active_mut();
        active.viewport.cell_pixels.heading = Some(CellPixels::default());
        active.viewport.ensure_wrap(&active.doc, true, false);

        let placements = desired_image_placements(&app, 0, None);
        assert_eq!(
            placements[&1],
            kitty::Placement {
                col: 0,
                row: 2,
                offset_y: 0,
                scale: None,
                crop: None,
            }
        );
        assert_eq!(
            placements[&2],
            kitty::Placement {
                col: 0,
                row: 5,
                offset_y: 0,
                scale: None,
                crop: None,
            }
        );
    }

    #[test]
    fn paragraph_starts_half_a_cell_below_the_image_across_resize() {
        let config = Config::default();
        let mut doc = layout::build(
            "## Start\n\nBody",
            &config,
            Theme::Dark.into(),
            crate::layout::Output::Tui,
            true,
            None,
        );
        // Pin the image height independently of the platform fonts.
        doc.images[0].px_height = 79;
        let mut app =
            App::new_with_initial_doc("doc.md".into(), doc, 8, 60, config, Theme::Dark.into());
        for (height, offset) in [(39, 18), (40, 21)] {
            let active = app.active_mut();
            active.viewport.cell_pixels.heading = Some(CellPixels { width: 16, height });
            active.viewport.ensure_wrap(&active.doc, false, false);
            assert_eq!(active.viewport.visual_line_for_logical(2), Some(3));
            assert_eq!(desired_image_placements(&app, 0, None)[&1].offset_y, offset);
        }

        // Only the first 19 source pixels fit below Y=21 in a 40 px viewport.
        let active = app.active_mut();
        active.viewport.height = 1;
        active.viewport.ensure_wrap(&active.doc, false, false);
        let first = desired_image_placements(&app, 0, None)[&1];
        assert_eq!(first.offset_y, 21);
        assert_eq!(
            first.crop,
            Some(crate::render::SourceRows { y: 0, height: 19 })
        );
    }

    #[test]
    fn third_level_heading_uses_its_top_offset_to_separate_paragraphs() {
        let config = Config::default();
        let mut doc = layout::build(
            "Intro\n\n### Section\n\nBody",
            &config,
            Theme::Dark.into(),
            crate::layout::Output::Tui,
            true,
            None,
        );
        doc.images[0].px_width = 320;
        doc.images[0].px_height = 61;
        let mut app =
            App::new_with_initial_doc("doc.md".into(), doc, 8, 60, config, Theme::Dark.into());

        // At 40 px the image already starts 39 px below the preceding paragraph.
        // At 41 px it has no offset, so keep the separator. At half width the
        // 31 px image starts 29 px down and supplies its own separation again.
        for (width, height, row, offset, body) in
            [(60, 40, 1, 39, 4), (60, 41, 2, 0, 4), (10, 40, 1, 29, 3)]
        {
            let active = app.active_mut();
            active.viewport.width = width;
            active.viewport.cell_pixels.heading = Some(CellPixels { width: 16, height });
            active.viewport.ensure_wrap(&active.doc, false, false);
            assert_eq!(active.viewport.visual_line_for_logical(4), Some(body));
            let heading = desired_image_placements(&app, 0, None)[&1];
            assert_eq!((heading.row, heading.offset_y), (row, offset));
        }
    }

    fn diagram_doc() -> RenderedDoc {
        RenderedDoc {
            lines: vec![Line {
                quote_depth: 0,
                spans: vec![],
                kind: LineKind::BodyImage {
                    image: 0,
                    labels: "Diagram label".into(),
                },
            }],
            headings: vec![],
            images: vec![crate::render::DocumentImage {
                png: vec![].into(),
                px_width: 800,
                px_height: 640,
            }],
            metadata: None,
        }
    }

    #[test]
    fn cropped_diagram_uses_the_available_row_when_cell_pixels_are_unknown() {
        let mut doc = diagram_doc();
        let blank = Line {
            quote_depth: 0,
            spans: vec![],
            kind: LineKind::Blank,
        };
        doc.lines.splice(0..0, std::iter::repeat_n(blank, 39));
        let mut app = App::new_with_initial_doc(
            "diagram.md".into(),
            doc,
            40,
            100,
            Config::default(),
            Theme::Dark.into(),
        );
        // The 800 x 640 diagram fits at the default 8 x 16 cell size.
        // Leave only the last body row available for its first slice.
        let active = app.active_mut();
        active.viewport.ensure_wrap(&active.doc, false, false);
        let placement = desired_image_placements(&app, 0, None)[&1];
        assert_eq!(placement.row, 39);
        assert_eq!(
            placement.crop,
            Some(crate::render::SourceRows { y: 0, height: 16 })
        );
        assert_eq!(placement.scale, Some(crate::render::ImageScale::Rows(1)));
    }

    #[test]
    fn diagram_placement_fits_body_and_updates_after_resize() {
        let mut app = App::new_with_initial_doc(
            "diagram.md".into(),
            diagram_doc(),
            20,
            80,
            Config::default(),
            Theme::Dark.into(),
        );
        for (height, width, toc_open) in [(20, 80, false), (10, 50, true)] {
            app.active_mut().toc_open = toc_open;
            let col = if toc_open { TOC_PANEL_WIDTH } else { 0 };
            let backend = ratatui::backend::TestBackend::new(width + col, height + 1);
            Terminal::new(backend)
                .unwrap()
                .draw(|frame| {
                    let placements = draw(
                        frame,
                        &mut app,
                        CellMetrics {
                            body: Some(CellPixels::default()),
                            ..CellMetrics::default()
                        },
                    );
                    assert_eq!(
                        app.active().viewport.total_visual_lines(),
                        usize::from(height)
                    );
                    assert_eq!(
                        placements[&1],
                        kitty::Placement {
                            col,
                            row: 0,
                            offset_y: 0,
                            scale: Some(crate::render::ImageScale::Rows(height)),
                            crop: None,
                        }
                    );
                })
                .unwrap();
        }
    }

    #[test]
    fn paging_stops_on_a_full_height_diagram_in_both_directions() {
        let mut doc = diagram_doc();
        let diagram = doc.lines.pop().unwrap();
        let body = Line {
            quote_depth: 0,
            spans: vec![],
            kind: LineKind::Blank,
        };
        doc.lines.extend(std::iter::repeat_n(body.clone(), 7));
        doc.lines.push(diagram);
        doc.lines.extend(std::iter::repeat_n(body, 15));
        let mut app = App::new_with_initial_doc(
            "diagram.md".into(),
            doc,
            15,
            80,
            Config::default(),
            Theme::Dark.into(),
        );
        let active = app.active_mut();
        active.viewport.ensure_wrap(&active.doc, false, false);

        for (key, top, has_diagram) in [
            (event::KeyCode::Char(' '), 7, true),
            (event::KeyCode::Char(' '), 22, false),
            (event::KeyCode::PageUp, 7, true),
            (event::KeyCode::PageUp, 0, true),
        ] {
            app.handle_key(event::KeyEvent::from(key));
            assert_eq!(app.active().viewport.top, top);
            assert_eq!(
                desired_image_placements(&app, 0, None).contains_key(&1),
                has_diagram
            );
        }
    }
}

#[test]
fn code_block_has_a_continuous_background_and_preserves_indentation() {
    use ratatui::{backend::TestBackend, style::Color, Terminal};

    for theme in [Theme::Dark, Theme::Light] {
        let config = Config::default();
        let doc = layout::build(
            "```rust\nlet n = 42;\n\n    43\n```",
            &config,
            theme.into(),
            crate::layout::Output::Tui,
            false,
            None,
        );
        let mut app = App::new_with_initial_doc("code.md".into(), doc, 3, 20, config, theme.into());
        let mut terminal = Terminal::new(TestBackend::new(20, 4)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, &mut app, CellMetrics::default());
            })
            .unwrap();

        let buffer = terminal.backend().buffer();
        let row: String = (0..20).map(|x| buffer[(x, 0)].symbol()).collect();
        assert_eq!(row.trim_end(), "let n = 42;");
        assert!(matches!(buffer[(0, 0)].fg, Color::Rgb(..)));
        assert_ne!(buffer[(0, 0)].fg, buffer[(8, 0)].fg);
        assert_eq!(buffer[(4, 2)].symbol(), "4");
        let [r, g, b] = theme.code_background();
        for y in 0..3 {
            assert!((0..20).all(|x| buffer[(x, y)].bg == Color::Rgb(r, g, b)));
        }
    }
}
