use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn binary_path() -> &'static str {
    env!("CARGO_BIN_EXE_termdown")
}

fn run_termdown(
    args: &[&str],
    stdin: Option<&str>,
    envs: &[(&str, &str)],
    removed_envs: &[&str],
) -> Output {
    let mut command = Command::new(binary_path());
    command.args(args);
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    // Isolate config loading from the developer/CI environment so a real
    // ~/.config/termdown/config.toml (or $XDG_CONFIG_HOME) can't leak in.
    // Callers may re-set any of these via `envs`.
    command.env_remove("HOME");
    command.env_remove("USERPROFILE");
    command.env_remove("XDG_CONFIG_HOME");

    // Terminal capabilities are set by each test, independently of the runner.
    for key in ["TERM", "TERM_PROGRAM", "KITTY_WINDOW_ID", "TMUX", "STY"] {
        command.env_remove(key);
    }

    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });

    for (key, value) in envs {
        command.env(key, value);
    }
    for key in removed_envs {
        command.env_remove(key);
    }

    let mut child = command.spawn().expect("failed to spawn termdown");
    if let Some(input) = stdin {
        child
            .stdin
            .as_mut()
            .expect("stdin should be piped")
            .write_all(input.as_bytes())
            .expect("failed to write stdin");
    }

    child.wait_with_output().expect("failed to collect output")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout should be valid UTF-8")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr should be valid UTF-8")
}

fn strip_ansi(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for nc in chars.by_ref() {
                        if nc.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                Some('_') | Some(']') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// A throwaway directory tree, cleaned up on drop. Files are written at
/// caller-chosen relative paths so the same helper can stage either an XDG
/// config root (`termdown/config.toml`) or a fake `$HOME` (`.termdown/...`).
struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should move forward")
            .as_nanos();
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "termdown-cfg-{}-{}-{}",
            std::process::id(),
            unique,
            seq
        ));
        fs::create_dir_all(&root).expect("failed to create temp dir");
        Self { root }
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("failed to create temp subdir");
        }
        fs::write(path, contents).expect("failed to write temp file");
    }

    fn path_str(&self) -> &str {
        self.root.to_str().expect("temp path should be valid UTF-8")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn help_flag_prints_usage() {
    let output = run_termdown(&["--help"], None, &[], &[]);
    let stdout = stdout_text(&output);

    assert!(output.status.success());
    assert!(stdout.contains("Render Markdown with large-font headings in the terminal"));
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("Config: ~/.config/termdown/config.toml"));
    assert!(stderr_text(&output).trim().is_empty());
}

#[test]
fn version_flag_prints_version() {
    let output = run_termdown(&["--version"], None, &[], &[]);

    assert!(output.status.success());
    assert_eq!(
        stdout_text(&output),
        format!("termdown {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(stderr_text(&output).trim().is_empty());
}

#[test]
fn licenses_include_embedded_syntax_and_theme_notices() {
    let output = run_termdown(&["--licenses"], None, &[], &[]);
    assert!(output.status.success());
    let notices = stdout_text(&output);
    assert!(notices.contains("# Syntaxes"));
    assert!(notices.contains("# Themes"));
    assert!(notices.contains("Copyright (c) 2019 Son A. Pham"));
    assert!(notices.contains("Permission is hereby granted"));
}

#[test]
fn cat_renders_code_with_theme_syntax_and_background_colors() {
    for (theme, comment, background) in [
        ("light", "\x1b[38;2;60;82;109m", "\x1b[48;2;240;244;248m"),
        ("dark", "\x1b[38;2;141;161;185m", "\x1b[48;2;36;43;55m"),
    ] {
        let output = run_termdown(
            &["--cat", "--theme", theme],
            Some("```rust\n// comment\n\n    42\n```\n"),
            &[],
            &[],
        );
        assert!(output.status.success());
        let stdout = stdout_text(&output);
        assert_eq!(strip_ansi(&stdout), "  // comment\n\n      42\n");
        assert!(stdout.contains(&format!("{comment} comment")));
        assert_eq!(stdout.matches(background).count(), 2);
    }
}

#[test]
fn stdin_wraps_paragraphs_inside_the_cat_margin() {
    let word = "x".repeat(76);
    let input = format!("{word} end\n");
    let output = run_termdown(&["-"], Some(&input), &[("TERM_PROGRAM", "ghostty")], &[]);

    assert!(output.status.success());
    assert_eq!(stdout_text(&output), format!("  {word}\n  end\n"));
    assert!(stderr_text(&output).trim().is_empty());
}

#[test]
fn stdin_renders_quietly_in_tmux_with_inherited_kitty_markers() {
    let output = run_termdown(
        &["-"],
        Some("hello\n"),
        &[
            ("TERM", "tmux-256color"),
            ("TERM_PROGRAM", "kitty"),
            ("KITTY_WINDOW_ID", "1"),
        ],
        &[],
    );
    assert!(output.status.success());
    assert_eq!(stdout_text(&output), "  hello\n");
    assert!(stderr_text(&output).is_empty());
}

#[test]
fn piped_mermaid_output_keeps_source() {
    let output = run_termdown(
        &["--theme", "dark", "-"],
        Some("```mermaid\nflowchart LR\nA[开始] --> B[结束]\n```\n"),
        &[("TERM_PROGRAM", "ghostty")],
        &[],
    );
    assert!(output.status.success());
    let stdout = stdout_text(&output);
    assert!(!stdout.contains("\x1b_G"));
    let stdout = strip_ansi(&stdout);
    assert!(stdout.contains("flowchart LR"));
    assert!(stdout.contains("A[开始] --> B[结束]"));
}

#[test]
fn piped_file_and_explicit_cat_match_the_syntax_snapshot() {
    let path = "tests/fixtures/syntax.md";
    let expected = include_str!("fixtures/syntax.ansi");
    for args in [
        &["--theme", "dark", path][..],
        &["--cat", "--theme", "dark", path],
    ] {
        let output = run_termdown(args, None, &[("TERM_PROGRAM", "ghostty")], &[]);
        let stderr = stderr_text(&output);
        assert!(
            output.status.success() && stderr.trim().is_empty(),
            "{args:?}: {stderr}"
        );
        let actual = stdout_text(&output);
        assert!(
            !actual.contains("\x1b_G"),
            "piped output must not contain images"
        );
        if actual != expected {
            let tmp = std::env::temp_dir().join("termdown-syntax.ansi");
            fs::write(&tmp, actual).expect("write actual snapshot");
            panic!(
                "snapshot mismatch for {args:?}: diff -u tests/fixtures/syntax.ansi {}",
                tmp.display()
            );
        }
    }
}

// Frontmatter is only recognized at the start of a document.
#[test]
fn toml_frontmatter_is_folded() {
    let input = "+++\ntitle = \"Guide\"\ndraft = false\n+++\n\nBody\n";
    let output = run_termdown(&["-"], Some(input), &[], &[]);
    assert!(output.status.success(), "{}", stderr_text(&output));
    assert_eq!(
        stdout_text(&output),
        "  \x1b[2m[metadata · title=Guide, draft=false]\x1b[0m\n\n  Body\n"
    );
}

#[test]
fn folded_yaml_and_nested_keys_keep_the_body_separate() {
    let input = "---
description: >
  first line
  second line
nested:
  key: value
title: Guide
---

Body
";
    let output = run_termdown(&["-"], Some(input), &[], &[]);
    assert!(output.status.success(), "{}", stderr_text(&output));
    assert_eq!(
        stdout_text(&output),
        "  \x1b[2m[metadata · description=>, key=value, title=Guide]\x1b[0m\n\n  Body\n"
    );
}

#[test]
fn rule_in_the_body_is_rendered_without_frontmatter() {
    let output = run_termdown(&["-"], Some("Before\n\n---\n\nAfter\n"), &[], &[]);
    assert!(output.status.success(), "{}", stderr_text(&output));
    assert_eq!(
        stdout_text(&output),
        format!(
            "  Before\n\n  \x1b[2m{}\x1b[0m\n\n  After\n",
            "─".repeat(60)
        )
    );
}

#[test]
fn missing_file_returns_read_error() {
    let missing = std::env::temp_dir().join(format!(
        "termdown-missing-{}-{}.md",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time should move forward")
            .as_nanos()
    ));
    let output = run_termdown(
        &[missing.to_str().expect("path should be valid UTF-8")],
        None,
        &[("TERM_PROGRAM", "ghostty")],
        &[],
    );

    assert!(!output.status.success());
    assert!(
        stderr_text(&output).contains(&format!("Error reading {}", missing.display())),
        "stderr was: {}",
        stderr_text(&output)
    );
}

#[test]
fn html_inline_tags_map_to_ansi_and_block_renders_dim() {
    let input =
        "hello <b>bold</b> <u>under</u> and <!-- hidden --> tail\n\n<div>\n<p>x</p>\n</div>\n";
    let output = run_termdown(&["-"], Some(input), &[("TERM_PROGRAM", "ghostty")], &[]);
    let raw = stdout_text(&output);
    let clean = strip_ansi(&raw);

    assert!(output.status.success(), "stderr: {}", stderr_text(&output));

    // Comment gone, inline tag text preserved.
    assert!(
        clean.contains("hello bold under and  tail"),
        "clean output was: {clean:?}"
    );
    // Block HTML lines preserved verbatim.
    assert!(clean.contains("<div>"), "clean output was: {clean:?}");
    assert!(clean.contains("<p>x</p>"), "clean output was: {clean:?}");
    assert!(clean.contains("</div>"), "clean output was: {clean:?}");

    // ANSI codes present in raw output: bold (\x1b[1m) and underline (\x1b[4m).
    assert!(raw.contains("\x1b[1m"), "raw output: {raw:?}");
    assert!(raw.contains("\x1b[4m"), "raw output: {raw:?}");
}

#[test]
fn unrecognized_terminal_renders_quietly() {
    let output = run_termdown(
        &["-"],
        Some("hello\n"),
        &[("TERM_PROGRAM", "new-terminal"), ("TERM", "xterm-256color")],
        &[],
    );

    assert!(output.status.success());
    assert_eq!(stdout_text(&output), "  hello\n");
    assert!(stderr_text(&output).is_empty());
}

#[test]
fn xdg_config_home_is_honored_for_config_loading() {
    let doc = "---\ntitle: Hello\nauthor: Me\n---\n\nPlain body text.\n";

    // Baseline: with no config at all, the folded metadata summary is shown.
    let baseline = run_termdown(&["--cat"], Some(doc), &[("TERM_PROGRAM", "ghostty")], &[]);
    let baseline_out = strip_ansi(&stdout_text(&baseline));
    assert!(
        baseline.status.success(),
        "stderr: {}",
        stderr_text(&baseline)
    );
    assert!(
        baseline_out.contains("[metadata ·"),
        "baseline should show the metadata summary, was: {baseline_out:?}"
    );

    // A `config.toml` placed at `$XDG_CONFIG_HOME/termdown/` must take effect:
    // `metadata = false` hides the summary the baseline rendered.
    let cfg = TempDir::new();
    cfg.write("termdown/config.toml", "metadata = false\n");
    let configured = run_termdown(
        &["--cat"],
        Some(doc),
        &[
            ("TERM_PROGRAM", "ghostty"),
            ("XDG_CONFIG_HOME", cfg.path_str()),
        ],
        &[],
    );
    let configured_out = strip_ansi(&stdout_text(&configured));
    assert!(
        configured.status.success(),
        "stderr: {}",
        stderr_text(&configured)
    );
    assert!(
        !configured_out.contains("[metadata"),
        "config should hide the metadata summary, was: {configured_out:?}"
    );
    assert!(
        configured_out.contains("Plain body text"),
        "body should still render, was: {configured_out:?}"
    );
}

#[test]
fn legacy_config_location_triggers_migration_warning() {
    // A fake $HOME that still holds the pre-XDG `~/.termdown/config.toml` but
    // has no config at the new XDG path. termdown should ignore the legacy
    // file and warn the user to move it, instead of failing silently.
    let home = TempDir::new();
    home.write(".termdown/config.toml", "theme = \"dark\"\n");

    let output = run_termdown(
        &["--cat"],
        Some("hello\n"),
        &[("TERM_PROGRAM", "ghostty"), ("HOME", home.path_str())],
        &[],
    );

    assert!(output.status.success(), "stderr: {}", stderr_text(&output));
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("ignoring legacy config"),
        "expected a migration warning, stderr was: {stderr:?}"
    );
    // Match the legacy dir name only (not a `/`-joined path) so the assertion
    // holds on Windows, where `Path::display` uses `\` separators. The new
    // path is `.config<sep>termdown`, which never contains `.termdown`.
    assert!(
        stderr.contains(".termdown"),
        "warning should name the legacy path, stderr was: {stderr:?}"
    );
}
