mod cat;
mod config;
mod font;
mod frontmatter;
mod layout;
mod mermaid;
mod render;
mod style;
mod terminal;
mod theme;
mod tui;

use std::fs;
use std::io::{self, Read};

use crate::config::ThemeChoice;

use crossterm::tty::IsTty;
use terminal_size::{terminal_size, Height, Width};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("termdown {VERSION} - Render Markdown with large-font headings in the terminal");
        println!();
        println!("Usage: {} [OPTIONS] [FILE|DIR]", args[0]);
        println!();
        println!("Arguments:");
        println!("  FILE    Markdown file to render (use - or omit for stdin)");
        println!("  DIR     Browse Markdown files (j/k move, Enter opens, q quits)");
        println!();
        println!("Options:");
        println!("  -h, --help                Show this help message");
        println!("  -V, --version             Show version");
        println!("  --licenses                Show licenses for embedded syntaxes and themes");
        println!("  --theme <auto|dark|light>  Color theme (default: auto-detect)");
        println!("  --cat                     Force non-interactive cat-style output");
        println!("  --no-bell                 Disable the edge-scroll terminal bell");
        println!("  -w, --watch               Watch the file and live-reload on save (TUI only)");
        println!();
        println!("By default, passing FILE opens it in the interactive TUI.");
        println!("Piped/redirected stdout and stdin input automatically use cat mode.");
        println!();
        println!("Config: ~/.config/termdown/config.toml");
        return;
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("termdown {VERSION}");
        return;
    }

    if args.iter().any(|a| a == "--licenses") {
        print!("{}", two_face::acknowledgement::listing().to_md());
        return;
    }

    let cat_flag = args.iter().any(|a| a == "--cat");
    let no_bell_flag = args.iter().any(|a| a == "--no-bell");
    let watch_flag = args.iter().any(|a| a == "--watch" || a == "-w");

    let mut config = config::load();
    if no_bell_flag {
        config.bell = Some(false);
    }
    if watch_flag {
        config.watch = Some(true);
    }

    // Parse --theme flag (takes precedence over config). An unrecognized value
    // warns and falls through to config/auto instead of being silently
    // swallowed, matching how the config file reports an invalid theme.
    let cli_theme = args.windows(2).find(|w| w[0] == "--theme").and_then(|w| {
        match w[1].parse::<ThemeChoice>() {
            Ok(choice) => Some(choice),
            Err(()) => {
                eprintln!(
                    "Warning: ignoring invalid --theme value {:?}; expected auto, dark, or light",
                    w[1]
                );
                None
            }
        }
    });

    // Resolve theme: CLI flag > config file > auto-detect.
    let theme = resolve_theme(cli_theme, config.theme);

    // Collect file arg, skipping --theme and its value.
    let file_arg = {
        let mut i = 1;
        let mut found = None;
        while i < args.len() {
            if args[i] == "--theme" {
                i += 2; // skip flag + value
            } else if !args[i].starts_with('-') || args[i] == "-" {
                found = Some(args[i].clone());
                break;
            } else {
                i += 1;
            }
        }
        found
    };

    // TUI is the default when we have a real file path and stdout is a
    // terminal; --cat, piping/redirecting, or stdin input all fall through
    // to cat mode so scripts like `termdown foo.md | less` keep working.
    let want_tui =
        !cat_flag && matches!(file_arg.as_deref(), Some(p) if p != "-") && io::stdout().is_tty();

    // Watching only makes sense for the interactive TUI: cat mode renders once
    // and stdin has no path to re-read. Warn only when the user explicitly
    // asked for it via the flag (a config `watch = true` stays silent).
    if watch_flag && !want_tui {
        eprintln!("termdown: --watch only applies to the interactive TUI; ignoring");
    }

    if want_tui {
        let path = file_arg.expect("want_tui implies a file path");
        let watch = config.watch.unwrap_or(false);
        tui::run(&path, &config, theme, watch);
        return;
    }

    let md = match file_arg.as_deref() {
        None | Some("-") => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).unwrap_or_else(|e| {
                eprintln!("Error reading stdin: {e}");
                std::process::exit(1);
            });
            buf
        }
        Some(path) => fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("Error reading {path}: {e}");
            std::process::exit(1);
        }),
    };

    let (Width(cols), Height(rows)) = terminal_size().unwrap_or((Width(80), Height(24)));
    let screen = render::CellSize { cols, rows };

    let colors = crate::style::Colors::for_theme(theme.base);
    let output_is_tty = io::stdout().is_tty();
    let doc = layout::build(
        &md,
        &config,
        theme,
        if output_is_tty {
            layout::Output::Cat
        } else {
            layout::Output::Pipe
        },
        output_is_tty && terminal::supports_kitty_graphics(),
        file_arg.as_deref().map(std::path::Path::new),
    );

    // iTerm2 ignores the Kitty `q=2` response-suppression flag and sends OK
    // ACKs anyway; disable ECHO there so they don't leak to the screen. Other
    // terminals (Ghostty, Kitty, WezTerm) respect `q=2` — leave ECHO alone so
    // we don't trip Ghostty's Secure Keyboard Entry auto-enable heuristic,
    // which treats `~ECHO` as a password prompt.
    #[cfg(unix)]
    let saved_termios = if output_is_tty && !doc.images.is_empty() && terminal::is_iterm2() {
        terminal::disable_echo()
    } else {
        None
    };
    cat::print(&doc, screen, &colors, &config);

    #[cfg(unix)]
    {
        if let Some(saved) = saved_termios {
            terminal::drain_iterm2_acks();
            terminal::restore_termios(&saved);
        } else {
            terminal::flush_input(libc::STDIN_FILENO);
        }
    }
}

fn resolve_theme(cli: Option<ThemeChoice>, config: Option<ThemeChoice>) -> theme::ResolvedTheme {
    match cli.or(config).unwrap_or(ThemeChoice::Auto) {
        ThemeChoice::Dark => theme::Theme::Dark.into(),
        ThemeChoice::Light => theme::Theme::Light.into(),
        ThemeChoice::Auto => theme::detect(),
    }
}
