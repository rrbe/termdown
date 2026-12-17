use std::sync::Arc;

use super::document::{CLOSING, OPENING};
use super::{html, Color, Output, Span, Style};
use crate::theme::Theme;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthChar;

pub(super) struct ImageSource {
    pub src: String,
    pub alt: String,
}

impl ImageSource {
    pub fn placeholder(&self) -> String {
        format!("[🖼 {}]({})", self.alt, self.src)
    }
}

/// Read the description independently of the surrounding paragraph and its styles.
pub(super) fn image_alt(parser: &mut Parser<'_>) -> String {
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

/// A heading has its own content stream. Formatting inside it never changes
/// the paragraph's style, link target or pending text.
pub(super) fn heading_text(parser: &mut Parser<'_>) -> String {
    let mut text = String::new();
    while let Some(event) = parser.next() {
        match event {
            Event::End(TagEnd::Heading(_)) => break,
            Event::Start(Tag::Image { .. }) => text.push_str(&image_alt(parser)),
            Event::InlineHtml(tag) => {
                if let Some((_, image)) = html::images(&tag).next() {
                    text.push_str(&image.alt);
                }
            }
            Event::Text(value) | Event::Code(value) => text.push_str(&value),
            Event::SoftBreak | Event::HardBreak => text.push(' '),
            _ => {}
        }
    }
    text
}

#[derive(Default)]
pub(super) struct Inline {
    text: String,
    spans: Vec<Span>,
    style: Style,
    link: Option<Arc<str>>,
    soft_break: bool,
    code_colors: (u8, u8),
    url_color: Option<u8>,
    pub prefix: String,
}

impl Inline {
    pub fn new(theme: Theme, output: Output) -> Self {
        let (code_colors, url) = match theme {
            Theme::Dark => ((213, 236), 245),
            Theme::Light => ((125, 254), 241),
        };
        Self {
            code_colors,
            url_color: matches!(output, Output::Cat | Output::Pipe).then_some(url),
            ..Self::default()
        }
    }

    pub fn has_content(&self) -> bool {
        !self.text.is_empty() || !self.spans.is_empty()
    }

    pub fn soft_break(&mut self) {
        self.soft_break = self.has_content();
    }

    // Wait for the next visible character, even across Markdown tags.
    fn join(&mut self, text: &str) {
        if !self.soft_break || text.is_empty() {
            return;
        }
        self.soft_break = false;
        let previous = self
            .text
            .chars()
            .next_back()
            .or_else(|| self.spans.last()?.content().chars().next_back());
        let Some(left) = previous else { return };
        let right = text.chars().next().unwrap();
        if left.is_whitespace()
            || right.is_whitespace()
            || (left.width() == Some(2) && right.width() == Some(2))
            || OPENING.contains(left)
            || CLOSING.contains(right)
        {
            return;
        }
        let same_link = matches!((&self.link, self.spans.last()),
            (Some(url), Some(Span::Link {url: prev, ..})) if Arc::ptr_eq(url, prev));
        if !self.text.is_empty()
            || same_link
            || (self.link.is_none() && self.style == Style::default())
        {
            self.text.push(' ');
        } else {
            // Keep a separator before a link or code outside its styled span.
            self.spans.push(Span::Text {
                content: " ".into(),
                style: Style::default(),
            });
        }
    }

    pub fn push(&mut self, text: &str) {
        self.join(text);
        self.text.push_str(text);
    }

    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let content = std::mem::take(&mut self.text);
        let style = self.style.clone();
        self.spans.push(match &self.link {
            Some(url) => Span::Link {
                content,
                url: url.clone(),
                style,
            },
            None => Span::Text { content, style },
        });
    }

    pub fn take(&mut self) -> Vec<Span> {
        self.soft_break = false;
        self.flush();
        let mut spans = std::mem::take(&mut self.spans);
        let prefix = std::mem::take(&mut self.prefix);
        if !prefix.is_empty() && !spans.is_empty() {
            spans.insert(
                0,
                Span::Text {
                    content: prefix,
                    style: Style::default(),
                },
            );
        }
        spans
    }

    pub fn start_link(&mut self, url: &str) {
        self.flush();
        self.link = Some(Arc::from(url));
    }

    pub fn end_link(&mut self) {
        self.flush();
        let Some(url) = self.link.take() else { return };
        // An empty label still carries a target for link selection and --cat.
        if !matches!(self.spans.last(), Some(Span::Link {url: last, ..}) if Arc::ptr_eq(last, &url))
        {
            self.spans.push(Span::Link {
                content: String::new(),
                url: url.clone(),
                style: self.style.clone(),
            });
        }
        // Printed destinations participate in wrapping and column measurement.
        if let Some(color) = self.url_color.filter(|_| !url.is_empty()) {
            self.spans.push(Span::Text {
                content: format!(" ({url})"),
                style: Style {
                    fg: Some(Color::Indexed(color)),
                    ..Style::default()
                },
            });
        }
    }

    pub fn image_link(&mut self, alt: &str) -> Vec<Span> {
        match self.link.take() {
            Some(url) => vec![Span::Link {
                content: alt.to_owned(),
                url,
                style: self.style.clone(),
            }],
            None => Vec::new(),
        }
    }

    pub fn placeholder(&mut self, image: &ImageSource) {
        if self.link.is_some() {
            self.push(&image.placeholder());
        } else {
            self.join("[");
            self.flush();
            self.spans.push(html::dim_text(image.placeholder()));
        }
    }

    pub fn format(&mut self, change: impl FnOnce(&mut Style)) {
        self.flush();
        change(&mut self.style);
    }

    /// Markdown code and HTML code/kbd share the same palette.
    pub fn code(&mut self, enabled: bool) {
        let (fg, bg) = self.code_colors;
        self.format(|style| {
            style.bg = enabled.then_some(Color::Indexed(bg));
            style.fg = enabled.then_some(Color::Indexed(fg));
        });
    }

    pub fn tag(&mut self, name: &str, enabled: bool) {
        match name.to_ascii_lowercase().as_str() {
            "b" | "strong" => self.format(|style| style.bold = enabled),
            "i" | "em" => self.format(|style| style.italic = enabled),
            "u" => self.format(|style| style.underline = enabled),
            "s" | "del" | "strike" => self.format(|style| style.strikethrough = enabled),
            "code" | "kbd" => self.code(enabled),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apply_inline_tag_on_off_maps_known_format_tags() {
        let mut inline = Inline::default();

        // <b> → bold on
        inline.tag("b", true);
        assert!(inline.style.bold);
        inline.tag("strong", false);
        assert!(!inline.style.bold);

        // <STRONG> (uppercase normalised) → bold on
        inline.tag("STRONG", true);
        assert!(inline.style.bold);
        inline.tag("b", false);
        assert!(!inline.style.bold);

        // <i> → italic
        inline.tag("i", true);
        assert!(inline.style.italic);
        inline.tag("em", false);
        assert!(!inline.style.italic);

        // <u> → underline
        inline.tag("u", true);
        assert!(inline.style.underline);
        inline.tag("u", false);
        assert!(!inline.style.underline);

        // <s> → strikethrough
        inline.tag("s", true);
        assert!(inline.style.strikethrough);
        inline.tag("del", false);
        assert!(!inline.style.strikethrough);

        // <code> → bg/fg set
        inline.tag("code", true);
        assert!(inline.style.bg.is_some());
        assert!(inline.style.fg.is_some());
        inline.tag("code", false);
        assert!(inline.style.bg.is_none());
        assert!(inline.style.fg.is_none());

        // <span> (unknown) → no style change
        inline.tag("span", true);
        assert_eq!(inline.style, Style::default());
    }
}
