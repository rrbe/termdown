//! Interaction modes and key handling.

use super::{
    browser::{FileBrowser, Preview},
    document::{self, DocEntry, History},
    input,
    viewport::Viewport,
};
use crate::{config::Config, layout, theme::ResolvedTheme};
use crossterm::event::{self, KeyEvent};
use std::io::{self, Write};
use tui_textarea::{CursorMove, TextArea};
use unicode_segmentation::UnicodeSegmentation;

pub(super) enum Mode {
    Normal,
    Browse(Box<FileBrowser>),
    Search {
        input: Box<TextArea<'static>>,
        reverse: bool,
    },
    LinkSelect {
        links: Vec<(String, String)>, // (label_content, url)
    },
    Help,
}

pub(super) struct App {
    history: History,
    pub(super) mode: Mode,
    pending_g: bool,
    pub(super) should_quit: bool,
    pub(super) config: Config,
    pub(super) theme: ResolvedTheme,
    pub(super) needs_full_redraw: bool,
    pub(super) watch: bool,
}

impl App {
    pub(super) fn new_with_initial_doc(
        path: String,
        doc: layout::RenderedDoc,
        body_height: u16,
        width: u16,
        config: Config,
        theme: ResolvedTheme,
    ) -> Self {
        Self {
            history: History::new(path, doc, Viewport::new(body_height, width)),
            pending_g: false,
            mode: Mode::Normal,
            should_quit: false,
            config,
            theme,
            needs_full_redraw: true,
            watch: false,
        }
    }

    pub(super) fn active(&self) -> &DocEntry {
        &self.history.current
    }

    pub(super) fn active_mut(&mut self) -> &mut DocEntry {
        &mut self.history.current
    }

    pub(super) fn reload(&mut self) -> bool {
        if !self.history.reload(&self.config, self.theme) {
            return false;
        }
        self.needs_full_redraw = true;
        true
    }

    /// A document change also requires retargeting the file watcher.
    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        let before = self.history.position();
        match self.mode {
            Mode::Normal => self.handle_normal_key(key),
            Mode::Browse(_) => self.handle_browse_key(key),
            Mode::Search { .. } => self.handle_search_key(key),
            Mode::LinkSelect { .. } => self.handle_link_select_key(key),
            Mode::Help => self.handle_help_key(key),
        }
        let navigated = self.history.position() != before;
        self.needs_full_redraw |= navigated;
        navigated
    }

    pub(super) fn preview_pending(&self) -> bool {
        matches!(&self.mode, Mode::Browse(browser) if matches!(browser.preview, Preview::Loading))
    }

    pub(super) fn poll_preview(&mut self) {
        let Mode::Browse(browser) = &mut self.mode else {
            return;
        };
        if let Some(doc) = browser.poll() {
            // The selected document becomes the root of the reader's history on Enter.
            self.history = History::new(
                browser.selected().display().to_string(),
                doc,
                Viewport::new(0, 0),
            );
        }
    }

    fn handle_browse_key(&mut self, key: KeyEvent) {
        use event::KeyCode;
        let Mode::Browse(browser) = &mut self.mode else {
            return;
        };
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('c') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                self.should_quit = true;
            }
            KeyCode::Char('j') | KeyCode::Down => browser.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => browser.move_by(-1),
            KeyCode::Enter => {
                if !matches!(browser.preview, Preview::Ready) {
                    let path = browser.selected();
                    let Ok(doc) = document::load(path, &self.config, self.theme) else {
                        return;
                    };
                    self.history =
                        History::new(path.display().to_string(), doc, Viewport::new(0, 0));
                }
                self.mode = Mode::Normal;
                self.needs_full_redraw = true;
            }
            _ => {}
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        // gg intercept
        if key.code == event::KeyCode::Char('g')
            && !key.modifiers.contains(event::KeyModifiers::CONTROL)
        {
            if self.pending_g {
                self.active_mut().viewport.set_top(0);
            }
            self.pending_g = !self.pending_g;
            return;
        }
        self.pending_g = false;

        match input::map_normal(key) {
            input::Action::Quit => {
                self.should_quit = true;
            }
            input::Action::ScrollLines(d) => self.perform_scroll(d, false),
            input::Action::ScrollHalfPage(s) => {
                let delta = (self.active().viewport.height as i32 / 2) * s;
                self.perform_scroll(delta, true);
            }
            input::Action::ScrollPage(s) => {
                let delta = self.active().viewport.height as i32 * s;
                self.perform_scroll(delta, true);
            }
            input::Action::JumpStart => self.active_mut().viewport.set_top(0),
            input::Action::JumpEnd => self.active_mut().viewport.set_top(usize::MAX),
            input::Action::NextHeading => {
                let active = self.active_mut();
                active.viewport.jump_to_next_heading(&active.doc);
            }
            input::Action::PrevHeading => {
                let active = self.active_mut();
                active.viewport.jump_to_prev_heading(&active.doc);
            }
            input::Action::SearchBegin { reverse } => {
                self.mode = Mode::Search {
                    input: Box::default(),
                    reverse,
                };
            }
            input::Action::SearchNext => self.active_mut().advance_search(1),
            input::Action::SearchPrev => self.active_mut().advance_search(-1),
            input::Action::ToggleToc => {
                let active = self.active_mut();
                active.toc_open = !active.toc_open;
                self.needs_full_redraw = true;
            }
            // No-op when metadata display is disabled — toggling would only
            // churn the wrap cache and force a redraw with no visible change.
            input::Action::ToggleMetadata if self.config.metadata.unwrap_or(true) => {
                let active = self.active_mut();
                if active.doc.metadata.is_some() {
                    active.metadata_expanded = !active.metadata_expanded;
                    self.needs_full_redraw = true;
                }
            }

            input::Action::Back => self.history.back(),
            input::Action::Forward => self.history.forward(),
            input::Action::OpenLink => {
                let active = self.active();
                let links = active.viewport.visible_links(&active.doc);
                match links.as_slice() {
                    [] => {}
                    [(_, url)] => self.history.open(url, &self.config, self.theme),
                    _ => self.mode = Mode::LinkSelect { links },
                }
            }
            input::Action::OpenHelp => {
                self.mode = Mode::Help;
                self.needs_full_redraw = true;
            }
            input::Action::None | input::Action::ToggleMetadata => {}
        }
    }

    fn handle_help_key(&mut self, key: KeyEvent) {
        match key.code {
            event::KeyCode::Char('?') | event::KeyCode::Esc | event::KeyCode::Char('q') => {
                self.mode = Mode::Normal;
                self.needs_full_redraw = true;
            }
            event::KeyCode::Char('c') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        let Mode::Search { input, reverse } = &mut self.mode else {
            return;
        };
        let reverse = *reverse;
        match key.code {
            event::KeyCode::Esc => {
                self.mode = Mode::Normal;
            }
            event::KeyCode::Enter => {
                let query: String = input.lines().join("");
                self.mode = Mode::Normal;
                self.active_mut().search(&query, reverse);
            }
            _ => {
                let before = input.cursor();
                let edited = input.input(key);
                let cursor = search_cursor_byte(input);
                let query = input.lines().join("");
                if cursor == query.len() {
                    return;
                }
                // TextArea moves by code point. Finish the move if it landed inside a grapheme.
                if let Some((start, grapheme)) = query
                    .grapheme_indices(true)
                    .find(|(start, g)| start + g.len() > cursor)
                    .filter(|(start, _)| *start < cursor)
                {
                    let (target, movement) = if !edited && input.cursor() < before {
                        (start, CursorMove::Back)
                    } else {
                        (start + grapheme.len(), CursorMove::Forward)
                    };
                    while search_cursor_byte(input) != target {
                        input.move_cursor(movement);
                    }
                }
            }
        }
    }

    fn handle_link_select_key(&mut self, key: KeyEvent) {
        let Mode::LinkSelect { links } = &self.mode else {
            return;
        };
        match key.code {
            event::KeyCode::Esc => {
                self.mode = Mode::Normal;
            }
            event::KeyCode::Char(c) if c.is_ascii_digit() => {
                let idx = (c as u8 - b'0') as usize;
                if idx > 0 && idx <= links.len() {
                    let (_, url) = &links[idx - 1];
                    let url = url.clone();
                    self.mode = Mode::Normal;
                    self.history.open(&url, &self.config, self.theme);
                }
            }
            _ => {}
        }
    }

    /// Ring the bell only on blocked line/page scrolls, not jumps.
    fn perform_scroll(&mut self, delta: i32, page: bool) {
        if delta == 0 {
            return;
        }
        let active = self.active_mut();
        let before = active.viewport.top;
        if page {
            active.viewport.scroll_page(&active.doc, delta);
        } else {
            active.viewport.scroll_by(delta);
        }
        if active.viewport.top == before {
            ring_bell(&self.config);
        }
    }
}
/// Emit a terminal BEL on blocked edge-scroll. No-op when the user has
/// disabled bells via config or `--no-bell`. Writes to stderr (which is
/// unbuffered, so no manual flush) so the byte does not enter the
/// alternate-screen buffer. The visible "🔔 in the title bar" effect is the
/// terminal emulator's own response to BEL (e.g. Ghostty's `bell-features`
/// defaults include `title`), not something termdown paints.
fn ring_bell(config: &Config) {
    if !config.bell.unwrap_or(true) {
        return;
    }
    let _ = io::stderr().write_all(b"\x07");
}

pub(super) fn search_cursor_byte(input: &TextArea<'_>) -> usize {
    let (row, col) = input.cursor();
    let line = &input.lines()[row];
    let byte = line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
    let preceding: usize = input.lines()[..row].iter().map(String::len).sum();
    preceding + byte
}
