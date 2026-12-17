use std::path::Path;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;

use super::html::{self, HtmlFragment};
use super::inline::{self, ImageSource, Inline};
use super::table::Table;
use super::{code, HeadingEntry, Line, LineKind, Output, RenderedDoc};
use crate::frontmatter;
use crate::render::LocalImages;
use crate::theme::Theme;

pub(super) fn parse(
    md: &str,
    theme: Theme,
    output: Output,
    image_dir: Option<&Path>,
) -> RenderedDoc {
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

    let mut blocks = Blocks {
        inline: Inline::new(theme, output),
        ..Blocks::default()
    };
    let mut images = image_dir.map(LocalImages::new);
    let mut table = None;
    while let Some(event) = parser.next() {
        let image = match &event {
            Event::Start(Tag::Image { dest_url, .. }) => Some(ImageSource {
                src: dest_url.to_string(),
                alt: inline::image_alt(&mut parser),
            }),
            Event::InlineHtml(tag) => html::images(tag).next().map(|(_, image)| image),
            _ => None,
        };
        if let Some(image) = image {
            let loaded = images
                .as_mut()
                .filter(|_| table.is_none())
                .and_then(|local| local.load(&image.src));
            if let Some(loaded) = loaded {
                if !blocks.flush() {
                    blocks.gap(LineKind::Blank);
                }
                let links = blocks.inline.image_link(&image.alt);
                blocks.doc.push_body_image(loaded, image.alt, links);
            } else {
                blocks.inline.placeholder(&image);
            }
            continue;
        }

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                blocks.heading(level, inline::heading_text(&mut parser));
            }
            Event::Start(Tag::Paragraph) => blocks.start_paragraph(),
            Event::End(TagEnd::Paragraph) => blocks.end_paragraph(),
            Event::Start(Tag::MetadataBlock(kind)) => {
                let mut raw = String::new();
                for event in parser.by_ref() {
                    match event {
                        Event::Text(t) => raw.push_str(&t),
                        Event::End(TagEnd::MetadataBlock(_)) => break,
                        _ => {}
                    }
                }
                blocks.doc.metadata = Some(frontmatter::parse(&raw, kind.into()));
            }
            Event::Start(Tag::BlockQuote(..)) => {
                if blocks.quotes.is_empty() {
                    blocks.gap(LineKind::Blank);
                }
                blocks.quotes.push(blocks.doc.lines.len());
            }
            Event::End(TagEnd::BlockQuote(..)) => {
                // A quote can enclose any block, including separators and code.
                let depth = blocks.quotes.len();
                let start = blocks.quotes.pop().unwrap();
                for line in &mut blocks.doc.lines[start..] {
                    line.quote_depth = line.quote_depth.max(depth);
                }
            }
            Event::Start(Tag::List(start)) => {
                if blocks.lists.is_empty() {
                    blocks.gap(LineKind::Blank);
                } else {
                    blocks.flush();
                    // The child list makes its parent a multi-row item.
                    blocks.lists.last_mut().unwrap().multiline = true;
                }
                blocks.lists.push(ListState {
                    next: start,
                    ..ListState::default()
                });
            }
            Event::End(TagEnd::List(..)) => {
                let list = blocks.lists.pop().unwrap();
                // Explicit continuations keep the gaps even at full width.
                if !list.multiline {
                    for index in list.gaps {
                        blocks.doc.lines[index].kind = LineKind::ListGap {
                            widest: list.widest,
                        };
                    }
                }
            }
            Event::Start(Tag::Item) => blocks.start_item(),
            Event::End(TagEnd::Item) => {
                blocks.flush();
            }
            Event::TaskListMarker(checked) => {
                if let Some(indent) = blocks.inline.prefix.strip_suffix("• ") {
                    let marker = if checked { "[✓]" } else { "[ ]" };
                    blocks.inline.prefix = format!("{indent}{marker} ");
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                blocks.gap(LineKind::Blank);
                let lang = match kind {
                    CodeBlockKind::Fenced(info) if !info.is_empty() => Some(info.into_string()),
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
                code::push_block(
                    &mut blocks.doc,
                    &source,
                    lang,
                    theme,
                    output,
                    image_dir.is_some(),
                );
            }
            Event::Rule => {
                blocks.gap(LineKind::Blank);
                blocks.empty_line(LineKind::HorizontalRule);
            }
            Event::Start(Tag::Table(..)) => {
                blocks.gap(LineKind::Blank);
                table = Some(Table::default());
            }
            Event::End(TagEnd::Table) => {
                table.take().unwrap().finish(&mut blocks.doc.lines);
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                table.as_mut().unwrap().finish_row();
            }
            Event::End(TagEnd::TableCell) => {
                table
                    .as_mut()
                    .unwrap()
                    .push_cell(blocks.inline.take(), true);
            }
            Event::Start(Tag::HtmlBlock) => {
                blocks.gap(LineKind::Blank);
                html::push_block(&mut parser, &mut blocks.doc, images.as_mut());
            }
            Event::Html(text) => html::push_text(&mut blocks.doc.lines, &text),
            Event::InlineHtml(tag) => match html::parse_html_fragment(&tag) {
                HtmlFragment::Open { name } | HtmlFragment::SelfClose { name }
                    if name.eq_ignore_ascii_case("br") =>
                {
                    if let Some(table) = &mut table {
                        table.push_cell(blocks.inline.take(), false);
                    } else {
                        blocks.hard_break();
                    }
                }
                HtmlFragment::Open { name } => blocks.inline.tag(name, true),
                HtmlFragment::Close { name } => blocks.inline.tag(name, false),
                HtmlFragment::SelfClose { name } if name.eq_ignore_ascii_case("hr") => {
                    blocks.flush();
                    blocks.empty_line(LineKind::HorizontalRule);
                }
                _ => {}
            },
            Event::SoftBreak => blocks.inline.soft_break(),
            Event::HardBreak => blocks.hard_break(),
            Event::Text(t) => blocks.inline.push(&t),
            Event::Start(Tag::Strong) => blocks.inline.format(|style| style.bold = true),
            Event::End(TagEnd::Strong) => blocks.inline.format(|style| style.bold = false),
            Event::Start(Tag::Emphasis) => blocks.inline.format(|style| style.italic = true),
            Event::End(TagEnd::Emphasis) => blocks.inline.format(|style| style.italic = false),
            Event::Start(Tag::Strikethrough) => {
                blocks.inline.format(|style| style.strikethrough = true)
            }
            Event::End(TagEnd::Strikethrough) => {
                blocks.inline.format(|style| style.strikethrough = false)
            }
            Event::Start(Tag::Link { dest_url, .. }) => blocks.inline.start_link(&dest_url),
            Event::End(TagEnd::Link) => blocks.inline.end_link(),
            Event::Code(code) => {
                blocks.inline.code(true);
                blocks.inline.push(&code);
                blocks.inline.code(false);
            }
            _ => {}
        }
    }
    blocks.doc
}

#[derive(Default)]
struct ListState {
    next: Option<u64>,
    indent: usize,
    widest: usize,
    multiline: bool,
    gaps: Vec<usize>,
}

#[derive(Default)]
struct Blocks {
    doc: RenderedDoc,
    inline: Inline,
    quotes: Vec<usize>,
    lists: Vec<ListState>,
    paragraph_end: Option<usize>,
}

impl Blocks {
    fn in_body(&self) -> bool {
        self.quotes.is_empty() && self.lists.is_empty()
    }

    fn start_paragraph(&mut self) {
        // A loose child list still starts directly under its parent.
        if self.lists.len() > 1
            && !self.inline.prefix.is_empty()
            && self.lists.last().unwrap().widest == 0
        {
            return;
        }
        self.gap(LineKind::Blank);
    }

    fn hard_break(&mut self) {
        if !self.flush() {
            self.empty_line(LineKind::Blank);
        }
    }

    fn end_paragraph(&mut self) {
        if self.flush() && self.in_body() {
            self.paragraph_end = Some(self.doc.lines.len());
        }
    }

    fn start_item(&mut self) {
        if self.quotes.is_empty()
            && self.doc.lines.last().is_some_and(|line| {
                !matches!(line.kind, LineKind::ListItem { .. } | LineKind::Blank)
            })
        {
            self.gap(LineKind::Blank);
        }
        let indent = "  ".repeat(self.lists.len() - 1);
        self.inline.prefix = match self.lists.last_mut().unwrap().next.as_mut() {
            Some(number) => {
                let prefix = format!("{indent}{number}. ");
                *number += 1;
                prefix
            }
            None => format!("{indent}• "),
        };
    }

    fn empty_line(&mut self, kind: LineKind) {
        self.doc.lines.push(Line {
            quote_depth: 0,
            kind,
            spans: Vec::new(),
        });
    }

    fn gap(&mut self, kind: LineKind) {
        // Tight list items have no paragraph end before a child block.
        // Keep a pending marker if the block itself starts the item.
        if self.inline.has_content() {
            self.flush();
        }
        if self.quotes.last() != Some(&self.doc.lines.len())
            && self
                .doc
                .lines
                .last()
                .is_some_and(|line| !matches!(line.kind, LineKind::Blank))
        {
            self.empty_line(kind);
        }
    }

    fn heading(&mut self, level: HeadingLevel, text: String) {
        let after_paragraph = self.paragraph_end == Some(self.doc.lines.len());
        self.gap(if level == HeadingLevel::H3 && after_paragraph {
            LineKind::BeforeH3
        } else {
            LineKind::Blank
        });
        let level = level as u8;
        self.doc.headings.push(HeadingEntry {
            level,
            line_index: self.doc.lines.len(),
        });
        self.doc.lines.push(Line {
            quote_depth: 0,
            kind: LineKind::Heading { level, image: None },
            spans: vec![super::Span::Text {
                content: text,
                style: super::Style {
                    bold: true,
                    ..Default::default()
                },
            }],
        });
    }

    /// Emit only actual content. A pending list marker alone is not an item.
    fn flush(&mut self) -> bool {
        let new_item = !self.inline.prefix.is_empty();
        // Each level keeps its own text column when a nested list ends.
        if let Some(list) = self.lists.last_mut() {
            if new_item {
                list.indent = self.inline.prefix.width();
            } else {
                self.inline.prefix = " ".repeat(list.indent);
            }
        }
        let spans = self.inline.take();
        if spans.is_empty() {
            return false;
        }
        let kind = if let Some(list) = self.lists.last_mut() {
            // Only measure this level. The preceding row may be the end
            // of a child list, but the gap belongs to the parent.
            let gap = new_item
                && list.widest > 0
                && matches!(
                    self.doc.lines.last().map(|line| &line.kind),
                    Some(LineKind::ListItem { .. })
                );
            let width = spans.iter().map(|span| span.content().width()).sum();
            list.widest = list.widest.max(width);
            list.multiline |= !new_item;
            if gap {
                list.gaps.push(self.doc.lines.len());
                self.empty_line(LineKind::Blank);
            }
            LineKind::ListItem {
                depth: self.lists.len() as u8,
            }
        } else {
            if let [.., Line {
                kind: LineKind::Heading { .. },
                ..
            }, gap] = self.doc.lines.as_mut_slice()
            {
                if self.quotes.is_empty() && matches!(gap.kind, LineKind::Blank) {
                    gap.kind = LineKind::HeadingGap;
                }
            }
            LineKind::Body
        };
        self.doc.lines.push(Line {
            spans,
            kind,
            quote_depth: 0,
        });
        true
    }
}
