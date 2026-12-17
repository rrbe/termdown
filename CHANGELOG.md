# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.10.0] - 2026-12-17

### Changed
- Paragraphs reflow across Markdown soft breaks and use up to 100 terminal
  columns. Wrapping keeps words and Chinese punctuation together and avoids
  very short final lines where possible. Explicit line breaks stay in place.
- Text headings sit closer to their content. Nested lists keep children
  close to their parent and separate groups for easier scanning.
- Inline code uses compact, theme-aware highlighting. Code blocks preserve
  indentation and use a consistent background. Quotes use softer text and
  continuous vertical bars.
- Wide tables wrap within columns in the TUI and `--cat`. When any cell spans
  multiple lines, all data rows have extra space between them.

### Fixed
- List continuations align with the item text, and instructions stay above
  the code blocks they introduce.
- Termdown checks for Kitty graphics support at startup and uses text
  headings when the terminal cannot display images.

## [0.9.0] - 2026-12-12

### Added
- The TUI and `--cat` display local PNG, JPEG, GIF, and WebP images referenced
  by Markdown or HTML `<img>` tags in supported terminals. Relative paths
  resolve from the document's directory. Animated images show the first frame.

### Changed
- Rendering headings uses less memory by sharing font data and loading the
  emoji font on demand.

### Fixed
- Long headings fit the reading area, and spacing below headings stays
  consistent across terminal cell sizes.
- In auto mode, H2 and H3 colors adapt to the terminal background for better
  contrast.

## [0.8.1] - 2026-12-02

### Fixed
- Rendered headings use a consistent Black font weight across heading levels.

## [0.8.0] - 2026-12-02

### Changed
- Cat output uses a two-column left margin for text and images. The TUI
  starts at the left edge of the document pane.
- Fenced code blocks display their contents with language-specific text colors.
- **Install & release use [cargo-dist](https://github.com/axodotdev/cargo-dist).**
  Releases include a shell installer, a Windows PowerShell installer, and
  [cargo-binstall](https://github.com/cargo-bins/cargo-binstall)-compatible
  archives. The same release tag triggers publishing to crates.io through a
  separate workflow.
- The repository `install.sh` supports both cargo-dist and legacy archives.
  Re-run the install command to update.

## [0.7.0] - 2026-07-30

### Added
- **Live reload (`--watch` / `-w`).** `termdown --watch FILE` watches the file
  and re-renders the TUI preview whenever it changes on disk — built for a
  two-pane "edit on one side, preview on the other" workflow. Scroll position,
  Table-of-Contents and metadata fold state, and any active search are
  preserved across reloads, and a `[watch]` marker shows in the status bar.
  Editor atomic saves (write-temp-then-rename) are handled by watching the
  parent directory. Also configurable via `watch = true` in
  `~/.config/termdown/config.toml` (default off; TUI only).
- **Heading-image cache.** Rasterized H1–H3 heading PNGs are memoized by
  `(level, theme, text)`, so a live reload re-rasterizes only headings whose
  text actually changed — a body-only edit re-renders near-instantly.

### Fixed
- **TUI headings remain visible while scrolling in iTerm2.** Heading placements
  are now replaced in place, and off-screen placements no longer evict cached
  image data.
- **iTerm2 Kitty responses no longer leak into TUI input.** Protocol responses
  are filtered before key dispatch, preventing them from triggering commands.

## [0.6.1] - 2026-06-08

### Fixed
- **`cargo install termdown` no longer fails on Linux servers without the
  fontconfig dev package.** font-kit now links fontconfig via `dlopen` on
  Linux, so building requires neither `libfontconfig1-dev`/`fontconfig-devel`
  nor `pkg-config`. font-kit still pulls `freetype-sys` on Linux, but when no
  system freetype is found it compiles its bundled copy statically (only a C
  toolchain is needed — already required for any native Rust build). If
  `libfontconfig` is also missing at run time, termdown degrades to its bundled
  font instead of panicking. System font discovery (including CJK headings)
  still works whenever fontconfig is present.
- **Bundled fallback font was a corrupt HTML file, not a font** (shipped this
  way since v0.1.0). The fallback only ever runs when no system font resolves,
  so on machines with fonts it stayed invisible; on a font-less server it meant
  headings silently degraded to plain text. Replaced with the real
  OFL-licensed Source Serif 4 SemiBold, and added a test that parses the
  bundled font so a bad asset can't regress.

## [0.6.0] - 2026-05-31

### Added
- **Markdown frontmatter support.** YAML (`---`) and TOML (`+++`) metadata
  blocks at the top of a document are now parsed and never leak into body
  content. `--cat` renders a dim one-line summary
  (`[metadata · key=value, …]`); TUI shows the same line and can expand it
  to an inline key/value box with the new `m` key. A blank row follows the
  summary for visual separation. Opt out entirely via `metadata = false`
  in `~/.config/termdown/config.toml`.

### Changed
- **Config location moved to the XDG path.** termdown now reads
  `~/.config/termdown/config.toml` (or `$XDG_CONFIG_HOME/termdown/config.toml`)
  instead of `~/.termdown/config.toml`. If a legacy `~/.termdown/config.toml`
  is found while the new path is empty, termdown prints a one-line warning so
  the old settings aren't dropped silently — move the file to the new location
  to clear it. A documented `config.example.toml` with every default ships in
  the repo root.
- **Config parsing is now strict.** An unknown key (e.g. a typo like `bel` for
  `bell`) or an invalid `theme` value is reported as a one-line warning and the
  config falls back to defaults, instead of being silently ignored. `--theme`
  likewise warns on an unrecognized value rather than quietly auto-detecting.

## [0.5.1] - 2026-05-26

### Added
- Vim-style edge bell: scrolling past the top or bottom now emits a
  terminal BEL. The visible effect (audible beep, title-bar 🔔, dock
  bounce) is up to the terminal emulator — e.g. Ghostty surfaces a 🔔
  in the window title via its default `bell-features`. Triggers on
  `j`/`k`, `d`/`u`, `f`/`b`/`Space`/`PgUp`/`PgDn`; explicit jumps
  (`gg`, `G`, `]`, `[`) stay silent. Disable with `--no-bell` or
  `bell = false` in `~/.termdown/config.toml`.

### Changed
- Removed the 4-column outer margin that cat mode and TUI body rows
  shared, plus the additional 2-column inset on cat-mode table rows.
  Content now starts at column 0. The gutter originally mirrored `glow`;
  with TUI as the default it cost 4 cols for no remaining visual gain.

## [0.5.0] - 2026-05-21

### Changed
- **BREAKING:** Passing a Markdown file now opens the interactive TUI by
  default instead of printing cat-style output. Use `--cat` to force the
  previous non-interactive renderer. Pipes still work transparently:
  `termdown FILE.md | less` and `cat FILE.md | termdown` automatically
  fall back to cat-style output when stdout is not a terminal or input
  comes from stdin.

### Added
- `--cat` flag to force non-interactive cat-style output regardless of
  whether stdout is a terminal.

### Removed
- **BREAKING:** The `--tui` flag is gone. With TUI as the default it was
  either a no-op (TTY case) or a footgun (forcing TUI when stdout is not
  a terminal, which ratatui can't drive). Drop it from scripts.

## [0.4.0] - 2026-04-22

First release published to [crates.io](https://crates.io/crates/termdown).

### Added
- Interactive TUI mode (`--tui`) with vim-style navigation, forward search
  (`/`, `n`, `N`), Table of Contents panel (`t`), keyboard-shortcut help
  overlay (`?`), link-follow navigation across Markdown files (`Enter`, `o`,
  `i`), and Kitty-protocol heading images inside the TUI viewport.
- Side-by-side README screenshots showing direct-render and TUI modes.
- `repository`, `homepage`, `rust-version`, and `exclude` metadata in
  `Cargo.toml` for the crates.io release.

### Changed
- Build, lint, format, and test now route through a shared `Makefile` that
  CI and local workflows both invoke — no drift between environments.
- README installation section leads with `cargo install termdown`.

### Fixed
- Markdown renderer: collapsed nested `if` into `match` guards, improving
  readability and branch coverage.

## [0.3.0] - prior to crates.io

### Added
- HTML block and inline HTML rendering in the Markdown pipeline.
- Markdown feature coverage audit documenting supported/unsupported syntax.
- GitHub Actions CI and auto-release workflows; cross-compilation support
  for `aarch64-unknown-linux-gnu` via `cross`.
- Install and uninstall shell scripts for prebuilt binary releases.

### Fixed
- Install `fontconfig` in the cross container so aarch64 builds succeed.
- Rustfmt and system-deps issues on CI.

## [0.2.0] - prior to crates.io

### Added
- Theme auto-detection (OSC 11) with explicit `--theme light|dark|auto`.
- Task list checkbox rendering.
- CLI integration tests and markdown edge-case tests.
- Emoji fallback for image-rendered headings.
- Architecture documentation.

### Fixed
- Nested list text loss in the Markdown renderer.

## [0.1.0] - prior to crates.io

Initial release: direct-output Markdown renderer with H1–H3 headings
rasterized to PNG and painted via the Kitty graphics protocol.

[0.10.0]: https://github.com/rrbe/termdown/releases/tag/v0.10.0
[0.9.0]: https://github.com/rrbe/termdown/releases/tag/v0.9.0
[0.8.0]: https://github.com/rrbe/termdown/releases/tag/v0.8.0
[0.7.0]: https://github.com/rrbe/termdown/releases/tag/v0.7.0
[0.6.1]: https://github.com/rrbe/termdown/releases/tag/v0.6.1
[0.6.0]: https://github.com/rrbe/termdown/releases/tag/v0.6.0
[0.5.1]: https://github.com/rrbe/termdown/releases/tag/v0.5.1
[0.5.0]: https://github.com/rrbe/termdown/releases/tag/v0.5.0
[0.4.0]: https://github.com/rrbe/termdown/releases/tag/v0.4.0
[0.3.0]: https://github.com/rrbe/termdown/releases/tag/v0.3.0
[0.2.0]: https://github.com/rrbe/termdown/releases/tag/v0.2.0
[0.1.0]: https://github.com/rrbe/termdown/releases/tag/v0.1.0
