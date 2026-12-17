//! Stream a `RenderedDoc` to stdout as ANSI text. Wrapping, quote prefixes,
//! list indentation, and Kitty image emission all happen here.

use std::io::{self, BufWriter, Write};

use crossterm::tty::IsTty;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::config::Config;
use crate::frontmatter;
use crate::layout::{Color, Line, LineKind, RenderedDoc, Span, Style};
use crate::render::{self, CellMetrics, CellPixels, CellSize};
use crate::style::{
    Colors, BOLD_ON, DIM_ON, ITALIC_OFF, ITALIC_ON, RESET, STRIKETHROUGH_OFF, STRIKETHROUGH_ON,
    UNDERLINE_OFF, UNDERLINE_ON,
};

const LEFT_MARGIN: &[u8] = b"  ";

struct CatOutput<W> {
    inner: W,
    margin: &'static [u8],
    quote: String,
    wrap_width: Option<usize>,
}

impl<W: Write> CatOutput<W> {
    fn start_line(&mut self) -> io::Result<()> {
        self.inner.write_all(self.margin)?;
        self.inner.write_all(self.quote.as_bytes())
    }

    fn line(&mut self, text: &str) -> io::Result<()> {
        for line in text.split('\n') {
            if !line.is_empty() || !self.quote.is_empty() {
                self.start_line()?;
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
            self.line(&render::kitty::display(&img.png, scale, None))?;
            return Ok(());
        };

        let fit = cell.heading_fit(img, cols, before_paragraph);
        let png = img.png_for(fit.scale)?;
        self.line(&render::kitty::display(&png, None, Some(fit.offset_y)))?;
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
            self.start_line()?;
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
        quote: String::new(),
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
        crate::terminal::cell_metrics(None)
    } else {
        CellMetrics::default()
    };
    for (line_index, _) in doc.display_lines(pixels.heading, screen.cols) {
        write_line(&mut out, doc, line_index, pixels, screen, colors);
    }
    let _ = out.inner.flush();
}

fn write_line<W: Write>(
    out: &mut CatOutput<W>,
    doc: &RenderedDoc,
    line_index: usize,
    pixels: CellMetrics,
    screen: CellSize,
    colors: &Colors,
) {
    let line = &doc.lines[line_index];
    let cols = usize::from(screen.cols);
    let term_width = line.content_width(cols);
    let screen = CellSize {
        cols: term_width as u16,
        ..screen
    };
    out.quote.clear();
    if line.quote_depth > 0 {
        out.quote = format!("{}{}{RESET}", colors.quote_bar, line.quote_bars(cols));
    }
    out.wrap_width = out.wrap_width.map(|_| cols - line.quote_indent(cols));
    match &line.kind {
        LineKind::Blank
        | LineKind::BeforeH3
        | LineKind::HeadingGap
        | LineKind::ListGap { .. }
        | LineKind::TableGap { .. } => {
            let _ = out.line("");
        }
        LineKind::HorizontalRule => {
            let rule = crate::style::horizontal_rule(term_width);
            let _ = out.line(&format!("{DIM_ON}{rule}{RESET}"));
        }

        LineKind::Heading {
            image: Some(image), ..
        } => {
            let _ = out.heading(
                &doc.images[*image],
                screen.cols,
                pixels.heading,
                doc.heading_before_paragraph(line_index),
            );
        }
        LineKind::Heading { image: None, .. } => {
            let _ = out.line(&format!("{BOLD_ON}{}{RESET}", line.text()));
        }
        LineKind::BodyImage { image, .. } => {
            let img = &doc.images[*image];
            let area = CellSize {
                cols: screen.cols,
                rows: screen.rows.saturating_sub(1),
            };
            let fit = pixels.body_fit(img.px_width, img.px_height, area);
            if let Ok(png) = img.png_for(fit.scale) {
                let _ = out.line(&render::kitty::display(&png, fit.scale, None));
            }
        }
        LineKind::Body | LineKind::ListItem { .. } => {
            write_paragraph(out, line, term_width, colors);
        }
        LineKind::CodeBlock { .. } => {
            let text = line.text();
            if let Some(width) = out.wrap_width {
                Line::wrap_verbatim(&text, width, |bytes| {
                    let padding = width.saturating_sub(text[bytes.clone()].width());
                    let code = render_spans_ansi(line, bytes, colors, "");
                    let _ = out.line(&format!("{}{code}{:padding$}{RESET}", colors.code_bg, ""));
                });
            } else if text.is_empty() {
                let _ = out.line("");
            } else {
                let code = render_spans_ansi(line, 0..text.len(), colors, "");
                let _ = out.line(&format!("{}{code}{RESET}", colors.code_bg));
            }
        }
        LineKind::Table { divider, .. } => {
            let text = line.text();
            if let Some(rows) = line.wrap_table(&text, term_width) {
                for cells in rows {
                    let mut rendered = String::new();
                    for (index, cell) in cells.iter().enumerate() {
                        if index > 0 {
                            let sep = if *divider { " ┼ " } else { " │ " };
                            rendered.push_str(&format!("{DIM_ON}{sep}{RESET}"));
                        }
                        let used = text[cell.bytes.clone()].width();
                        rendered.push_str(&render_spans_ansi(line, cell.bytes.clone(), colors, ""));
                        rendered.push_str(&" ".repeat(cell.width.saturating_sub(used)));
                    }
                    let _ = out.line(&rendered);
                }
            } else {
                let _ = out.line(&render_spans_ansi(line, 0..text.len(), colors, ""));
            }
        }
    }
}

fn write_paragraph<W: Write>(
    out: &mut CatOutput<W>,
    line: &Line,
    term_width: usize,
    colors: &Colors,
) {
    let body = line.text();
    let (base, suffix) = if line.quote_depth > 0 {
        (colors.quote_text.as_str(), RESET)
    } else {
        ("", "")
    };
    let split_long_words =
        out.wrap_width.is_some() || matches!(line.kind, LineKind::ListItem { .. });
    let mut write = |indent: usize, bytes| {
        let text = render_spans_ansi(line, bytes, colors, base);
        let _ = out.line(&format!("{base}{:indent$}{text}{suffix}", ""));
    };
    if term_width == 0 || body.width() <= term_width {
        write(0, 0..body.len());
    } else {
        // Preserve overlong tokens such as URLs in piped paragraphs.
        line.wrap_text(&body, term_width, split_long_words, write);
    }
}

fn render_spans_ansi(
    line: &Line,
    bytes: std::ops::Range<usize>,
    colors: &Colors,
    base: &str,
) -> String {
    let mut out = String::new();
    let mut offset = 0;
    for span in &line.spans {
        let start = offset;
        offset += span.content().len();
        if offset <= bytes.start {
            continue;
        }
        if start >= bytes.end {
            break;
        }
        let style = match span {
            Span::Text { style, .. } => style,
            Span::Link { style, .. } => {
                out.push_str(colors.link);
                out.push_str(UNDERLINE_ON);
                style
            }
        };
        push_style_on(&mut out, style);
        out.push_str(
            &span.content()[bytes.start.saturating_sub(start)..bytes.end.min(offset) - start],
        );
        // Syntax tokens only change the foreground. Keep the row background.
        if matches!(line.kind, LineKind::CodeBlock { .. }) {
            continue;
        }
        push_style_off(&mut out, style);
        if matches!(span, Span::Link { .. }) {
            out.push_str(UNDERLINE_OFF);
            out.push_str(RESET);
        }
        if offset < bytes.end && (*style != Style::default() || matches!(span, Span::Link { .. })) {
            out.push_str(base);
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
            crate::layout::Output::Cat,
            true,
            None,
        );
        let img = &mut doc.images[0];
        // A 2:1 source fits in 80 x 40 px, leaving a half-row gap before a paragraph.
        img.px_width = 160;
        img.px_height = 80;
        let mut png = Vec::new();
        image::RgbaImage::new(160, 80)
            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        img.png = png.into();
        let mut out = CatOutput {
            inner: Vec::new(),
            quote: String::new(),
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
            write_line(&mut out, &doc, i, pixels, screen, &colors);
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
            quote: String::new(),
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
            quote: String::new(),
            margin: b"  ",
            wrap_width: None,
        };
        pipe.line(&text).unwrap();
        assert_eq!(
            String::from_utf8(pipe.inner).unwrap(),
            format!("  {text}\n")
        );
    }

    fn piped_lines(text: &str, width: usize) -> Vec<String> {
        let line = Line {
            quote_depth: 0,
            kind: LineKind::Body,
            spans: vec![Span::Text {
                content: text.into(),
                style: Style::default(),
            }],
        };
        let mut out = CatOutput {
            inner: Vec::new(),
            quote: String::new(),
            margin: b"",
            wrap_width: None,
        };
        write_paragraph(
            &mut out,
            &line,
            width,
            &Colors::for_theme(crate::theme::Theme::Dark),
        );
        String::from_utf8(out.inner)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn wrap_text_keeps_single_overlong_word_intact() {
        assert_eq!(
            piped_lines("supercalifragilistic", 5),
            vec!["supercalifragilistic"]
        );
    }

    #[test]
    fn wrap_text_uses_display_width_when_ansi_and_wide_chars_are_present() {
        let text = format!("{BOLD_ON}你好{RESET} world");
        let lines = piped_lines(&text, 6);

        assert_eq!(lines.len(), 2);
        assert_eq!(strip_ansi(&lines[0]), "你好");
        assert_eq!(strip_ansi(&lines[1]), "world");
        assert!(lines.iter().all(|line| display_width(line) <= 6));
    }

    fn terminal_output(md: &str, cols: u16) -> String {
        let theme = crate::theme::Theme::Dark;
        let colors = Colors::for_theme(theme);
        let doc = crate::layout::build(
            md,
            &Config::default(),
            theme.into(),
            crate::layout::Output::Cat,
            false,
            None,
        );
        let mut out = CatOutput {
            inner: Vec::new(),
            quote: String::new(),
            margin: b"",
            wrap_width: Some(usize::from(cols)),
        };
        let screen = CellSize { cols, rows: 20 };
        for (i, _) in doc.display_lines(None, cols) {
            write_line(&mut out, &doc, i, CellMetrics::default(), screen, &colors);
        }
        String::from_utf8(out.inner).unwrap()
    }

    #[test]
    fn write_paragraph_wraps_quoted_content() {
        let colors = Colors::for_theme(crate::theme::Theme::Dark);
        let got = terminal_output("> alpha beta gamma", 8);
        let prefix = format!("{}│  {RESET}{}", colors.quote_bar, colors.quote_text);
        for word in ["alpha", "beta", "gamma"] {
            assert!(got.contains(&format!("{prefix}{word}{RESET}")));
        }
    }

    #[test]
    fn quoted_code_keeps_the_background_across_wraps_and_empty_lines() {
        let colors = Colors::for_theme(crate::theme::Theme::Dark);
        let got = terminal_output("> intro\n>\n> ~~~\n>   abcdefgh\n>\n>   z\n> ~~~", 11);
        assert_eq!(got.matches(&colors.code_bg).count(), 4);
        assert_eq!(
            strip_ansi(&got),
            "│  intro\n│  \n│    abcdef\n│  gh      \n│          \n│    z     \n"
        );
    }

    #[test]
    fn wrapping_counts_printed_urls_and_separates_all_data_rows() {
        let md = "| No | Value |\n|---|---|\n| A | first |\n| B | [guide](url) |\n| C | last |";
        let narrow = strip_ansi(&terminal_output(md, 12));
        let rows: Vec<_> = narrow.lines().map(str::trim_end).collect();
        assert_eq!(
            rows,
            [
                "No │ Value",
                "── ┼ ───────",
                "A  │ first",
                "",
                "B  │ guide",
                "   │ (url)",
                "",
                "C  │ last"
            ]
        );
        assert_eq!(terminal_output(md, 16).lines().count(), 5);

        let explicit = strip_ansi(&terminal_output(
            "| A | B |\n|---|---|\n| x | y<br>z |\n| a | b |",
            40,
        ));
        let rows: Vec<_> = explicit.lines().map(str::trim_end).collect();
        assert_eq!(&rows[2..], ["x  │  y", "   │  z", "", "a  │  b"]);
    }

    #[test]
    fn short_tails_borrow_text_across_style_boundaries() {
        assert_eq!(terminal_output("The quick fox", 9), "The\nquick fox\n");
        let got = terminal_output(
            "one two **three** is\n\n一二三四五六七八\n\n一二三四五六七八九。",
            14,
        );
        assert_eq!(
            strip_ansi(&got),
            "one two\nthree is\n\n一二三四五\n六七八\n\n一二三四五六\n七八九。\n"
        );
        assert!(got.contains(&format!("{BOLD_ON}three{RESET} is")));
    }
}
