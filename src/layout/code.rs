use std::sync::LazyLock;
use two_face::re_exports::syntect::{easy::HighlightLines, parsing::SyntaxSet};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

use super::{Color, Line, LineKind, RenderedDoc, Span, Style};
use crate::render::DocumentImage;
use crate::theme::Theme;

pub(super) fn push_block(
    doc: &mut RenderedDoc,
    source: &str,
    lang: Option<String>,
    theme: Theme,
    render_images: bool,
) {
    let language = lang.as_deref().and_then(|s| s.split_whitespace().next());
    if render_images && language == Some("mermaid") {
        if let Some(diagram) = crate::mermaid::render(source, theme) {
            doc.push_body_image(
                DocumentImage {
                    png: diagram.png.into(),
                    px_width: diagram.width,
                    px_height: diagram.height,
                },
                diagram.labels,
                Vec::new(),
            );
            return;
        }
    }
    let mut highlighter = language.and_then(|token| code_highlighter(token, theme));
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
        doc.lines.push(Line {
            spans,
            kind: LineKind::CodeBlock { lang: lang.clone() },
        });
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
