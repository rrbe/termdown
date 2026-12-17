//! Per-document view state and navigation history.

use crate::{
    config::Config,
    layout::{self, RenderedDoc},
    theme::ResolvedTheme,
};
use std::{io, path::Path};

use super::{search::SearchState, viewport::Viewport};

pub(super) fn load(path: &Path, config: &Config, theme: ResolvedTheme) -> io::Result<RenderedDoc> {
    let source = std::fs::read_to_string(path)?;
    Ok(layout::build(
        &source,
        config,
        theme,
        crate::layout::Output::Tui,
        crate::terminal::supports_kitty_graphics(),
        Some(path),
    ))
}

pub(super) struct DocEntry {
    pub(super) path: String,
    pub(super) doc: RenderedDoc,
    pub(super) viewport: Viewport,
    pub(super) search: Option<SearchState>,
    pub(super) toc_open: bool,
    pub(super) metadata_expanded: bool,
    /// Reserve a disjoint range of terminal ids without rewriting the document.
    first_image_id: u32,
}

impl DocEntry {
    fn new(path: String, doc: RenderedDoc, viewport: Viewport, first_image_id: u32) -> Self {
        Self {
            path,
            doc,
            viewport,
            first_image_id,
            search: None,
            toc_open: false,
            metadata_expanded: false,
        }
    }

    pub(super) fn image_id(&self, index: usize) -> u32 {
        self.first_image_id + index as u32
    }

    pub(super) fn image(&self, id: u32) -> &crate::render::DocumentImage {
        &self.doc.images[(id - self.first_image_id) as usize]
    }

    pub(super) fn search(&mut self, query: &str, reverse: bool) {
        let mut state = SearchState::new(query, &self.doc);
        if let Some(m) = state.jump_from(self.viewport.top_logical().unwrap_or(0), reverse) {
            self.viewport
                .center_on_match(m.line_index, m.byte_range.start);
        }
        self.search = Some(state);
    }

    pub(super) fn advance_search(&mut self, delta: i32) {
        if let Some(m) = self.search.as_mut().and_then(|s| s.advance(delta)) {
            self.viewport
                .center_on_match(m.line_index, m.byte_range.start);
        }
    }
}

pub(super) struct History {
    pub(super) current: DocEntry,
    back: Vec<DocEntry>,
    forward: Vec<DocEntry>,
    next_image_id: u32,
}

impl History {
    pub(super) fn new(path: String, doc: RenderedDoc, viewport: Viewport) -> Self {
        Self {
            next_image_id: 1 + doc.images.len() as u32,
            current: DocEntry::new(path, doc, viewport, 1),
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    pub(super) fn position(&self) -> usize {
        self.back.len()
    }

    fn allocate_ids(&mut self, doc: &RenderedDoc) -> u32 {
        let first = self.next_image_id;
        self.next_image_id += doc.images.len() as u32;
        first
    }

    fn push(&mut self, path: String, doc: RenderedDoc) {
        let first = self.allocate_ids(&doc);
        let vp = &self.current.viewport;
        let entry = DocEntry::new(path, doc, Viewport::new(vp.height, vp.width), first);
        self.back.push(std::mem::replace(&mut self.current, entry));
        self.forward.clear();
    }

    pub(super) fn back(&mut self) {
        if let Some(prev) = self.back.pop() {
            self.forward
                .push(std::mem::replace(&mut self.current, prev));
        }
    }

    pub(super) fn forward(&mut self) {
        if let Some(next) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.current, next));
        }
    }

    pub(super) fn open(&mut self, target: &str, config: &Config, theme: ResolvedTheme) {
        if !looks_like_local_md(target) {
            return spawn_open(target);
        }
        let resolved = Path::new(&self.current.path).with_file_name(target);
        if resolved.is_file() {
            if let Ok(doc) = load(&resolved, config, theme) {
                self.push(resolved.display().to_string(), doc);
                return;
            }
        }
        spawn_open(target);
    }

    /// Keep the current view during a transient read failure on atomic save.
    pub(super) fn reload(&mut self, config: &Config, theme: ResolvedTheme) -> bool {
        let Ok(doc) = load(Path::new(&self.current.path), config, theme) else {
            return false;
        };
        self.current.first_image_id = self.allocate_ids(&doc);
        self.current.search = self.current.search.as_ref().map(|s| s.rebuilt_for(&doc));
        self.current.doc = doc;
        self.current.viewport.invalidate_wrap();
        true
    }
}

pub(super) fn looks_like_local_md(target: &str) -> bool {
    if target.contains("://") {
        return false;
    }
    let lower = target.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

fn spawn_open(url: &str) {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "cmd"
    } else {
        "xdg-open"
    };
    if cmd == "cmd" {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    } else {
        let _ = std::process::Command::new(cmd).arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_like_local_md_accepts_relative_md_paths() {
        assert!(looks_like_local_md("other.md"));
        assert!(looks_like_local_md("./docs/other.md"));
        assert!(looks_like_local_md("../a.md"));
        assert!(looks_like_local_md("a.markdown"));
        assert!(looks_like_local_md("a.MD"));
    }

    #[test]
    fn looks_like_local_md_rejects_urls_and_non_md() {
        assert!(!looks_like_local_md("https://example.com/a.md"));
        assert!(!looks_like_local_md("http://a.md"));
        assert!(!looks_like_local_md("file:///a.md"));
        assert!(!looks_like_local_md("other.txt"));
        assert!(!looks_like_local_md(""));
    }

    #[test]
    fn navigation_keeps_image_ids_and_releases_abandoned_documents() {
        let doc = || RenderedDoc {
            images: vec![crate::render::DocumentImage {
                png: vec![1].into(),
                px_width: 1,
                px_height: 1,
            }],
            ..Default::default()
        };
        let mut history = History::new("a.md".into(), doc(), Viewport::new(10, 80));
        let first = history.current.image_id(0);
        history.current.toc_open = true;
        history.push("b.md".into(), doc());
        let second = history.current.image_id(0);
        let image = std::sync::Arc::downgrade(&history.current.image(second).png);
        assert_ne!(first, second);
        history.back();
        assert_eq!(history.current.image_id(0), first);
        assert!(history.current.toc_open);
        history.forward();
        assert_eq!(history.current.image_id(0), second);
        history.back();
        history.push("c.md".into(), doc());
        assert!(image.upgrade().is_none());
        history.forward();
        assert_eq!(history.current.path, "c.md");
        assert_ne!(history.current.image_id(0), second);
    }
}
