use crate::frontmatter::MetadataInfo;
use crate::render::{CellPixels, DocumentImage};
use std::{borrow::Cow, ops::Range, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const PROSE_WIDTH: usize = 100;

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
            quote_depth: 0,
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
                // Text headings sit directly above their content. Image headings
                // supply their own paragraph spacing when cell metrics are known.
                (_, LineKind::HeadingGap | LineKind::Blank) if index > 0 => {
                    match self.lines[index - 1].kind {
                        LineKind::Heading { image: None, .. } => matches!(
                            self.lines.get(index + 1).map(|l| &l.kind),
                            Some(LineKind::Heading { .. })
                        ),
                        _ => pixels.is_none() || !matches!(line.kind, LineKind::HeadingGap),
                    }
                }
                (Some(cell), LineKind::BeforeH3) => !self.h3_supplies_gap(index + 1, cell, cols),
                (_, LineKind::ListGap { widest } | LineKind::TableGap { width: widest }) => {
                    *widest > line.content_width(usize::from(cols))
                }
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
    pub quote_depth: usize,
    pub spans: Vec<Span>,
    pub kind: LineKind,
}

impl Line {
    fn reading_width(&self, cols: usize) -> usize {
        match self.kind {
            LineKind::Body | LineKind::ListItem { .. } | LineKind::ListGap { .. } => {
                cols.min(PROSE_WIDTH)
            }
            _ => cols,
        }
    }

    pub fn quote_indent(&self, cols: usize) -> usize {
        (self.quote_depth * 3).min(self.reading_width(cols).saturating_sub(2))
    }

    pub fn quote_bars(&self, cols: usize) -> String {
        "│  "
            .chars()
            .cycle()
            .take(self.quote_indent(cols))
            .collect()
    }

    pub fn content_width(&self, cols: usize) -> usize {
        self.reading_width(cols) - self.quote_indent(cols)
    }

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

    /// Split literal rows without consuming any of the source indentation.
    pub fn wrap_verbatim(text: &str, width: usize, mut emit: impl FnMut(Range<usize>)) {
        let mut start = 0;
        let mut used = 0;
        for (i, glyph) in text.grapheme_indices(true) {
            let cells = glyph.width();
            if used + cells > width && i > start {
                emit(start..i);
                start = i;
                used = 0;
            }
            used += cells;
        }
        emit(start..text.len());
    }

    /// Keep visual padding out of search and link byte ranges. List items
    /// reserve their marker width on each continuation.
    pub fn wrap_text(
        &self,
        text: &str,
        width: usize,
        split_long_words: bool,
        mut emit: impl FnMut(usize, Range<usize>),
    ) {
        let prefix = match self.kind {
            LineKind::ListItem { .. } => self.spans[0].content(),
            _ => "",
        };
        let indent = prefix.width().min(width.saturating_sub(2));
        let mut start = 0;
        let mut padding = 0;
        let mut used = 0;
        let mut boundary = None;
        let mut previous = "";
        let mut rest = text;
        while !rest.is_empty() {
            let offset = text.len() - rest.len();
            let (part, tail) = crate::style::next_ansi_part(rest);
            rest = tail;
            if part.starts_with('\x1b') {
                continue;
            }
            for (i, glyph) in part.grapheme_indices(true) {
                let i = offset + i;
                let cells = glyph.width();
                // A space is consumed at a break. Between wide characters
                // keep the glyphs, attaching punctuation to its phrase.
                if i > prefix.len() && i > start {
                    if glyph == " " {
                        boundary = Some((i, i + 1, used + 1));
                    } else if can_break_between(previous, glyph) {
                        boundary = Some((i, i, used));
                    }
                }
                previous = glyph;
                used += cells;
                if used > width && i > start {
                    if let Some((end, next, consumed)) =
                        boundary.take().filter(|&(_, _, consumed)| {
                            !split_long_words || used - consumed + indent <= width
                        })
                    {
                        if matches!(self.kind, LineKind::Body | LineKind::ListItem { .. })
                            && short_tail(&text[next..])
                        {
                            if let Some((left, right)) =
                                rebalance(text, start.max(prefix.len()), end, next, width - indent)
                            {
                                emit(padding, start..left);
                                emit(indent, right..text.len());
                                return;
                            }
                        }
                        emit(padding, start..end);
                        start = next;
                        used -= consumed;
                    } else if split_long_words {
                        emit(padding, start..i);
                        start = i;
                        used = cells;
                    } else {
                        continue;
                    }
                    padding = indent;
                    used += padding;
                }
            }
        }
        if start < text.len() {
            emit(padding, start..text.len());
        }
    }
}

pub(super) const OPENING: &str = "（《〈「『【“‘(";
pub(super) const CLOSING: &str = "，。！？：；、）》〉」』】”’…,.!?:;)";

fn can_break_between(left: &str, right: &str) -> bool {
    left != " "
        && right != " "
        && (right.width() == 2 || left.width() == 2)
        && !OPENING.contains(left)
        && !CLOSING.contains(right)
}

fn short_tail(text: &str) -> bool {
    // Only inspect a bounded suffix, even for very long paragraphs.
    if text.is_empty() || text.chars().nth(7).is_some() || text.contains(' ') {
        return false;
    }
    let word = text.trim_end_matches(|c| CLOSING.contains(c));
    if word.is_ascii() {
        word.len() <= 5
    } else {
        word.width() <= 4
    }
}

/// Move a whole word or enough wide glyphs to fill out the final row.
/// For CJK, keep the previous row longer than the original tail.
fn rebalance(
    text: &str,
    start: usize,
    end: usize,
    next: usize,
    width: usize,
) -> Option<(usize, usize)> {
    let tail = &text[next..];
    let min_left = if tail.is_ascii() { 1 } else { tail.width() + 1 };
    let mut best = None;
    let mut right = "";
    for (i, glyph) in text[start..end].grapheme_indices(true).rev() {
        let i = start + i;
        let split = if glyph == " " {
            Some((i, i + 1))
        } else if can_break_between(glyph, right) {
            let offset = i + glyph.len();
            Some((offset, offset))
        } else {
            None
        };
        right = glyph;
        let Some((left, right)) = split else { continue };
        if text[right..].width() > width || text[start..left].width() < min_left {
            break;
        }
        best = Some((left, right));
        if !short_tail(&text[right..]) {
            break;
        }
    }
    best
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

/// Byte range within a table row, excluding column padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCell {
    pub bytes: Range<usize>,
    pub width: usize,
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
    ListItem {
        depth: u8,
    },
    Table {
        cells: Vec<TableCell>,
        divider: bool,
    },
    HorizontalRule,
    Blank,
    /// All sibling gaps use the same width threshold, including after a resize.
    ListGap {
        widest: usize,
    },
    /// Visible between data rows when even compact columns need wrapping.
    TableGap {
        width: usize,
    },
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
