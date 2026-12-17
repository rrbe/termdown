use super::inline::ImageSource;
use super::{Line, LineKind, RenderedDoc, Span, Style};
use crate::render::LocalImages;
use pulldown_cmark::{Event, Parser, TagEnd};

pub(super) fn push_block(
    parser: &mut Parser<'_>,
    doc: &mut RenderedDoc,
    mut local: Option<&mut LocalImages<'_>>,
) {
    let mut html = String::new();
    for event in parser {
        match event {
            Event::Html(text) => html.push_str(&text),
            Event::End(TagEnd::HtmlBlock) => break,
            _ => {}
        }
    }
    let html = strip_html_comments(&html);
    let mut start = 0;
    for (range, image) in images(&html) {
        push_text(&mut doc.lines, &html[start..range.start]);
        if let Some(loaded) = local.as_mut().and_then(|images| images.load(&image.src)) {
            doc.push_body_image(loaded, image.alt, Vec::new());
        } else {
            push_text(&mut doc.lines, &image.placeholder());
        }
        start = range.end;
    }
    push_text(&mut doc.lines, &html[start..]);
}

/// Keep byte ranges so block HTML around an image can still be printed verbatim.
pub(super) fn images(
    html: &str,
) -> impl Iterator<Item = (std::ops::Range<usize>, ImageSource)> + '_ {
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

pub(super) fn dim_text(content: String) -> Span {
    Span::Text {
        content,
        style: Style {
            dim: true,
            ..Style::default()
        },
    }
}

pub(super) fn push_text(lines: &mut Vec<Line>, html: &str) {
    for line in html.lines().filter(|l| !l.trim().is_empty()) {
        lines.push(Line {
            quote_depth: 0,
            spans: vec![dim_text(line.to_owned())],
            kind: LineKind::Body,
        });
    }
}

// ─── Inline HTML helpers ────────────────────────────────────────────────────

pub(super) enum HtmlFragment<'a> {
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

pub(super) fn parse_html_fragment(s: &str) -> HtmlFragment<'_> {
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

/// Remove `<!-- ... -->` spans from `s`, including spans that cross newlines.
/// Unterminated comments drop the tail of the input.
pub(super) fn strip_html_comments(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
