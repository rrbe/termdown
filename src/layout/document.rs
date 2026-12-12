use crate::frontmatter::MetadataInfo;
use crate::render::{CellPixels, DocumentImage};
use std::{borrow::Cow, sync::Arc};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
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
    /// Image indices are local to this document. Every occurrence gets its own
    /// slot so identical images can be placed independently on the same screen.
    pub(super) fn add_image(&mut self, image: DocumentImage) -> usize {
        let index = self.images.len();
        self.images.push(image);
        index
    }

    pub(super) fn push_body_image(
        &mut self,
        image: DocumentImage,
        labels: String,
        spans: Vec<Span>,
    ) {
        let image = self.add_image(image);
        self.lines.push(Line {
            kind: LineKind::BodyImage { image, labels },
            spans,
        });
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
                (Some(_), LineKind::HeadingGap) => !matches!(
                    self.lines[index - 1].kind,
                    LineKind::Heading { image: Some(_), .. }
                ),
                (Some(cell), LineKind::BeforeH3) => !self.h3_supplies_gap(index + 1, cell, cols),
                _ => true,
            })
    }

    // Between paragraphs, count the space above an H3 image toward the
    // separator. Keep at least half a row on each side of the heading.
    fn h3_supplies_gap(&self, index: usize, cell: CellPixels, cols: u16) -> bool {
        let LineKind::Heading {
            image: Some(image), ..
        } = self.lines[index].kind
        else {
            return false;
        };
        self.heading_before_paragraph(index)
            && cell.heading_fit(&self.images[image], cols, true).offset_y >= cell.height.div_ceil(2)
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
    /// Byte offsets in search results and wrapped text refer to this string.
    pub fn text(&self) -> Cow<'_, str> {
        if let LineKind::BodyImage { labels, .. } = &self.kind {
            return Cow::Borrowed(labels);
        }
        match self.spans.as_slice() {
            [] => Cow::Borrowed(""),
            [span] => Cow::Borrowed(span.content()),
            spans => Cow::Owned(spans.iter().map(Span::content).collect()),
        }
    }
}

impl Span {
    /// Formatting may split a single Markdown link into several spans.
    /// Each link owns one shared target, even if its neighbor has the same URL.
    pub fn same_link(&self, other: &Span) -> bool {
        matches!((self, other), (Self::Link { url: a, .. }, Self::Link { url: b, .. }) if Arc::ptr_eq(a, b))
    }

    pub fn content(&self) -> &str {
        match self {
            Self::Text { content, .. } | Self::Link { content, .. } => content,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
    Body,
    Heading {
        level: u8,
        image: Option<usize>,
    },
    CodeBlock {
        lang: Option<String>,
    },
    BodyImage {
        image: usize,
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
    /// Separator between a heading and a regular paragraph.
    HeadingGap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text {
        content: String,
        style: Style,
    },
    Link {
        content: String,
        url: Arc<str>,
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
    pub line_index: usize,
}
