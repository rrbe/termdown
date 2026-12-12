//! Stream a `RenderedDoc` to stdout as ANSI text. Wrapping, quote prefixes,
//! list indentation, and Kitty image emission all happen here.

use std::io::{self, BufWriter, Write};

use crossterm::tty::IsTty;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::config::Config;
use crate::frontmatter;
use crate::layout::{Color, LineKind, RenderedDoc, Span, Style};
use crate::render::{self, CellMetrics, CellPixels, CellSize};
use crate::style::{
    display_width, Colors, BOLD_ON, DIM_ON, ITALIC_OFF, ITALIC_ON, RESET, STRIKETHROUGH_OFF,
    STRIKETHROUGH_ON, UNDERLINE_OFF, UNDERLINE_ON,
};

const LEFT_MARGIN: &[u8] = b"  ";

struct CatOutput<W> {
    inner: W,
    margin: &'static [u8],
    wrap_width: Option<usize>,
}

impl<W: Write> CatOutput<W> {
    fn line(&mut self, text: &str) -> io::Result<()> {
        for line in text.split('\n') {
            if !line.is_empty() {
                self.inner.write_all(self.margin)?;
                if let Some(width) = self.wrap_width {
                    self.terminal_line(line, width)?;
                } else {
                    self.inner.write_all(line.as_bytes())?;
                }
            }
            self.inner.write_all(b"\n")?;
        }
        Ok(())
    }

    fn heading(
        &mut self,
        img: &render::DocumentImage,
        cols: u16,
        pixels: Option<CellPixels>,
        before_paragraph: bool,
    ) -> image::ImageResult<()> {
        let Some(cell) = pixels else {
            let width = CellPixels::default().width_for(cols);
            let scale = (img.px_width > width).then_some(render::ImageScale::Columns(cols));
            self.line(&render::kitty_display(&img.png, scale, None))?;
            return Ok(());
        };

        let fit = cell.heading_fit(img, cols, before_paragraph);
        let png = img.png_for(fit.scale)?;
        self.line(&render::kitty_display(&png, None, Some(fit.offset_y)))?;
        // C=1 leaves the cursor at the placement origin. line() advanced one row.
        for _ in 1..fit.rows {
            self.line("")?;
        }
        Ok(())
    }

    fn terminal_line(&mut self, mut line: &str, width: usize) -> io::Result<()> {
        let mut used = 0;
        while !line.is_empty() {
            let (part, rest) = crate::style::next_ansi_part(line);
            line = rest;
            if part.starts_with('\x1b') {
                self.inner.write_all(part.as_bytes())?;
                continue;
            }
            for glyph in part.graphemes(true) {
                if glyph == "\t" {
                    let spaces = 8 - (self.margin.len() + used) % 8;
                    for _ in 0..spaces {
                        self.write_cell(b" ", 1, width, &mut used)?;
                    }
                } else {
                    self.write_cell(glyph.as_bytes(), glyph.width(), width, &mut used)?;
                }
            }
        }
        Ok(())
    }

    fn write_cell(
        &mut self,
        bytes: &[u8],
        cells: usize,
        width: usize,
        used: &mut usize,
    ) -> io::Result<()> {
        if *used > 0 && cells > 0 && *used + cells > width {
            self.inner.write_all(b"\n")?;
            self.inner.write_all(self.margin)?;
            *used = 0;
        }
        self.inner.write_all(bytes)?;
        *used += cells;
        Ok(())
    }
}

pub fn print(doc: &RenderedDoc, screen: CellSize, colors: &Colors, config: &Config) {
    let stdout = std::io::stdout();
    let is_tty = stdout.is_tty();
    let indent = (LEFT_MARGIN.len() as u16).min(screen.cols.saturating_sub(1));
    let screen = CellSize {
        cols: screen.cols - indent,
        ..screen
    };

    let mut out = CatOutput {
        inner: BufWriter::new(stdout.lock()),
        margin: &LEFT_MARGIN[..usize::from(indent)],
        wrap_width: is_tty.then_some(usize::from(screen.cols)),
    };

    if config.metadata.unwrap_or(true) {
        if let Some(meta) = &doc.metadata {
            let summary = frontmatter::folded_summary(meta, usize::from(screen.cols));
            let _ = out.line(&format!("{DIM_ON}{summary}{RESET}"));
            let _ = out.line("");
        }
    }

    let pixels = if is_tty && !doc.images.is_empty() {
        CellMetrics::query(None)
    } else {
        CellMetrics::default()
    };
    for (line_index, _) in doc.display_lines(pixels.heading, screen.cols) {
        write_line(&mut out, doc, line_index, is_tty, pixels, screen, colors);
    }
    let _ = out.inner.flush();
}

fn write_line<W: Write>(
    out: &mut CatOutput<W>,
    doc: &RenderedDoc,
    line_index: usize,
    display_images: bool,
    pixels: CellMetrics,
    screen: CellSize,
    colors: &Colors,
) {
    let line = &doc.lines[line_index];
    let term_width = usize::from(screen.cols);
    match &line.kind {
        LineKind::Blank | LineKind::BeforeH3 | LineKind::HeadingGap => {
            let _ = out.line("");
        }
        LineKind::HorizontalRule => {
            let width = term_width.min(62).saturating_sub(2).max(1);
            let _ = out.line(&format!("{DIM_ON}{}{RESET}", "\u{2500}".repeat(width)));
        }
        LineKind::Heading { id, .. } => {
            if let (true, Some(image_id)) = (display_images, id) {
                if let Some(img) = doc.image(*image_id) {
                    let _ = out.heading(
                        img,
                        screen.cols,
                        pixels.heading,
                        doc.heading_before_paragraph(line_index),
                    );
                    return;
                }
            }
            let text = doc
                .headings
                .iter()
                .find(|heading| heading.line_index == line_index)
                .map(|heading| heading.text.clone())
                .unwrap_or_else(|| render_spans_plain(&line.spans));
            let _ = out.line(&format!("{BOLD_ON}{text}{RESET}"));
        }
        LineKind::BodyImage {
            id, width, height, ..
        } => {
            if let Some(img) = doc.image(*id) {
                let area = CellSize {
                    cols: screen.cols,
                    rows: screen.rows.saturating_sub(1),
                };
                let fit = pixels.body_fit(*width, *height, area);
                if let Ok(png) = img.png_for(fit.scale) {
                    let _ = out.line(&render::kitty_display(&png, fit.scale, None));
                }
            }
        }
        LineKind::BlockQuote { depth } => {
            write_paragraph(out, &line.spans, *depth as usize, term_width, colors);
        }
        LineKind::Body => {
            write_paragraph(out, &line.spans, 0, term_width, colors);
        }
        LineKind::ListItem { .. } => {
            // Layout has already baked the indent and bullet/number marker
            // into the first text span.
            let body = render_spans_ansi(&line.spans, colors);
            wrap_and_write(out, &body, term_width);
        }
        LineKind::CodeBlock { .. } => {
            let text = render_spans_ansi(&line.spans, colors);
            if !text.is_empty() {
                let _ = out.line(&format!("{}{text}{RESET}", colors.code_fg));
            } else {
                let _ = out.line("");
            }
        }
        LineKind::Table => {
            let rendered = render_spans_ansi(&line.spans, colors);
            let _ = out.line(&rendered);
        }
    }
}

fn write_paragraph<W: Write>(
    out: &mut CatOutput<W>,
    spans: &[Span],
    quote_depth: usize,
    term_width: usize,
    colors: &Colors,
) {
    let body = render_spans_ansi(spans, colors);
    let prefix = if quote_depth > 0 {
        let bars: String = (0..quote_depth)
            .map(|_| format!("{}\u{2502}  ", colors.quote_bar))
            .collect();
        format!("{bars}{}", colors.quote_text)
    } else {
        String::new()
    };
    let suffix = if quote_depth > 0 { RESET } else { "" };
    let max_text_width = term_width.saturating_sub(quote_depth * 3);

    if max_text_width == 0 || display_width(&body) <= max_text_width {
        let _ = out.line(&format!("{prefix}{body}{suffix}"));
    } else {
        for wrapped in wrap_text(&body, max_text_width) {
            let _ = out.line(&format!("{prefix}{wrapped}{suffix}"));
        }
    }
}

fn wrap_and_write<W: Write>(out: &mut CatOutput<W>, text: &str, term_width: usize) {
    if display_width(text) <= term_width {
        let _ = out.line(text);
        return;
    }
    for wrapped in wrap_text(text, term_width) {
        let _ = out.line(&wrapped);
    }
}

fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width: usize = 0;
    for word in text.split_inclusive(' ') {
        let w = display_width(word);
        if current_width + w > max_width && !current.is_empty() {
            lines.push(current.trim_end().to_string());
            current = String::new();
            current_width = 0;
        }
        current.push_str(word);
        current_width += w;
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(text.to_string());
    }
    lines
}

fn render_spans_plain(spans: &[Span]) -> String {
    let mut s = String::new();
    for sp in spans {
        match sp {
            Span::Text { content, .. } | Span::Link { content, .. } => s.push_str(content),
            Span::HeadingImage { .. } => {}
        }
    }
    s
}

fn render_spans_ansi(spans: &[Span], colors: &Colors) -> String {
    let mut out = String::new();
    for sp in spans {
        match sp {
            Span::Text { content, style } => {
                push_style_on(&mut out, style);
                out.push_str(content);
                push_style_off(&mut out, style);
            }
            Span::Link {
                content,
                url,
                style,
            } => {
                out.push_str(colors.link);
                out.push_str(UNDERLINE_ON);
                push_style_on(&mut out, style);
                out.push_str(content);
                push_style_off(&mut out, style);
                out.push_str(UNDERLINE_OFF);
                out.push_str(RESET);
                if !url.is_empty() {
                    out.push_str(&format!(" {}({url}){RESET}", colors.url));
                }
            }
            Span::HeadingImage { .. } => {}
        }
    }
    out
}

fn push_style_on(out: &mut String, style: &Style) {
    if style.bold {
        out.push_str(BOLD_ON);
    }
    if style.italic {
        out.push_str(ITALIC_ON);
    }
    if style.underline {
        out.push_str(UNDERLINE_ON);
    }
    if style.strikethrough {
        out.push_str(STRIKETHROUGH_ON);
    }
    if style.dim {
        out.push_str(DIM_ON);
    }
    if let Some(fg) = &style.fg {
        out.push_str(&color_fg(*fg));
    }
    if let Some(bg) = &style.bg {
        out.push_str(&color_bg(*bg));
    }
}

fn push_style_off(out: &mut String, style: &Style) {
    // Use RESET when any attribute that can't be cleanly "turned off" was set.
    if style.fg.is_some() || style.bg.is_some() || style.bold || style.dim {
        out.push_str(RESET);
    } else {
        if style.italic {
            out.push_str(ITALIC_OFF);
        }
        if style.underline {
            out.push_str(UNDERLINE_OFF);
        }
        if style.strikethrough {
            out.push_str(STRIKETHROUGH_OFF);
        }
    }
}

fn color_fg(c: Color) -> String {
    match c {
        Color::Indexed(n) => format!("\x1b[38;5;{n}m"),
        Color::Rgb(r, g, b) => format!("\x1b[38;2;{r};{g};{b}m"),
    }
}

fn color_bg(c: Color) -> String {
    match c {
        Color::Indexed(n) => format!("\x1b[48;5;{n}m"),
        Color::Rgb(r, g, b) => format!("\x1b[48;2;{r};{g};{b}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{display_width, strip_ansi, BOLD_ON, RESET};

    fn narrow_heading(following: &str) -> String {
        let theme = crate::theme::Theme::Dark;
        let colors = Colors::for_theme(theme);
        let mut doc = crate::layout::build(
            &format!("## Guide\n\n{following}"),
            &Config::default(),
            theme.into(),
            false,
            None,
        );
        let img = &mut doc.images[0];
        // A 2:1 source fits in 80 x 40 px, leaving a half-row gap before a paragraph.
        img.px_width = 160;
        img.px_height = 80;
        img.png.clear();
        image::RgbaImage::new(160, 80)
            .write_to(&mut io::Cursor::new(&mut img.png), image::ImageFormat::Png)
            .unwrap();
        let mut out = CatOutput {
            inner: Vec::new(),
            margin: LEFT_MARGIN,
            wrap_width: Some(10),
        };
        let screen = CellSize { cols: 10, rows: 20 };
        let pixels = CellMetrics {
            heading: Some(CellPixels {
                width: 8,
                height: 40,
            }),
            ..CellMetrics::default()
        };
        for (i, _) in doc.display_lines(pixels.heading, screen.cols) {
            write_line(&mut out, &doc, i, true, pixels, screen, &colors);
        }
        String::from_utf8(out.inner).unwrap()
    }

    #[test]
    fn narrow_heading_fits_independently_of_the_following_block() {
        use base64::Engine;
        for following in ["Body", "- List", "### Next", "~~~\ncode\n~~~", ""] {
            let output = narrow_heading(following);
            let (header, payload) = output.split_once(';').unwrap();
            let (payload, rest) = payload.split_once("\x1b\\").unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(payload)
                .unwrap();
            let image = image::load_from_memory(&bytes).unwrap();
            assert_eq!((image.width(), image.height()), (80, 40));
            if following == "Body" {
                assert!(header.contains(",Y=20") && header.contains(",C=1"));
                assert_eq!(rest, "\n\n  Body\n");
            } else {
                assert!(!header.contains(",Y="));
                if !following.is_empty() {
                    assert!(rest.starts_with("\n\n  "));
                }
            }
        }
    }

    #[test]
    fn terminal_continuations_preserve_margin_styles_and_graphemes() {
        let mut out = CatOutput {
            inner: Vec::new(),
            margin: b"  ",
            wrap_width: Some(4),
        };
        let text = format!("{BOLD_ON}abc好e\u{301}👩‍💻{RESET}");
        out.line(&text).unwrap();
        assert_eq!(
            String::from_utf8(out.inner).unwrap(),
            format!("  {BOLD_ON}abc\n  好e\u{301}\n  👩‍💻{RESET}\n")
        );

        let mut pipe = CatOutput {
            inner: Vec::new(),
            margin: b"  ",
            wrap_width: None,
        };
        pipe.line(&text).unwrap();
        assert_eq!(
            String::from_utf8(pipe.inner).unwrap(),
            format!("  {text}\n")
        );
    }

    // ── wrap_text tests (migrated from markdown.rs) ──────────────────────────

    #[test]
    fn wrap_text_keeps_single_overlong_word_intact() {
        assert_eq!(
            wrap_text("supercalifragilistic", 5),
            vec!["supercalifragilistic"]
        );
    }

    #[test]
    fn wrap_text_uses_display_width_when_ansi_and_wide_chars_are_present() {
        let text = format!("{BOLD_ON}你好{RESET} world");
        let lines = wrap_text(&text, 6);

        assert_eq!(lines.len(), 2);
        assert_eq!(strip_ansi(&lines[0]), "你好");
        assert_eq!(strip_ansi(&lines[1]), "world");
        assert!(lines.iter().all(|line| display_width(line) <= 6));
    }

    // ── write_paragraph wrapping (adapted from markdown::flush_line) ─────────
    // The old `flush_line` took a `&mut String` directly; the new equivalent is
    // `write_paragraph` which takes a `&[Span]`.  We test the same invariant:
    // quoted content that overflows is word-wrapped and the buffer is consumed.

    #[test]
    fn write_paragraph_wraps_quoted_content() {
        use crate::layout::{Span, Style};
        use crate::style::Colors;
        use crate::theme::Theme;

        let colors = Colors::for_theme(Theme::Dark);
        let mut out = CatOutput {
            inner: Vec::new(),
            margin: b"",
            wrap_width: None,
        };

        let spans = vec![Span::Text {
            content: "alpha beta gamma".into(),
            style: Style::default(),
        }];

        // width=8, quote_depth=1 → prefix width = 1*3 = 3, max_text_width =
        // 8 - 3 = 5. Each word ("alpha"/"beta"/"gamma") is on its own line.
        write_paragraph(&mut out, &spans, 1, 8, &colors);

        let got = String::from_utf8(out.inner).unwrap();
        let prefix = format!("{}\u{2502}  {}", colors.quote_bar, colors.quote_text);
        // Each wrapped word should appear on its own prefixed line.
        assert!(got.contains(&format!("{prefix}alpha{RESET}")));
        assert!(got.contains(&format!("{prefix}beta{RESET}")));
        assert!(got.contains(&format!("{prefix}gamma{RESET}")));
    }
}
