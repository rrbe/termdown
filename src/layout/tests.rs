use super::*;
use crate::{render::CellPixels, theme::Theme};

#[test]
fn types_compile() {
    let _ = RenderedDoc {
        lines: vec![Line {
            quote_depth: 0,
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

fn build_images(md: &str) -> RenderedDoc {
    build(
        md,
        &Config::default(),
        Theme::Dark.into(),
        Output::Tui,
        true,
        None,
    )
}

fn build_plain(md: &str) -> RenderedDoc {
    let cfg = Config::default();
    super::build(md, &cfg, Theme::Dark.into(), Output::Tui, false, None)
}

#[test]
fn build_single_paragraph() {
    let doc = build_plain("hello world\n");
    assert!(doc
        .lines
        .iter()
        .any(|l| matches!(l.kind, LineKind::Body) && l.text() == "hello world"));
}

#[test]
fn renders_each_mermaid_block_and_keeps_invalid_source() {
    let doc = super::build(
        "## Diagrams\n\n```mermaid\nflowchart LR\nA[Ready & set] --> B[Done]\n```\n\n\
         ```mermaid\nsequenceDiagram\nAlice->>Bob: Hello\n```\n\n\
         ```mermaid\nthis is invalid\n```\n\nAfter the diagrams.\n",
        &Config::default(),
        Theme::Dark.into(),
        Output::Tui,
        true,
        None,
    );
    let diagrams: Vec<_> = doc
        .lines
        .iter()
        .filter_map(|line| match line.kind {
            LineKind::BodyImage { image, .. } => Some(&doc.images[image]),
            _ => None,
        })
        .collect();
    assert_eq!(diagrams.len(), 2);
    for image in diagrams {
        assert!(image.png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(image.px_width > 0 && image.px_height > 0);
    }
    assert!(doc.lines.iter().any(|line| {
        matches!(&line.kind, LineKind::CodeBlock { lang: Some(lang) } if lang == "mermaid")
            && line.text() == "this is invalid"
    }));
    assert_eq!(doc.lines.last().unwrap().text(), "After the diagrams.");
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
fn empty_link_label_keeps_its_target() {
    let doc = build_plain("[](help.md)");
    assert!(
        matches!(&doc.lines[0].spans[..], [Span::Link {content, url, ..}] if content.is_empty() && url.as_ref() == "help.md")
    );
}

#[test]
fn build_inline_code_has_styled_bg() {
    let doc = build_plain("Open\n`package.json` and press <kbd>Enter</kbd>.");
    let line = &doc.lines[0];
    assert_eq!(line.text(), "Open package.json and press Enter.");
    let code: Vec<_> = line
        .spans
        .iter()
        .filter_map(|span| match span {
            Span::Text { content, style } if style.bg.is_some() && style.fg.is_some() => {
                Some(content.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(code, ["package.json", "Enter"]);
}

#[test]
fn soft_breaks_join_across_styles_while_explicit_breaks_start_rows() {
    let doc = build_plain("中\n**文**\n段落  \none\ntwo\\\nthree<br>four<br/>five\n\nSee\n[**the**\n*guide*](guide.md)");
    let text: Vec<_> = doc.lines.iter().map(Line::text).collect();
    assert_eq!(
        text,
        [
            "中文段落",
            "one two",
            "three",
            "four",
            "five",
            "",
            "See the guide"
        ]
    );
    let spans = &doc.lines.last().unwrap().spans;
    assert!(spans[spans.len() - 2].same_link(spans.last().unwrap()));
}

#[test]
fn wide_terminals_limit_prose_and_measure_list_gaps_at_the_reading_width() {
    let text = "字".repeat(50);
    let doc = build_plain(&format!("{text}\n\n- {text}\n- next\n\n~~~\n{text}\n~~~"));
    let lines: Vec<_> = doc.display_lines(None, 160).map(|(_, line)| line).collect();
    assert_eq!(lines[0].content_width(160), 100);
    assert_eq!(lines[2].content_width(160), 100);
    assert!(matches!(lines[3].kind, LineKind::ListGap { .. }));
    assert_eq!(lines.last().unwrap().content_width(160), 160);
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

    assert!(doc.images.is_empty());
    let ok = heading_line.spans.iter().any(|s| {
        matches!(
            s,
            Span::Text { content, style } if content == "Title" && style.bold
        )
    });
    assert!(ok);

    let entry = doc.headings.iter().find(|h| h.level == 1);
    assert_eq!(entry.unwrap().line_index, 0);
}

#[test]
fn only_image_headings_before_paragraphs_absorb_the_separator() {
    for prefix in ["#", "##", "###"] {
        let doc = build_images(&format!("{prefix} Title\n\nParagraph\n\n## Next"));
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
        let doc = build_images(&format!("## Title\n\n{next}"));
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
        let mut doc = build_images(&format!("{first}\n\n### Title\n\nBody"));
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
        .find(|l| {
            matches!(
                l.kind,
                LineKind::Heading {
                    level: 5,
                    image: None
                }
            )
        })
        .expect("H5 line should exist with no image");
    let bold = line.spans.iter().any(|s| {
        matches!(
            s,
            Span::Text { content, style } if content == "tiny" && style.bold
        )
    });
    assert!(bold);
}

#[test]
fn heading_images_keep_text_and_distinct_document_slots() {
    let doc = build_images("# A\n\n## B\n\n### C\n");
    assert_eq!(doc.images.len(), 3);
    for (index, heading) in doc.headings.iter().enumerate() {
        let line = &doc.lines[heading.line_index];
        assert_eq!(line.text(), ["A", "B", "C"][index]);
        assert!(matches!(line.kind, LineKind::Heading { image: Some(i), .. } if i == index));
    }
}

#[test]
fn heading_inlines_and_list_punctuation_stay_with_their_blocks() {
    let doc = build_plain("## Use `pnpm` and [docs](help.md)\n\nNext line\n\n- Read this.\n- Next");
    assert_eq!(
        doc.lines[doc.headings[0].line_index].text(),
        "Use pnpm and docs"
    );
    assert_eq!(doc.lines[2].text(), "Next line");
    assert_eq!(doc.lines[4].text(), "• Read this.");
    assert_eq!(
        doc.display_lines(None, 80).nth(4).unwrap().1.text(),
        "• Next"
    );
}

#[test]
fn build_blockquote_carries_depth() {
    let doc = build_plain("> quoted\n");
    assert!(doc.lines.iter().any(|l| l.quote_depth == 1));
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
fn list_text_precedes_its_fenced_code() {
    let doc = build_plain("- Run\n  ```sh\n  echo ok\n  ```\n- Done");
    let text: Vec<_> = doc.lines.iter().map(Line::text).collect();
    assert_eq!(text, ["• Run", "", "echo ok", "", "• Done"]);
}

#[test]
fn nested_lists_choose_spacing_independently() {
    let doc = build_plain("1. A\n   - first\n   - second\n   - third\n     more\n2. B\n3. C");
    let text: Vec<_> = doc
        .display_lines(None, 80)
        .map(|(_, line)| line.text())
        .collect();
    assert_eq!(
        text,
        [
            "1. A",
            "  • first",
            "  • second",
            "  • third more",
            "",
            "2. B",
            "",
            "3. C"
        ]
    );
}

#[test]
fn paragraph_spacing_survives_inside_lists_and_quotes() {
    let doc = build_plain("- A\n\n  B\n\n- C\n\n> D\n>\n> E");
    let text: Vec<_> = doc.lines.iter().map(Line::text).collect();
    assert_eq!(text, ["• A", "", "  B", "", "• C", "", "D", "", "E"]);
}

#[test]
fn tight_list_text_stays_separate_from_following_blocks() {
    for block in ["> quote", "#### Title", "***", "| A |\n  |---|\n  | B |"] {
        let doc = build_plain(&format!("- First\n  {block}\n- Last"));
        assert_eq!(doc.lines[0].text(), "• First", "{block}");
        assert_eq!(doc.lines.last().unwrap().text(), "• Last", "{block}");
    }
    let doc = build_plain("- > quote\n- Last");
    assert_eq!(doc.lines[0].text(), "• quote");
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
        let text: Vec<_> = doc.lines.iter().map(Line::text).collect();
        assert_eq!(text, expected, "{md:?}");
    }
}

#[test]
fn build_table_emits_table_lines() {
    let doc = build_plain("| A | B |\n| - | - |\n| x | y |\n");
    let rows: Vec<_> = doc
        .lines
        .iter()
        .filter(|l| matches!(l.kind, LineKind::Table { .. }))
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
    let first = items[0].text();
    let second = items[1].text();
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
            Output::Tui,
            true,
            None,
        );
        assert!(doc.images.is_empty());
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text(), format!("before [🖼 alt]({url}) after"));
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
            Output::Tui,
            true,
            Some(&source),
        );
        let LineKind::BodyImage { image, labels } = &doc.lines.last().unwrap().kind else {
            panic!("missing {ext} image");
        };
        assert_eq!(labels, "Blue sky");
        let preview =
            image::load_from_memory_with_format(&doc.images[*image].png, image::ImageFormat::Png)
                .unwrap();
        assert_eq!((preview.width(), preview.height()), (12, 8));
        assert!(preview.to_rgb8().get_pixel(0, 0)[2] > 200);
    }
}

#[cfg(unix)]
#[test]
fn repeated_images_share_png_bytes_until_reload() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("doc.md");
    let photo = dir.path().join("photo.png");
    let render = || {
        build(
            "![First](photo.png)\n\n<div><img src='photo.png' alt='Second'></div>",
            &Config::default(),
            Theme::Dark.into(),
            Output::Tui,
            true,
            Some(&source),
        )
    };
    image::RgbImage::new(12, 8).save(&photo).unwrap();
    let doc = render();
    assert_eq!(doc.images.len(), 2);
    assert!(std::sync::Arc::ptr_eq(
        &doc.images[0].png,
        &doc.images[1].png
    ));
    let captions: Vec<_> = doc
        .lines
        .iter()
        .filter(|l| matches!(l.kind, LineKind::BodyImage { .. }))
        .map(Line::text)
        .collect();
    assert_eq!(captions, ["First", "Second"]);
    image::RgbImage::new(24, 8).save(&photo).unwrap();
    assert_eq!(render().images[0].px_width, 24);
}

#[test]
fn html_images_keep_alt_text_and_skip_comments() {
    let doc = build_plain(
        "Intro <IMG alt='A &amp; B' src=\"demo.png\" width=\"680\"> end\n\n\
         <div>图<!-- <img src='hidden.png'> --><img src='pic.png' alt='示例'/>文</div>",
    );
    let text: Vec<_> = doc.lines.iter().map(Line::text).collect();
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
                Some(l.text())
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
