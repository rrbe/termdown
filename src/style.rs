use unicode_width::UnicodeWidthChar;

use crate::theme::{ResolvedTheme, Theme};

// ─── Heading Styles ─────────────────────────────────────────────────────────

pub struct HeadingStyle {
    pub size: f32,
    pub color: [u8; 4],
    pub bg_color: Option<[u8; 4]>,
    pub tracking: f32,
    pub pad_x: u32,
    pub pad_top: u32,
    pub pad_bottom: u32,
}

pub fn heading_style(level: u8, theme: ResolvedTheme) -> HeadingStyle {
    if level == 1 {
        return HeadingStyle {
            size: 96.0,
            color: [255; 4],
            bg_color: Some([67, 56, 202, 255]),
            tracking: 2.5,
            pad_x: 20,
            pad_top: 4,
            pad_bottom: 2,
        };
    }

    let blue = match theme.base {
        Theme::Dark => [0, 175, 255, 255],
        Theme::Light => [0, 80, 160, 255],
    };
    let color = match (level, theme.background) {
        (2 | 3, Some(bg)) => contrasting_blue(blue, bg),
        _ => blue,
    };
    let (size, tracking, pad_top) = if level == 2 {
        (72.0, 1.5, 2)
    } else {
        (56.0, 1.0, 1)
    };
    HeadingStyle {
        size,
        color,
        bg_color: None,
        tracking,
        pad_x: 2,
        pad_top,
        pad_bottom: 1,
    }
}

fn relative_luminance(rgb: [f64; 3]) -> f64 {
    let [r, g, b] = rgb.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrasting_blue([r, g, b, alpha]: [u8; 4], background: [f64; 3]) -> [u8; 4] {
    let bg = relative_luminance(background);
    let contrast = |fg: f64| (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
    let target = if contrast(1.0) > contrast(0.0) {
        255.0
    } else {
        0.0
    };

    // Mix in sRGB and test the quantized color that goes into the PNG.
    let mut rgb = [r, g, b];
    for step in 1..=255 {
        if contrast(relative_luminance(rgb.map(|v| f64::from(v) / 255.0))) >= 4.5 {
            break;
        }
        rgb = [r, g, b].map(|v| {
            let v = f64::from(v);
            (v + (target - v) * f64::from(step) / 255.0).round() as u8
        });
    }
    [rgb[0], rgb[1], rgb[2], alpha]
}

// ─── ANSI Escape Codes ──────────────────────────────────────────────────────

pub const BOLD_ON: &str = "\x1b[1m";
pub const ITALIC_ON: &str = "\x1b[3m";
pub const ITALIC_OFF: &str = "\x1b[23m";
pub const DIM_ON: &str = "\x1b[2m";
pub const STRIKETHROUGH_ON: &str = "\x1b[9m";
pub const STRIKETHROUGH_OFF: &str = "\x1b[29m";
pub const UNDERLINE_ON: &str = "\x1b[4m";
pub const UNDERLINE_OFF: &str = "\x1b[24m";
pub const RESET: &str = "\x1b[0m";

// Note: ANSI SGR 22 turns off BOTH bold and dim simultaneously.
// There is no way to turn off only one. Use RESET to safely end
// sections where bold and dim might overlap.

// ─── Theme-Aware Colors ────────────────────────────────────────────────────

pub struct Colors {
    pub link: &'static str,
    pub code_fg: &'static str,
    pub quote_bar: &'static str,
    pub quote_text: &'static str,
    pub url: &'static str,
}

impl Colors {
    pub fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self {
                link: "\x1b[36m",               // cyan
                code_fg: "\x1b[38;5;213m",      // pink/magenta
                quote_bar: "\x1b[38;5;240m",    // gray
                quote_text: "\x1b[3;38;5;250m", // italic light gray
                url: "\x1b[38;5;245m",          // subdued gray
            },
            Theme::Light => Self {
                link: "\x1b[38;5;26m",          // dark blue
                code_fg: "\x1b[38;5;125m",      // dark magenta
                quote_bar: "\x1b[38;5;243m",    // medium gray
                quote_text: "\x1b[3;38;5;242m", // italic medium-dark gray
                url: "\x1b[38;5;241m",          // dark gray
            },
        }
    }
}

// ─── ANSI Utilities ─────────────────────────────────────────────────────────

pub fn horizontal_rule(width: usize) -> String {
    "─".repeat(width.min(62).saturating_sub(2).max(1))
}

/// Take a run of text or one complete ANSI escape, leaving its bytes intact.
pub fn next_ansi_part(s: &str) -> (&str, &str) {
    let end = if let Some(csi) = s.strip_prefix("\x1b[") {
        csi.find(|c: char| ('@'..='~').contains(&c)).map(|i| i + 3)
    } else if s.starts_with("\x1b_") || s.starts_with("\x1b]") {
        s.find("\x1b\\").map(|i| i + 2)
    } else if let Some(rest) = s.strip_prefix('\x1b') {
        Some(1 + rest.chars().next().map_or(0, char::len_utf8))
    } else {
        s.find('\x1b')
    };
    s.split_at(end.unwrap_or(s.len()))
}

/// Strip ANSI escape sequences from a string.
pub fn strip_ansi(mut s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    while !s.is_empty() {
        let (part, rest) = next_ansi_part(s);
        if !part.starts_with('\x1b') {
            result.push_str(part);
        }
        s = rest;
    }
    result
}

/// Calculate the display width of a string, ignoring ANSI codes and
/// counting CJK double-width characters as 2.
pub fn display_width(s: &str) -> usize {
    strip_ansi(s)
        .chars()
        .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_csi_osc_and_apc_sequences() {
        let text = format!(
            "a{BOLD_ON}b{RESET}\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\c\x1b_hidden\x1b\\d"
        );

        assert_eq!(strip_ansi(&text), "ablinkcd");
    }

    #[test]
    fn display_width_ignores_ansi_and_counts_wide_chars() {
        let text = format!("{BOLD_ON}\u{597D}{RESET}a");

        assert_eq!(display_width(&text), 3);
    }
}
