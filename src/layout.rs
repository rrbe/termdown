use std::path::Path;
use std::sync::LazyLock;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rayon::prelude::*;
use two_face::re_exports::syntect::{easy::HighlightLines, parsing::SyntaxSet};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

use crate::config::Config;
use crate::frontmatter::{self, MetadataInfo};
use crate::render::{CellPixels, DocumentImage};
use crate::theme::{ResolvedTheme, Theme};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedDoc {
    pub lines: Vec<Line>,
    pub headings: Vec<HeadingEntry>,
    pub images: Vec<DocumentImage>,
    /// Parsed frontmatter, if the document opens with a YAML (`---`) or TOML
    /// (`+++`) metadata block. The block content never appears in `lines`
    /// regardless of [`config.metadata`]; renderers consult this field
    /// directly and decide how (or whether) to display it.
    pub metadata: Option<MetadataInfo>,
}

impl RenderedDoc {
    /// Images are assigned consecutive IDs, offset when a document joins TUI history.
    pub fn image(&self, id: u32) -> Option<&DocumentImage> {
        let index = id.checked_sub(self.images.first()?.id)?;
        self.images.get(index as usize)
    }

    /// Preserve logical indices even when the image layout includes the gap.
    pub fn display_lines(
        &self,
        pixels: Option<CellPixels>,
        cols: u16,
    ) -> impl Iterator<Item = (usize, &Line)> {
        self.lines
            .iter()
            .enumerate()
            .filter(move |&(index, line)| match (pixels, &line.kind) {
                (Some(_), LineKind::HeadingGap) => false,
                (Some(cell), LineKind::BeforeH3) => !self.h3_supplies_gap(index + 1, cell, cols),
                _ => true,
            })
    }

    // Between paragraphs, count the space above an H3 image toward the
    // separator. Keep at least half a row on each side of the heading.
    fn h3_supplies_gap(&self, index: usize, cell: CellPixels, cols: u16) -> bool {
        let LineKind::Heading { id: Some(id), .. } = self.lines[index].kind else {
            return false;
        };
        self.heading_before_paragraph(index)
            && self.image(id).is_some_and(|img| {
                cell.heading_fit(img, cols, true).offset_y >= cell.height.div_ceil(2)
            })
    }

    pub fn heading_before_paragraph(&self, index: usize) -> bool {
        matches!(
            self.lines.get(index + 1).map(|l| &l.kind),
            Some(LineKind::HeadingGap)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub spans: Vec<Span>,
    pub kind: LineKind,
}

impl Line {
    fn image(image: &DocumentImage, labels: String) -> Self {
        Self {
            spans: Vec::new(),
            kind: LineKind::BodyImage {
                id: image.id,
                width: image.px_width,
                height: image.px_height,
                labels,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
    Body,
    Heading {
        level: u8,
        id: Option<u32>, // Some for H1-H3 (image), None for H4-H6 (text)
    },
    CodeBlock {
        lang: Option<String>,
    },
    BodyImage {
        id: u32,
        width: u32,
        height: u32,
        labels: String,
    },
    BlockQuote {
        depth: u8,
    },
    ListItem {
        depth: u8,
    },
    Table,
    HorizontalRule,
    Blank,
    /// Separator between a regular paragraph and a third-level heading.
    BeforeH3,
    /// Separator between a rasterized heading and a regular paragraph.
    HeadingGap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text {
        content: String,
        style: Style,
    },
    HeadingImage {
        id: u32,
    },
    Link {
        content: String,
        url: String,
        style: Style,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub dim: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// 256-color index (what the existing style.rs already emits).
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingEntry {
    pub level: u8,
    pub text: String,
    pub line_index: usize,
}

struct ListState {
    ordered: bool,
    counter: u64,
}

pub fn build(
    md: &str,
    config: &Config,
    theme: ResolvedTheme,
    render_images: bool,
    source_path: Option<&Path>,
) -> RenderedDoc {
    let image_dir =
        render_images.then(|| source_path.and_then(Path::parent).unwrap_or(Path::new(".")));
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    // Both metadata block flavors are always enabled — they only ever match
    // at line 1 column 1, so they can't false-positive in regular content.
    // The `metadata` config knob gates *display*, not parsing.
    opts.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    opts.insert(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS);
    let mut parser = Parser::new_ext(md, opts);

    let mut lines: Vec<Line> = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut text_buf = String::new();
    let mut style = Style::default();
    let mut pending_link_url: Option<String> = None;
    let mut heading_level: u8 = 0;
    let mut paragraph_end = None;
    let mut heading_text = String::new();
    let mut images: Vec<DocumentImage> = Vec::new();
    let mut headings: Vec<HeadingEntry> = Vec::new();
    // Deferred so all H1-H3 rasterizations can run in parallel after the parse.
    struct Pending {
        level: u8,
        text: String,
        line_index: usize,
        before_paragraph: bool,
    }
    let mut pending_headings: Vec<Pending> = Vec::new();
    let mut quote_depth: u8 = 0;
    let mut list_stack: Vec<ListState> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<Span>>> = Vec::new();
    let mut current_row: Vec<Vec<Span>> = Vec::new();
    let mut in_table_header = false;
    let mut in_table = false;
    let mut in_item = false;
    let mut in_metadata_block: Option<pulldown_cmark::MetadataBlockKind> = None;
    let mut metadata_raw = String::new();
    let mut metadata: Option<MetadataInfo> = None;

    // Helper to decide whether a blank line is needed before the next block.
    // Returns true if a blank separator should be emitted.
    fn push_block_gap(lines: &mut Vec<Line>) {
        if !lines.is_empty() && !matches!(lines.last().map(|l| &l.kind), Some(LineKind::Blank)) {
            lines.push(Line {
                spans: vec![],
                kind: LineKind::Blank,
            });
        }
    }

    while let Some(event) = parser.next() {
        let paragraph_kind = || {
            if quote_depth > 0 {
                LineKind::BlockQuote { depth: quote_depth }
            } else if in_item {
                LineKind::ListItem {
                    depth: list_stack.len() as u8,
                }
            } else {
                LineKind::Body
            }
        };
        let image = match &event {
            Event::Start(Tag::Image { dest_url, .. }) => Some(ImageSource {
                src: dest_url.to_string(),
                alt: image_alt(&mut parser),
            }),
            Event::InlineHtml(tag) => html_images(tag).next().map(|(_, image)| image),
            _ => None,
        };
        if let Some(image) = image {
            if heading_level > 0 {
                heading_text.push_str(&image.alt);
                continue;
            }
            flush_text(&mut text_buf, &mut spans, &style);
            if let Some(mut line) = image.render(image_dir.filter(|_| !in_table), &mut images) {
                if spans.is_empty() {
                    push_block_gap(&mut lines);
                } else {
                    lines.push(Line {
                        spans: std::mem::take(&mut spans),
                        kind: paragraph_kind(),
                    });
                }
                if let Some(url) = pending_link_url.take() {
                    line.spans.push(Span::Link {
                        content: image.alt,
                        url,
                        style: style.clone(),
                    });
                }
                lines.push(line);
            } else if pending_link_url.is_some() {
                text_buf.push_str(&image.placeholder());
            } else {
                spans.push(dim_text(image.placeholder()));
            }
            continue;
        }

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                let gap = lines.len();
                push_block_gap(&mut lines);
                if level == pulldown_cmark::HeadingLevel::H3 && paragraph_end == Some(gap) {
                    lines[gap].kind = LineKind::BeforeH3;
                }
                heading_level = match level {
                    pulldown_cmark::HeadingLevel::H1 => 1,
                    pulldown_cmark::HeadingLevel::H2 => 2,
                    pulldown_cmark::HeadingLevel::H3 => 3,
                    pulldown_cmark::HeadingLevel::H4 => 4,
                    pulldown_cmark::HeadingLevel::H5 => 5,
                    pulldown_cmark::HeadingLevel::H6 => 6,
                };
                heading_text.clear();
            }
            Event::End(TagEnd::Heading(_)) => {
                let text = std::mem::take(&mut heading_text);
                headings.push(HeadingEntry {
                    level: heading_level,
                    text: text.clone(),
                    line_index: lines.len(),
                });

                // Seed with the bold-text fallback; the parallel pass below
                // overwrites it with a HeadingImage span on rasterization
                // success, leaves it as-is on failure.
                let fallback_spans = vec![Span::Text {
                    content: text.clone(),
                    style: Style {
                        bold: true,
                        ..Style::default()
                    },
                }];
                let line_index = lines.len();
                lines.push(Line {
                    spans: fallback_spans,
                    kind: LineKind::Heading {
                        level: heading_level,
                        id: None,
                    },
                });
                if heading_level <= 3 {
                    pending_headings.push(Pending {
                        level: heading_level,
                        text,
                        line_index,
                        before_paragraph: false,
                    });
                }
                heading_level = 0;
            }
            Event::Start(Tag::Paragraph) if quote_depth == 0 && !in_item => {
                if let Some(heading) = pending_headings.last_mut() {
                    if heading.line_index + 1 == lines.len() {
                        heading.before_paragraph = true;
                    }
                }
                push_block_gap(&mut lines);
            }
            Event::End(TagEnd::Paragraph) => {
                flush_text(&mut text_buf, &mut spans, &style);
                let kind = paragraph_kind();
                if !spans.is_empty() {
                    if matches!(kind, LineKind::Body) {
                        paragraph_end = Some(lines.len() + 1);
                    }
                    lines.push(Line {
                        spans: std::mem::take(&mut spans),
                        kind,
                    });
                }
            }
            Event::Start(Tag::Strong) => {
                flush_text(&mut text_buf, &mut spans, &style);
                style.bold = true;
            }
            Event::End(TagEnd::Strong) => {
                flush_text(&mut text_buf, &mut spans, &style);
                style.bold = false;
            }
            Event::Start(Tag::Emphasis) => {
                flush_text(&mut text_buf, &mut spans, &style);
                style.italic = true;
            }
            Event::End(TagEnd::Emphasis) => {
                flush_text(&mut text_buf, &mut spans, &style);
                style.italic = false;
            }
            Event::Start(Tag::Strikethrough) => {
                flush_text(&mut text_buf, &mut spans, &style);
                style.strikethrough = true;
            }
            Event::End(TagEnd::Strikethrough) => {
                flush_text(&mut text_buf, &mut spans, &style);
                style.strikethrough = false;
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                flush_text(&mut text_buf, &mut spans, &style);
                pending_link_url = Some(dest_url.to_string());
            }
            Event::End(TagEnd::Link) => {
                if let Some(url) = pending_link_url.take() {
                    let content = std::mem::take(&mut text_buf);
                    spans.push(Span::Link {
                        content,
                        url,
                        style: style.clone(),
                    });
                }
            }
            Event::Code(code) => {
                flush_text(&mut text_buf, &mut spans, &style);
                let mut code_style = style.clone();
                code_style.bg = Some(Color::Indexed(236));
                code_style.fg = Some(Color::Indexed(213));
                // Mirror the legacy renderer, which padded inline code with one
                // space on each side so the colored background isn't flush against
                // surrounding text.
                spans.push(Span::Text {
                    content: format!(" {code} "),
                    style: code_style,
                });
            }
            Event::Start(Tag::MetadataBlock(kind)) => {
                in_metadata_block = Some(kind);
                metadata_raw.clear();
            }
            Event::End(TagEnd::MetadataBlock(_)) => {
                if let Some(kind) = in_metadata_block.take() {
                    metadata = Some(frontmatter::parse(&metadata_raw, kind.into()));
                }
                metadata_raw.clear();
            }
            Event::Text(t) if in_metadata_block.is_some() => {
                metadata_raw.push_str(&t);
            }
            Event::Text(t) => {
                if heading_level > 0 {
                    heading_text.push_str(&t);
                } else {
                    text_buf.push_str(&t);
                }
            }
            Event::Start(Tag::BlockQuote(..)) => {
                if quote_depth == 0 {
                    push_block_gap(&mut lines);
                }
                quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(..)) => quote_depth = quote_depth.saturating_sub(1),

            Event::Start(Tag::List(start)) => {
                if list_stack.is_empty() && !in_item {
                    push_block_gap(&mut lines);
                } else if in_item {
                    // Nested list: flush the current parent-item prefix+content
                    // as its own ListItem line before emitting the sublist.
                    flush_text(&mut text_buf, &mut spans, &style);
                    if !spans.is_empty() {
                        let depth = list_stack.len() as u8;
                        lines.push(Line {
                            spans: std::mem::take(&mut spans),
                            kind: LineKind::ListItem { depth },
                        });
                    }
                }
                list_stack.push(ListState {
                    ordered: start.is_some(),
                    counter: start.unwrap_or(1),
                });
            }
            Event::End(TagEnd::List(..)) => {
                list_stack.pop();
            }

            Event::Start(Tag::Item) => {
                in_item = true;
                // Reset the per-item buffer and seed it with the marker that this
                // item needs (bullet or number). Indentation is baked in so cat
                // and TUI can emit the spans verbatim.
                spans.clear();
                text_buf.clear();
                let depth = list_stack.len();
                let indent = "  ".repeat(depth);
                if let Some(state) = list_stack.last_mut() {
                    if state.ordered {
                        text_buf.push_str(&format!("{indent}{}. ", state.counter));
                        state.counter += 1;
                    } else {
                        text_buf.push_str(&format!("{indent}\u{2022} "));
                    }
                }
            }
            Event::End(TagEnd::Item) => {
                flush_text(&mut text_buf, &mut spans, &style);
                let depth = list_stack.len() as u8;
                // If `spans` only contains the bullet/number marker we originally
                // seeded, that means the item was entirely consumed by a nested
                // list (which already emitted its own parent line). Skip the
                // phantom empty line in that case.
                let only_marker = spans.len() == 1
                    && matches!(
                        &spans[0],
                        Span::Text { content, .. } if content.trim_end().ends_with('.')
                            || content.trim_end().ends_with('\u{2022}')
                    );
                if !spans.is_empty() && !only_marker {
                    lines.push(Line {
                        spans: std::mem::take(&mut spans),
                        kind: LineKind::ListItem { depth },
                    });
                } else {
                    spans.clear();
                }
                in_item = false;
            }

            Event::Start(Tag::CodeBlock(kind)) => {
                push_block_gap(&mut lines);
                let lang = match kind {
                    pulldown_cmark::CodeBlockKind::Fenced(info) if !info.is_empty() => {
                        Some(info.into_string())
                    }
                    _ => None,
                };
                let mut source = String::new();
                for event in parser.by_ref() {
                    match event {
                        Event::Text(text) => source.push_str(&text),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                let language = lang.as_deref().and_then(|s| s.split_whitespace().next());
                if render_images && language == Some("mermaid") {
                    if let Some(diagram) = crate::mermaid::render(&source, theme.base) {
                        let image = DocumentImage {
                            id: images.len() as u32 + 1,
                            png: diagram.png,
                            px_width: diagram.width,
                            px_height: diagram.height,
                        };
                        lines.push(Line::image(&image, diagram.labels));
                        images.push(image);
                        continue;
                    }
                }
                let highlighter = language.and_then(|token| code_highlighter(token, theme.base));
                push_code_lines(&mut lines, &source, &lang, highlighter);
            }

            Event::Rule => {
                push_block_gap(&mut lines);
                lines.push(Line {
                    spans: vec![],
                    kind: LineKind::HorizontalRule,
                });
            }

            // Tables
            Event::Start(Tag::Table(..)) => {
                push_block_gap(&mut lines);
                in_table = true;
                table_rows.clear();
                in_table_header = false;
            }
            Event::End(TagEnd::Table) => {
                in_table = false;
                emit_table(&mut lines, &table_rows);
                table_rows.clear();
            }
            Event::Start(Tag::TableHead) => {
                in_table_header = true;
                current_row.clear();
            }
            Event::End(TagEnd::TableHead) => {
                table_rows.push(std::mem::take(&mut current_row));
                in_table_header = false;
            }
            Event::Start(Tag::TableRow) => {
                current_row.clear();
            }
            Event::End(TagEnd::TableRow) => {
                table_rows.push(std::mem::take(&mut current_row));
            }
            Event::Start(Tag::TableCell) => {
                spans.clear();
                text_buf.clear();
            }
            Event::End(TagEnd::TableCell) => {
                flush_text(&mut text_buf, &mut spans, &style);
                if in_table_header {
                    for s in spans.iter_mut() {
                        if let Span::Text { style, .. } = s {
                            style.bold = true;
                        }
                    }
                }
                current_row.push(std::mem::take(&mut spans));
            }

            // Task list marker: replace the bullet that Start(Item) seeded with
            // the task-box marker, following glow's style.
            Event::TaskListMarker(checked) => {
                let marker = if checked { "[\u{2713}] " } else { "[ ] " };
                if let Some(pos) = text_buf.rfind('\u{2022}') {
                    let end = pos + '\u{2022}'.len_utf8() + " ".len();
                    text_buf.replace_range(pos..end, marker);
                }
            }

            Event::Start(Tag::HtmlBlock) => {
                push_block_gap(&mut lines);
                let mut html = String::new();
                for event in parser.by_ref() {
                    match event {
                        Event::Html(text) => html.push_str(&text),
                        Event::End(TagEnd::HtmlBlock) => break,
                        _ => {}
                    }
                }
                let html = strip_html_comments(&html);
                let mut start = 0;
                for (range, image) in html_images(&html) {
                    push_html_text(&mut lines, &html[start..range.start]);
                    if let Some(line) = image.render(image_dir, &mut images) {
                        lines.push(line);
                    } else {
                        push_html_text(&mut lines, &image.placeholder());
                    }
                    start = range.end;
                }
                push_html_text(&mut lines, &html[start..]);
            }
            Event::Html(text) => push_html_text(&mut lines, &text),

            // Inline HTML — interpret the common formatting tags (<b>, <i>, <u>,
            // <s>/<del>/<strike>, <code>/<kbd>), handle `<br/>` / `<hr/>`, and
            // drop everything else (comments, unknown tags, DOCTYPE, <?xml?>…).
            Event::InlineHtml(s) => match parse_html_fragment(&s) {
                HtmlFragment::Comment | HtmlFragment::Other => {}
                HtmlFragment::SelfClose { name } => {
                    if name.eq_ignore_ascii_case("br") {
                        // Flush what we have as its own line in the current block.
                        flush_text(&mut text_buf, &mut spans, &style);
                        if !spans.is_empty() {
                            lines.push(Line {
                                spans: std::mem::take(&mut spans),
                                kind: paragraph_kind(),
                            });
                        }
                    } else if name.eq_ignore_ascii_case("hr") {
                        flush_text(&mut text_buf, &mut spans, &style);
                        if !spans.is_empty() {
                            let kind = if quote_depth > 0 {
                                LineKind::BlockQuote { depth: quote_depth }
                            } else {
                                LineKind::Body
                            };
                            lines.push(Line {
                                spans: std::mem::take(&mut spans),
                                kind,
                            });
                        }
                        lines.push(Line {
                            spans: vec![],
                            kind: LineKind::HorizontalRule,
                        });
                    }
                }
                HtmlFragment::Open { name } => {
                    if heading_level == 0 {
                        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, name);
                    }
                }
                HtmlFragment::Close { name } => {
                    if heading_level == 0 {
                        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, name);
                    }
                }
            },

            // Breaks — a SoftBreak or HardBreak inside a paragraph flushes the
            // accumulated line as a new Body/Quote/ListItem line (mirrors the
            // legacy `flush_line` behavior).
            Event::SoftBreak | Event::HardBreak => {
                if heading_level > 0 {
                    heading_text.push(' ');
                } else {
                    flush_text(&mut text_buf, &mut spans, &style);
                    if !spans.is_empty() {
                        lines.push(Line {
                            spans: std::mem::take(&mut spans),
                            kind: paragraph_kind(),
                        });
                    }
                    // If we're inside a list item, indent the continuation so
                    // the next line lines up under the content column (after
                    // the bullet/number marker).
                    if in_item {
                        let depth = list_stack.len();
                        let indent = "  ".repeat(depth);
                        text_buf.push_str(&format!("{indent}  "));
                    }
                }
            }

            _ => {}
        }
    }

    let results: Vec<Option<(Vec<u8>, u32, u32)>> = pending_headings
        .par_iter()
        .map(|p| crate::render::render_heading(&p.text, p.level, config, theme))
        .collect();

    // Assign heading IDs in document order after the body images.
    for (p, result) in pending_headings.into_iter().zip(results) {
        if let Some((png, px_width, px_height)) = result {
            let id = images.len() as u32 + 1;
            images.push(DocumentImage {
                id,
                png,
                px_width,
                px_height,
            });
            if p.before_paragraph
                && matches!(
                    lines.get(p.line_index + 2).map(|l| &l.kind),
                    Some(LineKind::Body)
                )
            {
                lines[p.line_index + 1].kind = LineKind::HeadingGap;
            }
            let line = &mut lines[p.line_index];
            line.spans = vec![Span::HeadingImage { id }];
            line.kind = LineKind::Heading {
                level: p.level,
                id: Some(id),
            };
        }
    }

    RenderedDoc {
        lines,
        headings,
        images,
        metadata,
    }
}

static CODE_SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);

fn code_highlighter(language: &str, theme: Theme) -> Option<HighlightLines<'static>> {
    static THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

    let token = if language.eq_ignore_ascii_case("shell") {
        "sh"
    } else {
        language
    };
    let syntax = CODE_SYNTAXES.find_syntax_by_token(token)?;
    let palette = match theme {
        Theme::Dark => EmbeddedThemeName::ColdarkDark,
        Theme::Light => EmbeddedThemeName::ColdarkCold,
    };
    Some(HighlightLines::new(syntax, &THEMES[palette]))
}

fn push_code_lines(
    lines: &mut Vec<Line>,
    source: &str,
    lang: &Option<String>,
    mut highlighter: Option<HighlightLines<'_>>,
) {
    for line in source.lines() {
        let tokens = highlighter
            .as_mut()
            .and_then(|h| h.highlight_line(line, &CODE_SYNTAXES).ok());
        let spans = match tokens {
            Some(tokens) => tokens
                .into_iter()
                .map(|(token, text)| {
                    let fg = token.foreground;
                    Span::Text {
                        content: text.to_owned(),
                        style: Style {
                            fg: Some(Color::Rgb(fg.r, fg.g, fg.b)),
                            ..Style::default()
                        },
                    }
                })
                .collect(),
            None => vec![Span::Text {
                content: line.to_owned(),
                style: Style::default(),
            }],
        };
        lines.push(Line {
            spans,
            kind: LineKind::CodeBlock { lang: lang.clone() },
        });
    }
}

struct ImageSource {
    src: String,
    alt: String,
}

impl ImageSource {
    fn render(&self, dir: Option<&Path>, images: &mut Vec<DocumentImage>) -> Option<Line> {
        let image = DocumentImage::from_local(images.len() as u32 + 1, dir?, &self.src)?;
        let line = Line::image(&image, self.alt.clone());
        images.push(image);
        Some(line)
    }

    fn placeholder(&self) -> String {
        format!("[🖼 {}]({})", self.alt, self.src)
    }
}

/// Keep byte ranges so block HTML around an image can still be printed verbatim.
fn html_images(html: &str) -> impl Iterator<Item = (std::ops::Range<usize>, ImageSource)> + '_ {
    use html5gum::{DefaultEmitter, Token, Tokenizer};

    let mut emitter = DefaultEmitter::<usize>::new_with_span();
    emitter.naively_switch_states(true);
    Tokenizer::new_with_emitter(html, emitter).filter_map(|token| {
        let Token::StartTag(mut tag) = token.ok()? else {
            return None;
        };
        if tag.name != b"img" {
            return None;
        }
        let mut attr = |key: &[u8]| {
            let value = String::from_utf8(tag.attributes.remove(key)?.value.0).ok()?;
            // Character references in HTML can decode to terminal controls.
            Some(value.replace(char::is_control, " "))
        };
        let src = attr(b"src")?;
        let alt = attr(b"alt").unwrap_or_default();
        Some((tag.span.start..tag.span.end, ImageSource { src, alt }))
    })
}

fn dim_text(content: String) -> Span {
    Span::Text {
        content,
        style: Style {
            dim: true,
            ..Style::default()
        },
    }
}

fn push_html_text(lines: &mut Vec<Line>, html: &str) {
    for line in html.lines().filter(|l| !l.trim().is_empty()) {
        lines.push(Line {
            spans: vec![dim_text(line.to_owned())],
            kind: LineKind::Body,
        });
    }
}

// ─── Inline HTML helpers ────────────────────────────────────────────────────

enum HtmlFragment<'a> {
    Comment,
    Open { name: &'a str },
    Close { name: &'a str },
    SelfClose { name: &'a str },
    Other,
}

fn html_tag_name(s: &str) -> &str {
    let end = s
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(s.len());
    &s[..end]
}

fn parse_html_fragment(s: &str) -> HtmlFragment<'_> {
    let s = s.trim();
    if !s.starts_with('<') || !s.ends_with('>') {
        return HtmlFragment::Other;
    }
    if s.starts_with("<!--") {
        return HtmlFragment::Comment;
    }
    if s.starts_with("<!") || s.starts_with("<?") {
        return HtmlFragment::Other;
    }
    if let Some(inner) = s.strip_prefix("</").and_then(|v| v.strip_suffix('>')) {
        let name = html_tag_name(inner);
        if name.is_empty() {
            return HtmlFragment::Other;
        }
        return HtmlFragment::Close { name };
    }
    let inner = &s[1..s.len() - 1];
    let (inner, self_close) = match inner.strip_suffix('/') {
        Some(i) => (i.trim_end(), true),
        None => (inner, false),
    };
    let name = html_tag_name(inner);
    if name.is_empty() {
        return HtmlFragment::Other;
    }
    if self_close {
        HtmlFragment::SelfClose { name }
    } else {
        HtmlFragment::Open { name }
    }
}

/// Apply an `<open>` inline-HTML tag, converting known formatting tags to a
/// style change on the running `style`. Unknown tags are silently dropped —
/// matching the legacy renderer's behavior of stripping unsupported HTML.
fn apply_inline_tag_on(
    text_buf: &mut String,
    spans: &mut Vec<Span>,
    style: &mut Style,
    name: &str,
) {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "b" | "strong" => {
            flush_text(text_buf, spans, style);
            style.bold = true;
        }
        "i" | "em" => {
            flush_text(text_buf, spans, style);
            style.italic = true;
        }
        "u" => {
            flush_text(text_buf, spans, style);
            style.underline = true;
        }
        "s" | "del" | "strike" => {
            flush_text(text_buf, spans, style);
            style.strikethrough = true;
        }
        "code" | "kbd" => {
            flush_text(text_buf, spans, style);
            // Emit a zero-length styled span marker by pushing an empty span
            // with the code style; subsequent Text events accumulate into
            // text_buf under the code style.
            *style = Style {
                bg: Some(Color::Indexed(236)),
                fg: Some(Color::Indexed(213)),
                ..style.clone()
            };
            // Add opening padding space (matches legacy "{code_bg}{code_fg} ...")
            text_buf.push(' ');
        }
        _ => {}
    }
}

fn apply_inline_tag_off(
    text_buf: &mut String,
    spans: &mut Vec<Span>,
    style: &mut Style,
    name: &str,
) {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "b" | "strong" => {
            flush_text(text_buf, spans, style);
            style.bold = false;
        }
        "i" | "em" => {
            flush_text(text_buf, spans, style);
            style.italic = false;
        }
        "u" => {
            flush_text(text_buf, spans, style);
            style.underline = false;
        }
        "s" | "del" | "strike" => {
            flush_text(text_buf, spans, style);
            style.strikethrough = false;
        }
        "code" | "kbd" => {
            // Trailing space closes the padded code region.
            text_buf.push(' ');
            flush_text(text_buf, spans, style);
            style.bg = None;
            style.fg = None;
        }
        _ => {}
    }
}

/// Remove `<!-- ... -->` spans from `s`, including spans that cross newlines.
/// Unterminated comments drop the tail of the input.
fn strip_html_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start + 4..].find("-->") {
            Some(end) => rest = &rest[start + 4 + end + 3..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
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
    match span {
        Span::Text { content, .. } | Span::Link { content, .. } => {
            crate::style::display_width(content)
        }
        Span::HeadingImage { .. } => 0,
    }
}

/// Read the description independently of the surrounding paragraph and its styles.
fn image_alt(parser: &mut Parser<'_>) -> String {
    let mut alt = String::new();
    let mut depth = 1;
    for event in parser {
        match event {
            Event::Start(Tag::Image { .. }) => depth += 1,
            Event::End(TagEnd::Image) => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Event::Text(text) | Event::Code(text) => alt.push_str(&text),
            Event::SoftBreak | Event::HardBreak => alt.push(' '),
            _ => {}
        }
    }
    alt
}

/// Flush the pending plain-text buffer into a styled span and clear it.
fn flush_text(text_buf: &mut String, spans: &mut Vec<Span>, style: &Style) {
    if !text_buf.is_empty() {
        spans.push(Span::Text {
            content: std::mem::take(text_buf),
            style: style.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_compile() {
        let _ = RenderedDoc {
            lines: vec![Line {
                spans: vec![Span::Text {
                    content: "hi".into(),
                    style: Style::default(),
                }],
                kind: LineKind::Body,
            }],
            headings: vec![],
            images: vec![],
            metadata: None,
        };
    }

    use crate::config::Config;
    use crate::theme::Theme;

    fn build_plain(md: &str) -> RenderedDoc {
        let cfg = Config::default();
        super::build(md, &cfg, Theme::Dark.into(), false, None)
    }

    #[test]
    fn build_single_paragraph() {
        let doc = build_plain("hello world\n");
        assert!(doc.lines.iter().any(
            |l| matches!(l.kind, LineKind::Body) && spans_plain_text(&l.spans) == "hello world"
        ));
    }

    #[test]
    fn renders_each_mermaid_block_and_keeps_invalid_source() {
        let doc = super::build(
            "## Diagrams\n\n```mermaid\nflowchart LR\nA[Ready & set] --> B[Done]\n```\n\n\
             ```mermaid\nsequenceDiagram\nAlice->>Bob: Hello\n```\n\n\
             ```mermaid\nthis is invalid\n```\n\nAfter the diagrams.\n",
            &Config::default(),
            Theme::Dark.into(),
            true,
            None,
        );
        let diagrams: Vec<_> = doc
            .lines
            .iter()
            .filter_map(|line| match line.kind {
                LineKind::BodyImage {
                    id, width, height, ..
                } => Some((id, width, height)),
                _ => None,
            })
            .collect();
        assert_eq!(diagrams.len(), 2);
        for (id, width, height) in diagrams {
            let image = doc.images.iter().find(|image| image.id == id).unwrap();
            assert!(image.png.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(width > 0 && height > 0);
        }
        assert!(doc.lines.iter().any(|line| {
            matches!(&line.kind, LineKind::CodeBlock { lang: Some(lang) } if lang == "mermaid")
                && spans_plain_text(&line.spans) == "this is invalid"
        }));
        assert_eq!(
            spans_plain_text(&doc.lines.last().unwrap().spans),
            "After the diagrams."
        );
    }

    fn spans_plain_text(spans: &[Span]) -> String {
        let mut out = String::new();
        for s in spans {
            match s {
                Span::Text { content, .. } => out.push_str(content),
                Span::Link { content, .. } => out.push_str(content),
                Span::HeadingImage { .. } => {}
            }
        }
        out
    }

    #[test]
    fn build_inline_bold_and_italic() {
        let doc = build_plain("hello **bold** and *it*\n");
        let line = doc
            .lines
            .iter()
            .find(|l| matches!(l.kind, LineKind::Body))
            .unwrap();

        let bold_span = line
            .spans
            .iter()
            .find(|s| matches!(s, Span::Text { style, .. } if style.bold));
        let italic_span = line
            .spans
            .iter()
            .find(|s| matches!(s, Span::Text { style, .. } if style.italic));

        assert!(matches!(bold_span, Some(Span::Text { content, .. }) if content == "bold"));
        assert!(matches!(italic_span, Some(Span::Text { content, .. }) if content == "it"));
    }

    #[test]
    fn build_inline_strikethrough() {
        let doc = build_plain("keep ~~drop~~ go\n");
        let line = doc
            .lines
            .iter()
            .find(|l| matches!(l.kind, LineKind::Body))
            .unwrap();
        let strike = line
            .spans
            .iter()
            .find(|s| matches!(s, Span::Text { style, .. } if style.strikethrough));
        assert!(matches!(strike, Some(Span::Text { content, .. }) if content == "drop"));
    }

    #[test]
    fn build_link_becomes_link_span() {
        let doc = build_plain("see [docs](https://example.com) now\n");
        let line = doc
            .lines
            .iter()
            .find(|l| matches!(l.kind, LineKind::Body))
            .unwrap();
        let link = line.spans.iter().find_map(|s| match s {
            Span::Link { content, url, .. } => Some((content.clone(), url.clone())),
            _ => None,
        });
        assert_eq!(link, Some(("docs".into(), "https://example.com".into())));
    }

    #[test]
    fn build_inline_code_has_styled_bg() {
        let doc = build_plain("run `ls` now\n");
        let line = doc
            .lines
            .iter()
            .find(|l| matches!(l.kind, LineKind::Body))
            .unwrap();
        let code = line.spans.iter().find_map(|s| match s {
            // Layout pads inline code with a space on each side so the
            // colored background isn't flush against neighboring text.
            Span::Text { content, style } if content.trim() == "ls" && style.bg.is_some() => {
                Some(())
            }
            _ => None,
        });
        assert!(code.is_some());
    }

    #[test]
    fn build_h1_emits_heading_line_and_entry() {
        let md = "# Title\n\nbody\n";
        let doc = build_plain(md);

        let heading_line = doc
            .lines
            .iter()
            .find(|l| matches!(l.kind, LineKind::Heading { level: 1, .. }))
            .expect("H1 line should exist");

        // Either image span (if fonts resolved) or text fallback — both are valid.
        let ok = heading_line
            .spans
            .iter()
            .any(|s| matches!(s, Span::HeadingImage { .. }))
            || heading_line.spans.iter().any(|s| {
                matches!(
                    s,
                    Span::Text { content, style } if content == "Title" && style.bold
                )
            });
        assert!(ok);

        let entry = doc.headings.iter().find(|h| h.level == 1);
        assert!(matches!(entry, Some(e) if e.text == "Title"));
    }

    #[test]
    fn only_image_headings_before_paragraphs_absorb_the_separator() {
        for prefix in ["#", "##", "###"] {
            let doc = build_plain(&format!("{prefix} Title\n\nParagraph\n\n## Next"));
            let indices = |pixels| {
                doc.display_lines(pixels, 80)
                    .map(|(i, _)| i)
                    .collect::<Vec<_>>()
            };
            assert_eq!(indices(Some(CellPixels::default())), [0, 2, 3, 4]);
            assert_eq!(indices(None), [0, 1, 2, 3, 4]);
            assert_eq!(doc.headings[1].line_index, 4);
        }
        for next in [
            "### Next",
            "- item",
            "```\ncode\n```",
            "> quote",
            "<div>html</div>",
        ] {
            let doc = build_plain(&format!("## Title\n\n{next}"));
            assert_eq!(
                doc.display_lines(Some(CellPixels::default()), 80).count(),
                doc.lines.len(),
                "{next}"
            );
        }
    }

    #[test]
    fn h3_keeps_the_separator_after_other_blocks() {
        let cell = CellPixels {
            width: 16,
            height: 40,
        };
        for first in [
            "<div>Intro</div>",
            "- item",
            "> note",
            "## Section",
            "```\ncode\n```",
        ] {
            let mut doc = build_plain(&format!("{first}\n\n### Title\n\nBody"));
            let heading = doc.headings.last().unwrap().line_index;
            doc.images.last_mut().unwrap().px_height = 61;
            assert!(
                doc.display_lines(Some(cell), 80)
                    .any(|(i, _)| i == heading - 1),
                "{first}"
            );
        }
    }

    #[test]
    fn build_h5_emits_text_only_line() {
        let doc = build_plain("##### tiny\n");
        let line = doc
            .lines
            .iter()
            .find(|l| matches!(l.kind, LineKind::Heading { level: 5, id: None }))
            .expect("H5 line should exist with id=None");
        let bold = line.spans.iter().any(|s| {
            matches!(
                s,
                Span::Text { content, style } if content == "tiny" && style.bold
            )
        });
        assert!(bold);
    }

    #[test]
    fn build_h1_h2_h3_get_unique_image_ids() {
        // Only meaningful when fonts are present; assert uniqueness *if* multiple images produced.
        let doc = build_plain("# A\n\n## B\n\n### C\n");
        let ids: Vec<u32> = doc.images.iter().map(|i| i.id).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(ids.len(), sorted.len(), "image ids should be unique");
    }

    #[test]
    fn build_blockquote_carries_depth() {
        let doc = build_plain("> quoted\n");
        assert!(doc
            .lines
            .iter()
            .any(|l| matches!(l.kind, LineKind::BlockQuote { depth: 1 })));
    }

    #[test]
    fn build_unordered_list_item_has_depth() {
        let doc = build_plain("- a\n- b\n");
        let items: Vec<_> = doc
            .lines
            .iter()
            .filter(|l| matches!(l.kind, LineKind::ListItem { depth: 1 }))
            .collect();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn build_rule_emits_horizontal_rule_line() {
        let doc = build_plain("---\n");
        assert!(doc
            .lines
            .iter()
            .any(|l| matches!(l.kind, LineKind::HorizontalRule)));
    }

    #[test]
    fn build_code_block_emits_codeblock_lines_with_lang() {
        let doc = build_plain("```rust\nfn main() {}\n```\n");
        let has_lang = doc.lines.iter().any(|l| {
            matches!(
                &l.kind,
                LineKind::CodeBlock { lang: Some(s) } if s == "rust"
            )
        });
        assert!(has_lang);
    }

    #[test]
    fn renders_code_block_contents() {
        for (md, expected) in [
            ("```rust\nlet value = 42;\n```", vec!["let value = 42;"]),
            ("> ~~~~ lang extra\r\n> ```\r\n> ~~~~~", vec!["```"]),
            ("```\n```", vec![]),
            ("````md\n```", vec!["```"]),
            ("```rust", vec![]),
            ("~~~rust 注释\t'例'\u{1b}\u{9b}\n~~~", vec![]),
            ("    indented", vec!["indented"]),
        ] {
            let doc = build_plain(md);
            let text: Vec<_> = doc
                .lines
                .iter()
                .map(|line| spans_plain_text(&line.spans))
                .collect();
            assert_eq!(text, expected, "{md:?}");
        }
    }

    #[test]
    fn build_table_emits_table_lines() {
        let doc = build_plain("| A | B |\n| - | - |\n| x | y |\n");
        let rows: Vec<_> = doc
            .lines
            .iter()
            .filter(|l| matches!(l.kind, LineKind::Table))
            .collect();
        // Header + separator + body = 3 lines minimum.
        assert!(rows.len() >= 3);
    }

    #[test]
    fn build_task_list_marker_replaces_bullet() {
        let doc = build_plain("- [x] done\n- [ ] todo\n");
        let items: Vec<_> = doc
            .lines
            .iter()
            .filter(|l| matches!(l.kind, LineKind::ListItem { .. }))
            .collect();
        assert_eq!(items.len(), 2);
        let first = spans_plain_text(&items[0].spans);
        let second = spans_plain_text(&items[1].spans);
        assert!(first.contains("[✓]") || first.contains("[x]"));
        assert!(second.contains("[ ]"));
    }

    #[test]
    fn image_placeholders_keep_surrounding_text_inline() {
        for url in ["https://example.com/x.png", "missing.png", "Cargo.toml"] {
            let doc = build(
                &format!("before ![**alt**]({url}) after"),
                &Config::default(),
                Theme::Dark.into(),
                true,
                None,
            );
            assert!(doc.images.is_empty());
            assert_eq!(doc.lines.len(), 1);
            assert_eq!(
                spans_plain_text(&doc.lines[0].spans),
                format!("before [🖼 alt]({url}) after")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_image_formats_produce_searchable_png_previews() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("doc.md");
        let image = image::RgbImage::from_pixel(12, 8, image::Rgb([80, 120, 220]));
        for (ext, markdown) in [
            ("png", "![Blue sky](photo.png)"),
            ("jpg", "![Blue sky][sky]\n\n[sky]: photo.jpg"),
            ("gif", "<img src='photo.gif' alt='Blue sky' />"),
            (
                "webp",
                "Intro\n<br><br>\n<img src=\"photo.webp\" width=\"680\" alt=\"Blue sky\">",
            ),
        ] {
            image.save(dir.path().join(format!("photo.{ext}"))).unwrap();
            let doc = build(
                markdown,
                &Config::default(),
                Theme::Dark.into(),
                true,
                Some(&source),
            );
            let LineKind::BodyImage { id, labels, .. } = &doc.lines.last().unwrap().kind else {
                panic!("missing {ext} image");
            };
            assert_eq!(labels, "Blue sky");
            let preview = image::load_from_memory_with_format(
                &doc.image(*id).unwrap().png,
                image::ImageFormat::Png,
            )
            .unwrap();
            assert_eq!((preview.width(), preview.height()), (12, 8));
            assert!(preview.to_rgb8().get_pixel(0, 0)[2] > 200);
        }
    }

    #[test]
    fn html_images_keep_alt_text_and_skip_comments() {
        let doc = build_plain(
            "Intro <IMG alt='A &amp; B' src=\"demo.png\" width=\"680\"> end\n\n\
             <div>图<!-- <img src='hidden.png'> --><img src='pic.png' alt='示例'/>文</div>",
        );
        let text: Vec<_> = doc
            .lines
            .iter()
            .map(|line| spans_plain_text(&line.spans))
            .collect();
        assert_eq!(
            text,
            [
                "Intro [🖼 A & B](demo.png) end",
                "",
                "<div>图",
                "[🖼 示例](pic.png)",
                "文</div>",
            ]
        );
    }

    #[test]
    fn build_html_block_emits_body_line_per_source_line() {
        let doc = build_plain("<div>\n<p>x</p>\n</div>\n");
        let html_text: Vec<_> = doc
            .lines
            .iter()
            .filter_map(|l| {
                if matches!(l.kind, LineKind::Body) {
                    Some(spans_plain_text(&l.spans))
                } else {
                    None
                }
            })
            .collect();
        let joined = html_text.join("\n");
        assert!(joined.contains("<div>"));
        assert!(joined.contains("<p>x</p>"));
        assert!(joined.contains("</div>"));
    }

    // ── HTML helper tests (migrated from markdown.rs) ────────────────────────

    #[test]
    fn parse_html_fragment_recognizes_every_shape() {
        assert!(matches!(
            parse_html_fragment("<!-- hi -->"),
            HtmlFragment::Comment
        ));
        assert!(matches!(
            parse_html_fragment("<?xml?>"),
            HtmlFragment::Other
        ));
        assert!(matches!(
            parse_html_fragment("<!DOCTYPE html>"),
            HtmlFragment::Other
        ));
        assert!(matches!(
            parse_html_fragment("<br/>"),
            HtmlFragment::SelfClose { name } if name == "br"
        ));
        assert!(matches!(
            parse_html_fragment("<br />"),
            HtmlFragment::SelfClose { name } if name == "br"
        ));
        assert!(matches!(
            parse_html_fragment("<b>"),
            HtmlFragment::Open { name } if name == "b"
        ));
        assert!(matches!(
            parse_html_fragment("<span style=\"color:red\">"),
            HtmlFragment::Open { name } if name == "span"
        ));
        assert!(matches!(
            parse_html_fragment("</STRONG>"),
            HtmlFragment::Close { name } if name.eq_ignore_ascii_case("strong")
        ));
        assert!(matches!(
            parse_html_fragment("not a tag"),
            HtmlFragment::Other
        ));
    }

    // The legacy `inline_tag_on`/`inline_tag_off` were replaced by
    // `apply_inline_tag_on`/`apply_inline_tag_off`, which mutate a `Style`
    // instead of returning ANSI strings.  We test the same behavioral intent:
    // known formatting tags toggle the corresponding style fields.
    #[test]
    fn apply_inline_tag_on_off_maps_known_format_tags() {
        let mut text_buf = String::new();
        let mut spans: Vec<Span> = Vec::new();
        let mut style = Style::default();

        // <b> → bold on
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "b");
        assert!(style.bold);
        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, "strong");
        assert!(!style.bold);

        // <STRONG> (uppercase normalised) → bold on
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "STRONG");
        assert!(style.bold);
        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, "b");
        assert!(!style.bold);

        // <i> → italic
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "i");
        assert!(style.italic);
        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, "em");
        assert!(!style.italic);

        // <u> → underline
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "u");
        assert!(style.underline);
        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, "u");
        assert!(!style.underline);

        // <s> → strikethrough
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "s");
        assert!(style.strikethrough);
        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, "del");
        assert!(!style.strikethrough);

        // <code> → bg/fg set
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "code");
        assert!(style.bg.is_some());
        assert!(style.fg.is_some());
        apply_inline_tag_off(&mut text_buf, &mut spans, &mut style, "code");
        assert!(style.bg.is_none());
        assert!(style.fg.is_none());

        // <span> (unknown) → no style change
        apply_inline_tag_on(&mut text_buf, &mut spans, &mut style, "span");
        assert_eq!(style, Style::default());
    }

    #[test]
    fn strip_html_comments_handles_inline_and_multiline() {
        assert_eq!(
            strip_html_comments("a <!-- x --> b <!-- y --> c"),
            "a  b  c"
        );
        assert_eq!(
            strip_html_comments("pre\n<!-- block\ncomment -->\npost"),
            "pre\n\npost"
        );
        assert_eq!(strip_html_comments("head <!-- unterminated"), "head ");
        assert_eq!(strip_html_comments("no comments here"), "no comments here");
    }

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
