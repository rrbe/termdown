//! Interactive TUI mode.

mod app;
mod browser;
mod document;
mod draw;
mod input;
mod kitty;
mod search;
mod viewport;
mod watch;

use std::collections::HashMap;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableFocusChange, EnableFocusChange, Event};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::Terminal;

use crate::config::Config;
use crate::layout;
use crate::render::CellMetrics;
use crate::{terminal, theme::ResolvedTheme};
use app::{App, Mode};
use browser::FileBrowser;
use watch::{setup_watcher, LiveWatch};

const FOCUS_IMAGE_REFRESH_DELAY: Duration = Duration::from_millis(250);

pub fn run(path: &str, config: &Config, theme: ResolvedTheme, watch: bool) {
    let (doc, mode) = if std::path::Path::new(path).is_dir() {
        let browser = FileBrowser::scan(path.as_ref(), config.clone(), theme).unwrap_or_else(|e| {
            eprintln!("termdown: {path}: {e}");
            std::process::exit(1);
        });
        (
            layout::RenderedDoc::default(),
            Mode::Browse(Box::new(browser)),
        )
    } else {
        let doc = document::load(path.as_ref(), config, theme).unwrap_or_else(|e| {
            eprintln!("termdown: error reading {path}: {e}");
            std::process::exit(1);
        });
        (doc, Mode::Normal)
    };

    if let Err(e) = run_ui(doc, mode, path.to_string(), config.clone(), theme, watch) {
        eprintln!("termdown: tui error: {e}");
        std::process::exit(1);
    }
}

fn run_ui(
    doc: layout::RenderedDoc,
    mode: Mode,
    path: String,
    config: Config,
    theme: ResolvedTheme,
    watch: bool,
) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, EnterAlternateScreen, EnableFocusChange)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let size = terminal.size()?;
    let body_height = size.height.saturating_sub(1);
    let mut app = App::new_with_initial_doc(path, doc, body_height, size.width, config, theme);
    app.watch = watch && matches!(mode, Mode::Normal);
    app.mode = mode;

    // Start the file watcher (live reload). The `LiveWatch` owns the
    // `notify::Watcher`, so holding it for the whole event loop keeps the watch
    // alive (dropping a `notify::Watcher` stops it). A setup failure disables
    // watching rather than aborting the session.
    let mut live_watch: Option<LiveWatch> = None;
    if app.watch {
        match setup_watcher(&app.active().path) {
            Ok(lw) => live_watch = Some(lw),
            Err(e) => {
                eprintln!("termdown: file watch disabled: {e}");
                app.watch = false;
            }
        }
    }

    let mut images = kitty::ImageLifecycle::default();
    let result = event_loop(&mut terminal, &mut app, live_watch, &mut images);

    {
        let mut out = io::stdout().lock();
        let _ = images.cleanup(&mut out);
        let _ = out.flush();
    }

    disable_raw_mode()?;
    crossterm::execute!(
        terminal.backend_mut(),
        DisableFocusChange,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;
    result
}

fn event_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    mut live_watch: Option<LiveWatch>,
    images: &mut kitty::ImageLifecycle,
) -> io::Result<()> {
    let mut focus_refresh_at = None;
    let mut previous_area = None;
    let mut cell_pixels = CellMetrics::default();
    let mut kitty_response = terminal::is_iterm2().then_some(kitty::KittyResponseState::Idle);
    // Crossterm registers SIGWINCH on the first read or poll. Subscribe before
    // the first frame so a resize during the initial PNG upload is not lost.
    event::poll(Duration::ZERO)?;
    let mut dirty = true;
    loop {
        if focus_refresh_at.is_some_and(|deadline| Instant::now() >= deadline) {
            app.needs_full_redraw = true;
            focus_refresh_at = None;
        }

        if live_watch.as_ref().is_some_and(LiveWatch::changed) && app.reload() {
            // Release cached PNGs from the old revision before drawing the new one.
            images.cleanup(&mut io::stdout().lock())?;
        }

        if app.preview_pending() {
            app.poll_preview();
            dirty |= !app.preview_pending();
        }

        if dirty || app.needs_full_redraw {
            if app.needs_full_redraw {
                terminal.clear()?;
            }

            let mut desired = HashMap::new();
            terminal.draw(|frame| {
                if previous_area != Some(frame.area()) {
                    app.needs_full_redraw = true;
                    previous_area = Some(frame.area());
                    cell_pixels = terminal::cell_metrics(cell_pixels.heading);
                }
                desired = draw::draw(frame, app, cell_pixels);
            })?;

            let mut out = io::stdout().lock();
            images.present(&mut out, app.active(), &desired, app.needs_full_redraw)?;
            out.flush()?;
            app.needs_full_redraw = false;
            dirty = false;
        }

        // Wake for background work, otherwise block on input.
        if app.preview_pending() {
            if !event::poll(Duration::from_millis(16))? {
                continue;
            }
        } else if (live_watch.is_some() || focus_refresh_at.is_some())
            && !event::poll(Duration::from_millis(50))?
        {
            continue;
        }
        let ev = event::read()?;
        if kitty_response
            .as_mut()
            .is_some_and(|state| state.consume(&ev, Instant::now()))
        {
            continue;
        }
        if matches!(ev, Event::Resize(_, _)) {
            previous_area = None;
            app.needs_full_redraw = true;
            continue;
        }
        if let Some(delay) = focus_refresh_delay(&ev) {
            // Some terminals can discard a redraw while restoring their graphics layer.
            focus_refresh_at = Some(Instant::now() + delay);
            continue;
        }
        if matches!(ev, Event::FocusLost) {
            focus_refresh_at = None;
            continue;
        }
        if let Event::Key(key) = ev {
            if key.kind != event::KeyEventKind::Press {
                continue;
            }
            let navigated = app.handle_key(key);
            if app.should_quit {
                return Ok(());
            }
            if app.preview_pending() {
                images.forget_preview(&mut io::stdout().lock())?;
            }
            if navigated {
                if let Some(watch) = &mut live_watch {
                    watch.retarget(&app.active().path);
                }
            }
            dirty = true;
        }
    }
}

fn focus_refresh_delay(ev: &Event) -> Option<Duration> {
    matches!(ev, Event::FocusGained).then_some(FOCUS_IMAGE_REFRESH_DELAY)
}

#[cfg(test)]
mod redraw_event_tests {
    use super::*;

    #[test]
    fn focus_gain_delays_image_refresh_until_the_tab_settles() {
        assert_eq!(
            focus_refresh_delay(&Event::FocusGained),
            Some(FOCUS_IMAGE_REFRESH_DELAY)
        );
        assert_eq!(focus_refresh_delay(&Event::FocusLost), None);
        assert_eq!(focus_refresh_delay(&Event::Resize(80, 24)), None);
    }
}
