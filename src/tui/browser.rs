//! Directory selection and background Markdown previews.

use super::document;
use crate::{config::Config, layout::RenderedDoc, theme::ResolvedTheme};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);

pub(super) enum Preview {
    Loading,
    Ready,
    Unreadable,
}

pub(super) struct FileBrowser {
    pub(super) dir: PathBuf,
    pub(super) entries: Vec<PathBuf>,
    pub(super) cursor: usize,
    pub(super) preview: Preview,
    generation: u64,
    request_at: Option<Instant>,
    requests: mpsc::Sender<(u64, PathBuf)>,
    results: mpsc::Receiver<(u64, Option<RenderedDoc>)>,
}

impl FileBrowser {
    pub(super) fn scan(dir: &Path, config: Config, theme: ResolvedTheme) -> std::io::Result<Self> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_markdown(p))
            .collect();
        entries.sort();

        if entries.is_empty() {
            return Err(std::io::Error::other("no Markdown files found"));
        }

        let (requests, rx) = mpsc::channel::<(u64, PathBuf)>();
        let (tx, results) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(request) = rx.recv() {
                // Skip queued selections superseded while rendering a previous file.
                let (generation, path) = rx.try_iter().last().unwrap_or(request);
                let doc = document::load(&path, &config, theme).ok();
                if tx.send((generation, doc)).is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            dir: dir.to_path_buf(),
            entries,
            cursor: 0,
            preview: Preview::Loading,
            generation: 0,
            request_at: Some(Instant::now()),
            requests,
            results,
        })
    }

    pub(super) fn selected(&self) -> &Path {
        &self.entries[self.cursor]
    }

    pub(super) fn move_by(&mut self, delta: isize) {
        let next = self
            .cursor
            .saturating_add_signed(delta)
            .min(self.entries.len() - 1);
        if next != self.cursor {
            self.cursor = next;
            self.generation += 1;
            self.preview = Preview::Loading;
            self.request_at = Some(Instant::now() + PREVIEW_DEBOUNCE);
        }
    }

    pub(super) fn poll(&mut self) -> Option<RenderedDoc> {
        if self.request_at.is_some_and(|at| Instant::now() >= at) {
            self.request_at = None;
            if self
                .requests
                .send((self.generation, self.selected().to_owned()))
                .is_err()
            {
                self.preview = Preview::Unreadable;
            }
        }
        for (generation, doc) in self.results.try_iter() {
            if generation == self.generation {
                self.preview = if doc.is_some() {
                    Preview::Ready
                } else {
                    Preview::Unreadable
                };
                return doc;
            }
        }
        None
    }
}

fn is_markdown(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("md") | Some("markdown")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_markdown_matches_extensions() {
        assert!(is_markdown(Path::new("a.md")));
        assert!(is_markdown(Path::new("a.markdown")));
        assert!(is_markdown(Path::new("DIR/A.MD")));
        assert!(!is_markdown(Path::new("a.txt")));
        assert!(!is_markdown(Path::new("README")));
    }
}
