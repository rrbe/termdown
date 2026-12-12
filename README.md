# Termdown

[中文文档](README_CN.md) · [Usage guide](docs/USAGE.md) · [Project overview](docs/OVERVIEW.md)

Read Markdown in your terminal with large headings, syntax highlighting, and Mermaid diagrams.
<br><br>
<img src="docs/screenshots/termdown_render_en_tui_demo.png" width="680" alt="Termdown in Ghostty showing a Mermaid flowchart and shell commands for previewing a README">

## Quick start

Use a terminal that supports the Kitty graphics protocol, such as [Ghostty](https://ghostty.org), [kitty](https://sw.kovidgoyal.net/kitty/), or [iTerm2](https://iterm2.com).

[Download a prebuilt binary](https://github.com/rrbe/termdown/releases/latest) or install with Cargo (Rust 1.95+).

```sh
cargo install termdown
```

Open a project's README in the interactive reader.

```sh
termdown README.md
```

- Press `t` for the table of contents or `]` to jump to the next heading.
- Press `/` to search and `n` to jump to the next match.
- Press `Enter` to follow a link. Local Markdown files open in the reader.
- Press `?` for keyboard shortcuts or `q` to quit.

## Preview as you write

Edit `README.md` in one pane and run Termdown in another.

```sh
termdown --watch README.md
```

The preview refreshes on save, keeping your scroll position and active search.

## Print to the terminal

Use `--cat` to print the rendered document and return to the shell. Termdown does this automatically when it reads from standard input.

```sh
# Read the working copy
termdown --cat README.md

# Read the last committed version
git show HEAD:README.md | termdown

# Render ANSI text for an 80-column editor window
termdown --render --width 80 --theme dark < notes.md
```

In a supported terminal, both the reader and `--cat` display H1–H3 at larger sizes and render `mermaid` blocks as diagrams. If you pipe the output to another command or redirect it to a file, Termdown uses text headings and preserves the Mermaid source.

## Customize the reader

Termdown picks a theme based on your terminal's background. To override it, run `termdown --theme light README.md` or use `--theme dark`.

Set defaults for the theme, heading fonts, and live preview in `~/.config/termdown/config.toml`. See the [sample configuration](config.example.toml) for all settings or run `termdown --help` for command-line options.

## Other ways to install

**macOS and Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/rrbe/termdown/master/install.sh | bash
```

The script installs to `/usr/local/bin` by default. Set `TERMDOWN_INSTALL_DIR` to choose another directory.

**Windows (PowerShell)**

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/rrbe/termdown/releases/latest/download/termdown-installer.ps1 | iex"
```

Run the installer again to update. For manual installation, download the archive for your platform and its SHA-256 checksum from the [latest release](https://github.com/rrbe/termdown/releases/latest).

**Other Cargo commands**

- `cargo binstall termdown` installs a prebuilt binary with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall).
- `cargo install --git https://github.com/rrbe/termdown` builds from the latest source.

## Uninstall

For Cargo installations, run `cargo uninstall termdown`.

If you used the macOS or Linux install script, run the following command to remove Termdown and keep your settings. Omit `TERMDOWN_KEEP_CONFIG=1` to delete the configuration directory too.

```sh
curl -fsSL https://raw.githubusercontent.com/rrbe/termdown/master/uninstall.sh | TERMDOWN_KEEP_CONFIG=1 bash
```

## License

[Apache-2.0](LICENSE)
