#![cfg(unix)]

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const GRAPHICS_QUERY: &[u8] = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c";
const GRAPHICS_OK: &[u8] = b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c";

struct Terminal {
    graphics_reply: &'static [u8],
    master: Box<dyn MasterPty + Send>,
    input: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    output: Receiver<Vec<u8>>,
    parser: vt100::Parser,
    bytes: Vec<u8>,
    _directory: tempfile::TempDir,
}

fn size(rows: u16, cols: u16, cell_height: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: cols * 8,
        pixel_height: rows * cell_height,
    }
}

impl Terminal {
    fn open(markdown: &str, size: PtySize) -> Self {
        Self::open_in(markdown, size, "unknown", GRAPHICS_OK)
    }

    fn open_in(
        markdown: &str,
        size: PtySize,
        program: &str,
        graphics_reply: &'static [u8],
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("doc.md"), markdown).unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_termdown"));
        command.args(["--no-bell", "--theme", "dark", "doc.md"]);
        command.cwd(directory.path());
        command.env("XDG_CONFIG_HOME", directory.path());
        command.env("TERM", "xterm-256color");
        command.env("TERM_PROGRAM", program);
        command.env_remove("NO_COLOR");
        command.env_remove("KITTY_WINDOW_ID");
        command.env_remove("TMUX");
        command.env_remove("STY");

        let pair = native_pty_system().openpty(size).unwrap();
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let input = pair.master.take_writer().unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut term = Self {
            graphics_reply,
            master: pair.master,
            child,
            input,
            output,
            parser: vt100::Parser::new(size.rows, size.cols, 0),
            bytes: vec![],
            _directory: directory,
        };
        term.wait("initial status bar", |t| {
            t.row(size.rows - 1).contains("doc.md")
        });
        term
    }

    fn send(&mut self, keys: &[u8]) {
        self.input.write_all(keys).unwrap();
        self.input.flush().unwrap();
    }

    fn row(&self, row: u16) -> String {
        let screen = self.parser.screen();
        screen.contents_between(row, 0, row, screen.size().1)
    }

    fn wait(&mut self, condition: &str, ready: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !ready(self) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let next = self.output.recv_timeout(remaining).unwrap_or_else(|e| {
                panic!("{condition}: {e}\n{}", self.parser.screen().contents())
            });
            let start = self.bytes.len();
            self.bytes.extend_from_slice(&next);
            for (request, reply) in [
                (GRAPHICS_QUERY, self.graphics_reply),
                (b"\x1b[6n".as_slice(), b"\x1b[1;1R".as_slice()),
                // Ghostty, 57 x 21 cells in a padded 984 x 844 pixel window.
                (b"\x1b[16t", b"\x1b[6;39;17t"),
            ] {
                if self.bytes[start.saturating_sub(request.len() - 1)..]
                    .windows(request.len())
                    .any(|s| s == request)
                {
                    self.send(reply);
                }
            }
            self.parser.process(&next);
            assert!(
                Instant::now() <= deadline,
                "{condition}\n{}",
                self.parser.screen().contents()
            );
        }
    }

    fn resize(&mut self, size: PtySize) {
        self.parser.set_size(size.rows, size.cols);
        self.master.resize(size).unwrap();
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn navigate_the_syntax_document_in_text_mode() {
    let mut term = Terminal::open_in(
        include_str!("fixtures/syntax.md"),
        size(18, 80, 16),
        "unknown",
        b"\x1b[?62;22c",
    );
    assert!(term.row(0).starts_with("[metadata · title=Markdown syntax"));
    term.send(b"/flowchart LR\r");
    term.wait("Mermaid source", |t| {
        (0..17).any(|row| t.row(row).trim() == "flowchart LR")
    });
    term.send(b"G");
    term.wait("last section", |t| t.row(16).contains("Unicode: 😄 🚀 🎉"));
    term.send(b"gg");
    term.wait("frontmatter", |t| t.row(0).starts_with("[metadata ·"));
}

#[test]
fn heading_jump_and_forward_scroll_agree_on_the_last_page() {
    let body: String = (0..16).map(|n| format!("row-{n:02}\n\n")).collect();
    let mut term = Terminal::open(&(body + "#### END"), size(8, 64, 16));
    term.send(b"]");
    term.wait("last heading at the bottom of the page", |t| {
        t.row(6).trim_end() == "END"
    });
    let top = term.row(0);
    term.send(b"\x1b[B\x1b[6~/");
    term.wait("processed Down and PageDown", |t| t.row(7).starts_with('/'));
    assert_eq!(term.row(0), top);
    assert_eq!(term.row(6).trim_end(), "END");
}

#[test]
fn contents_tracks_heading_jumps_within_the_last_page() {
    let body: String = (0..16).map(|n| format!("row-{n:02}\n\n")).collect();
    let mut term = Terminal::open(&(body + "#### First\n\n#### Second"), size(8, 64, 16));
    for (key, heading) in [("]]t", "Second"), ("\x1b[B[", "First"), ("]", "Second")] {
        term.send(key.as_bytes());
        term.wait(heading, |t| {
            (0..7).any(|r| {
                t.row(r)
                    .split_once('│')
                    .is_some_and(|(entry, _)| entry.trim() == heading)
                    && t.parser.screen().cell(r, 6).unwrap().inverse()
            }) && t.row(6).ends_with("Second")
        });
    }
}

#[test]
fn opening_contents_keeps_the_paragraph_at_the_top() {
    let body: String = (0..20)
        .map(|n| format!("P{n:02}-{}\n\n", "x".repeat(48)))
        .collect();
    let mut term = Terminal::open(&body, size(9, 64, 16));
    term.send(b"\x1b[6~");
    term.wait("page begins at P04", |t| t.row(0).starts_with("P04-"));
    term.send(b"t");
    term.wait("same paragraph beside contents", |t| {
        let row = t.row(0);
        row.contains("Contents") && row.contains("P04-")
    });
}

#[test]
fn long_text_headings_wrap_in_the_reading_pane() {
    let mut term = Terminal::open("#### 12345678901中文标题\n\nAfter", size(9, 12, 16));
    assert_eq!(term.row(0), "12345678901");
    assert_eq!(term.row(1), "中文标题");
    term.resize(size(9, 26, 16));
    term.wait("heading fits again", |t| t.row(0) == "12345678901中文标题");
}

#[test]
fn wide_tables_wrap_cells_and_keep_the_last_column_visible() {
    let mut term = Terminal::open(
        "| ID | Description | State |\n|---|---|---|\n| A | 一二三四五六七八九十 | Ready |\n| B | one | Ready |\n| C | two | Ready |",
        size(12, 24, 16),
    );
    assert!(term.row(0).ends_with("State"));
    assert!(term.row(2).ends_with("Ready"));
    assert!(term.row(3).contains("六七八九十"));
    assert_eq!(term.row(4), "");
    assert!(term.row(5).starts_with('B'));
    assert_eq!(term.row(6), "");
    assert!(term.row(7).starts_with('C'));
    term.resize(size(12, 50, 16));
    term.wait("table fits again", |t| {
        t.row(2).contains("一二三四五六七八九十")
    });
    assert!(term.row(2).ends_with("Ready"));
    assert!(term.row(3).starts_with('B'));
    assert!(term.row(4).starts_with('C'));
}

#[test]
fn quote_bars_follow_wrapped_text_and_rules_are_visible() {
    let term = Terminal::open("> First\n> > 你好世界\n\n---\n\nAfter", size(10, 12, 16));
    assert_eq!(term.row(0), "│  First");
    assert_eq!(term.row(1), "│  │  你好");
    assert_eq!(term.row(2), "│  │  世界");
    assert_eq!(term.row(4), "──────────");
    assert_eq!(term.row(6), "After");
}

#[test]
fn text_headings_and_quoted_paragraphs_keep_their_spacing_and_colors() {
    let term = Terminal::open(
        "Intro\n\n#### Setup\n\nOpen\n`package.json`.\n\n> First\n>\n> Second",
        size(12, 36, 16),
    );
    let rows: Vec<_> = (0..8).map(|i| term.row(i)).collect();
    assert_eq!(
        rows,
        [
            "Intro",
            "",
            "Setup",
            "Open package.json.",
            "",
            "│  First",
            "│  ",
            "│  Second"
        ]
    );
    let screen = term.parser.screen();
    assert_eq!(screen.cell(3, 5).unwrap().fgcolor(), vt100::Color::Idx(213));
    assert_eq!(screen.cell(3, 5).unwrap().bgcolor(), vt100::Color::Idx(236));
    assert_eq!(screen.cell(3, 17).unwrap().bgcolor(), vt100::Color::Default);
    assert_eq!(screen.cell(7, 3).unwrap().fgcolor(), vt100::Color::Idx(248));
}

#[test]
fn wrapped_list_text_aligns_with_the_first_word() {
    let term = Terminal::open(
        "- abcdefghij尾\n  - abcdefgh尾\n- [x] abcdefgh尾\n  task\n\n10. abcdefgh尾\n    next",
        size(13, 12, 16),
    );
    assert_eq!(term.row(0), "• abcdefghij");
    assert_eq!(term.row(1), "  尾");
    assert_eq!(term.row(2), "  • abcdefgh");
    assert_eq!(term.row(3), "    尾");
    assert_eq!(term.row(4), "");
    assert_eq!(term.row(6), "    尾 task");
    assert_eq!(term.row(7), "");
    assert_eq!(term.row(9), "    尾 next");
}

#[test]
fn prose_wraps_at_words_and_keeps_chinese_punctuation_with_text() {
    let term = Terminal::open(
        "Read this **example**  \n一二三四五六，七  \n一二三四五（六）\n\n- 一二三四五。",
        size(12, 12, 16),
    );
    let rows: Vec<_> = (0..9).map(|i| term.row(i)).collect();
    assert_eq!(
        rows,
        [
            "Read this",
            "example",
            "一二三四五",
            "六，七",
            "一二三四",
            "五（六）",
            "",
            "• 一二三",
            "  四五。"
        ]
    );
}

#[test]
fn list_spacing_tracks_the_widest_sibling_at_the_current_width() {
    let mut term = Terminal::open("- A\n- B\n- hello world\n- C\n- D", size(14, 12, 16));
    let rows: Vec<_> = (0..10).map(|i| term.row(i)).collect();
    assert_eq!(
        rows,
        [
            "• A",
            "",
            "• B",
            "",
            "• hello",
            "  world",
            "",
            "• C",
            "",
            "• D"
        ]
    );
    term.resize(size(14, 24, 16));
    term.wait("single-line items pack together", |t| {
        t.row(2) == "• hello world"
    });
    assert_eq!(term.row(3), "• C");
    assert_eq!(term.row(4), "• D");
}

#[test]
fn reflow_round_trip_keeps_the_offset_inside_a_paragraph() {
    let body: String = (0..400).map(|n| format!("{n:03} ")).collect();
    let mut term = Terminal::open(&body, size(9, 64, 16));
    term.send(b"\x1b[6~");
    term.wait("wrapped line begins at word 128", |t| {
        t.row(0).starts_with("128 ")
    });
    let before = term.row(0);
    term.send(b"t");
    term.wait("same word visible beside contents", |t| {
        t.row(0).contains("Contents") && t.row(0).contains("128")
    });
    term.send(b"t");
    term.wait("original wrapped line restored", |t| t.row(0) == before);
}

#[test]
fn search_caret_tracks_the_insertion_point() {
    let mut term = Terminal::open("body", size(8, 64, 16));
    term.send(b"/abc");
    term.wait("search text", |t| t.row(7).starts_with("/abc"));
    term.send(b"\x1b[D");
    term.wait("caret over c", |t| {
        t.row(7).starts_with("/abc")
            && !t.parser.screen().hide_cursor()
            && t.parser.screen().cursor_position() == (7, 3)
    });
    term.send(b"X");
    term.wait("insert before c", |t| {
        t.row(7).starts_with("/abXc")
            && !t.parser.screen().hide_cursor()
            && t.parser.screen().cursor_position() == (7, 4)
    });
    term.send("中".as_bytes());
    term.wait("wide character moves the caret two columns", |t| {
        t.row(7).starts_with("/abX中c") && t.parser.screen().cursor_position() == (7, 6)
    });
    term.resize(size(8, 5, 16));
    term.wait("caret and insertion text fit a narrow prompt", |t| {
        t.row(7).starts_with("/X中c") && t.parser.screen().cursor_position() == (7, 4)
    });
}

#[test]
fn search_moves_and_inserts_around_a_whole_emoji() {
    let body: String = (0..16).map(|n| format!("row-{n:02}\n\n")).collect();
    let mut term = Terminal::open(&(body + "target !👩‍💻-X"), size(8, 64, 16));
    term.send("/👩‍💻X".as_bytes());
    term.send(b"\x1b[D\x1b[D");
    term.wait("caret before emoji", |t| {
        t.row(7).contains('X') && t.parser.screen().cursor_position() == (7, 1)
    });
    term.send(b"!\x1b[C");
    term.wait("caret after emoji", |t| {
        t.row(7).starts_with("/!") && t.parser.screen().cursor_position() == (7, 4)
    });
    term.send(b"-\r");
    term.wait("edited query finds the target", |t| {
        t.row(6).starts_with("target ")
    });
}

fn heading_page() -> String {
    String::from("# Heading\n\n")
        + &(0..24)
            .map(|n| format!("BODY{n:02}\n\n"))
            .collect::<String>()
}

#[test]
fn link_selection_skips_folded_and_expanded_metadata() {
    let mut term = Terminal::open(
        "---\ntitle: Guide\n---\n\n[One](one.md) [**Two**](two.md)",
        size(12, 72, 16),
    );
    term.send(b"\r");
    term.wait("links below folded metadata", |t| {
        t.row(11).contains("[1]One  [2]Two")
    });
    term.send(b"\x1b");
    term.wait("closed link menu", |t| !t.row(11).contains("[1]One"));
    term.send(b"m\r");
    term.wait("links below expanded metadata", |t| {
        t.row(0).contains("metadata") && t.row(11).contains("[1]One  [2]Two")
    });
}

#[test]
fn text_headings_when_the_graphics_probe_fails_even_with_a_known_terminal_name() {
    for reply in [
        b"\x1b[?62;22c".as_slice(),
        b"\x1b_Gi=31;EINVAL:bad command\x1b\\\x1b[?62;22c",
        b"\x1b_Gi=32;OK\x1b\\\x1b[?62;22c",
        b"",
    ] {
        let term = Terminal::open_in("# Heading\n\nBody", size(12, 64, 16), "kitty", reply);
        assert_eq!(term.row(0), "Heading");
    }
}

#[test]
fn search_can_jump_to_a_heading_rendered_as_an_image() {
    let body = "text\n\n".repeat(16) + "## Use `pnpm`\n\nFound body";
    let mut term = Terminal::open(&body, size(12, 64, 16));
    term.send(b"/Use pnpm\r");
    term.wait("rendered heading and following paragraph", |t| {
        t.row(10) == "Found body" && String::from_utf8_lossy(&t.bytes).contains("\x1b_Ga=p,")
    });
}

#[test]
fn linked_document_resolves_images_relative_to_its_own_directory() {
    let mut term = Terminal::open("[Album](photos/album.md)", size(12, 40, 16));
    let dir = term._directory.path().join("photos");
    std::fs::create_dir(&dir).unwrap();
    image::RgbImage::new(640, 160)
        .save(dir.join("blue sky.png"))
        .unwrap();
    std::fs::write(
        dir.join("album.md"),
        "before[![Sky][photo]](../doc.md)after\n\none\n\ntwo\n\nthree\n\nfour\n\n[photo]: blue%20sky.png",
    )
    .unwrap();
    term.send(b"\r");
    term.wait("image between paragraphs in the linked document", |t| {
        let output = String::from_utf8_lossy(&t.bytes);
        output.contains("\x1b_Gf=100,a=t,")
            && output.contains("\x1b[2;1H\x1b_Ga=p,i=1,p=1,C=1,q=2,c=40;")
            && t.row(0) == "before"
            && t.row(6) == "after"
    });
    assert_eq!(
        term.bytes
            .windows(GRAPHICS_QUERY.len())
            .filter(|w| *w == GRAPHICS_QUERY)
            .count(),
        1
    );
    term.send(b"jj");
    term.wait("first row of the image scrolled off screen", |t| {
        t.row(4) == "after"
    });
    term.send(b"\r");
    term.wait("follow the clipped image link", |t| t.row(0) == "Album");
    term.send(b"o");
    term.wait("back to the scrolled album", |t| t.row(4) == "after");
    term.send(b"i");
    term.wait("forward to the original document", |t| t.row(0) == "Album");
}

#[test]
fn scrolling_clips_and_restores_the_heading_image() {
    let mut term = Terminal::open(&heading_page(), size(24, 64, 12));
    let prefix = "\x1b[1;1H\x1b_Ga=p,i=1,p=1";
    term.wait("initial image", |t| {
        String::from_utf8_lossy(&t.bytes)
            .split_once(prefix)
            .is_some_and(|(_, rest)| rest.contains("\x1b\\"))
    });
    let initial = String::from_utf8_lossy(&term.bytes);
    let (_, placement) = initial.split_once(prefix).unwrap();
    let (options, _) = placement.split_once(';').unwrap();
    // Font metrics vary by platform. The first cell includes the placement offset.
    let offset = options
        .split(',')
        .find_map(|part| part.strip_prefix("Y="))
        .map(|v| v.parse::<u32>().unwrap())
        .unwrap_or(0);
    let crop = format!(",y={},", 12 - offset);
    let restored = format!("{prefix}{options};");
    term.bytes.clear();
    term.send(b"\x1b[B");
    term.wait("image cropped by one cell at row one", |t| {
        String::from_utf8_lossy(&t.bytes)
            .split("\x1b\\")
            .any(|packet| {
                packet.contains(prefix) && packet.contains(&crop) && !packet.contains(",Y=")
            })
    });
    term.bytes.clear();
    term.send(b"\x1b[A");
    term.wait("whole image restored at row one", |t| {
        String::from_utf8_lossy(&t.bytes).contains(&restored)
    });
}

#[test]
fn resized_heading_reserves_the_same_rows_as_a_fresh_open() {
    let doc = heading_page();
    let after = size(24, 65, 32);
    let fresh = Terminal::open(&doc, after);
    let first_body = |t: &Terminal| (0..23).find(|&r| t.row(r) == "BODY00").unwrap();
    let expected = first_body(&fresh);
    let before = size(24, 64, 12);
    let mut term = Terminal::open(&doc, before);
    let original = first_body(&term);
    assert_ne!(original, expected);
    term.resize(after);
    term.wait("immediate resize matches a fresh open", |t| {
        t.row(expected).trim_end() == "BODY00"
    });
    term.send(b"/abc");
    term.wait("search caret before resize", |t| {
        t.row(23).starts_with("/abc") && t.parser.screen().cursor_position() == (23, 4)
    });
    term.bytes.clear();
    term.resize(before);
    term.wait("body and image after resizing", |t| {
        let output = String::from_utf8_lossy(&t.bytes);
        let Some((_, frame)) = output.rsplit_once("\x1b[2J") else {
            return false;
        };
        let Some((_, uploaded)) = frame.split_once("a=t,i=1,") else {
            return false;
        };
        t.row(original).trim_end() == "BODY00"
            && uploaded.contains("a=p,i=1,p=1")
            && !t.parser.screen().hide_cursor()
            && t.parser.screen().cursor_position() == (23, 4)
    });
}

#[test]
fn headings_fit_the_body_when_contents_opens_and_closes() {
    use base64::Engine;

    let mut term = Terminal::open(
        "## A long heading that must shrink to fit the available space\n\nBody",
        size(18, 80, 20),
    );
    for (keys, width) in [("", 640u32), ("t", 400), ("t", 640)] {
        if !keys.is_empty() {
            term.bytes.clear();
            term.send(keys.as_bytes());
        }
        term.wait("heading placed", |t| {
            String::from_utf8_lossy(&t.bytes).contains("a=p,i=1,p=1")
        });
        let output = String::from_utf8_lossy(&term.bytes);
        let (_, upload) = output.split_once("a=t,i=1,").unwrap();
        let (_, payload) = upload.split_once(';').unwrap();
        let header = base64::engine::general_purpose::STANDARD
            .decode(&payload[..32])
            .unwrap();
        assert_eq!(&header[16..20], &width.to_be_bytes());
        let height = u32::from_be_bytes(header[20..24].try_into().unwrap());
        let row = (0..17)
            .find(|&row| term.row(row).ends_with("Body"))
            .unwrap();
        assert_eq!(u32::from(row), (height + 10).div_ceil(20));
    }
}

#[test]
fn padded_ghostty_window_uses_the_reported_cell_size() {
    let placement = |term: &mut Terminal| {
        term.wait("heading placed", |t| {
            String::from_utf8_lossy(&t.bytes)
                .split_once("a=p,i=1,p=1")
                .is_some_and(|(_, opts)| opts.contains(';'))
        });
        let output = String::from_utf8_lossy(&term.bytes);
        let (_, options) = output.split_once("a=p,i=1,p=1").unwrap();
        options.split_once(';').unwrap().0.to_owned()
    };
    let doc = "## Start\n\nBody";
    let mut screen = size(21, 57, 39);
    screen.pixel_width = 969;
    let reference = placement(&mut Terminal::open(doc, screen));
    screen.pixel_width = 984;
    screen.pixel_height = 844;
    let mut term = Terminal::open_in(doc, screen, "ghostty", GRAPHICS_OK);
    assert_eq!(placement(&mut term), reference);

    // Resizing with the same font should leave input to the event loop.
    term.bytes.clear();
    screen.cols = 55;
    screen.pixel_width = 950;
    term.resize(screen);
    assert_eq!(placement(&mut term), reference);
    assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b[16t"));
}
