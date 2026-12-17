//! Shared logical lines for interactive and one-shot output.
mod code;
mod document;
mod html;
mod inline;
mod parser;
mod table;

pub use document::{Color, HeadingEntry, Line, LineKind, RenderedDoc, Span, Style, TableCell};

use rayon::prelude::*;
use std::path::Path;

use crate::config::Config;
use crate::render::render_heading;
use crate::theme::ResolvedTheme;

#[derive(Clone, Copy)]
pub enum Output {
    Tui,
    Cat,
    Pipe,
}

pub fn build(
    md: &str,
    config: &Config,
    theme: ResolvedTheme,
    output: Output,
    render_images: bool,
    source_path: Option<&Path>,
) -> RenderedDoc {
    let image_dir =
        render_images.then(|| source_path.and_then(Path::parent).unwrap_or(Path::new(".")));

    let mut doc = parser::parse(md, theme.base, output, image_dir);
    if render_images && doc.headings.iter().any(|h| h.level <= 3) {
        attach_heading_images(&mut doc, config, theme);
    }
    doc
}

/// Keep heading text intact for search, the table of contents and text output.
/// Rasterize in parallel, then assign document indices in reading order.
fn attach_heading_images(doc: &mut RenderedDoc, config: &Config, theme: ResolvedTheme) {
    let images: Vec<_> = doc
        .headings
        .par_iter()
        .filter(|heading| heading.level <= 3)
        .filter_map(|heading| {
            let text = doc.lines[heading.line_index].text();
            let image = render_heading(&text, heading.level, config, theme)?;
            Some((heading.line_index, heading.level, image))
        })
        .collect();

    for (index, level, image) in images {
        let image = doc.add_image(image);
        doc.lines[index].kind = LineKind::Heading {
            level,
            image: Some(image),
        };
    }
}

#[cfg(test)]
mod tests;
