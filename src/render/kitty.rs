use super::{ImageScale, SourceRows};
use base64::Engine;

/// Encode PNG data as a Kitty graphics protocol escape sequence.
/// A manual placement keeps the cursor at the origin even at zero offset.
/// The caller then advances it by the exact number of reserved rows.
pub fn display(png: &[u8], scale: Option<ImageScale>, manual_offset_y: Option<u32>) -> String {
    use base64::engine::general_purpose::STANDARD;
    let b64 = STANDARD.encode(png);
    let mut out = String::new();
    let total = b64.len();
    let mut offset = 0;
    let mut first = true;

    while offset < total {
        let end = (offset + 4096).min(total);
        let chunk = &b64[offset..end];
        let m = if end == total { "0" } else { "1" };
        if first {
            first = false;
            let size = placement_options(scale, manual_offset_y.unwrap_or(0));
            let cursor = if manual_offset_y.is_some() {
                ",C=1"
            } else {
                ""
            };
            out.push_str(&format!(
                "\x1b_Gf=100,a=T,q=2,m={m}{size}{cursor};{chunk}\x1b\\"
            ));
        } else {
            out.push_str(&format!("\x1b_Gm={m};{chunk}\x1b\\"));
        }
        offset = end;
    }

    out
}

// ─── Kitty Image Lifecycle Primitives ───────────────────────────────────────
//
// Unlike `display` which always transmits + displays in one go, these
// split the transmit + place + delete operations so the TUI can cache images
// on the terminal and re-position them cheaply on scroll.

use std::io::Write;

/// Transmit PNG data to the terminal and cache it under `id`. The image is
/// not displayed yet; call `place` afterwards.
pub fn transmit<W: Write>(w: &mut W, id: u32, png: &[u8]) -> std::io::Result<()> {
    use base64::engine::general_purpose::STANDARD;
    let b64 = STANDARD.encode(png);
    let total = b64.len();
    let mut offset = 0;
    let mut first = true;
    while offset < total {
        let end = (offset + 4096).min(total);
        let chunk = &b64[offset..end];
        let m = if end == total { "0" } else { "1" };
        if first {
            write!(w, "\x1b_Gf=100,a=t,i={id},q=2,m={m};{chunk}\x1b\\")?;
            first = false;
        } else {
            write!(w, "\x1b_Gm={m};{chunk}\x1b\\")?;
        }
        offset = end;
    }
    // Empty-payload edge case: still send a minimal terminating frame so the
    // terminal knows the transmission ended. For zero-length png this is only
    // reachable from test code; a real heading image is never empty.
    if total == 0 {
        write!(w, "\x1b_Gf=100,a=t,i={id},q=2,m=0;\x1b\\")?;
    }
    Ok(())
}

/// Place previously-transmitted image `id` at the given cell coordinates.
/// Moves the cursor explicitly because Kitty's `a=p` places at the current
/// cursor position; the `x` and `y` APC keys are source-image pixel offsets
/// (for cropping), not terminal cell coordinates.
///
/// The placement id matches the globally-unique image id. Reusing that pair
/// moves the existing placement instead of stacking another copy.
///
/// The `C=1` flag tells Kitty to NOT advance the cursor after placement.
/// Without it, placing a tall image near the bottom of the screen would
/// push the cursor past the last row, causing the terminal to scroll the
/// entire visible region upward — this snowballs across frames and
/// produces the "status bar creeps upward on each scroll" failure.
pub fn place<W: Write>(
    w: &mut W,
    id: u32,
    col: u16,
    row: u16,
    scale: Option<ImageScale>,
    crop: Option<SourceRows>,
    offset_y: u32,
) -> std::io::Result<()> {
    let crop = crop
        .map(|part| format!(",y={},h={}", part.y, part.height))
        .unwrap_or_default();
    // CUP (cursor position) is 1-indexed: row+1, col+1.
    let size = placement_options(scale, offset_y);
    write!(
        w,
        "\x1b7\x1b[{};{}H\x1b_Ga=p,i={id},p={id},C=1,q=2{size}{crop};\x1b\\\x1b8",
        row + 1,
        col + 1
    )
}

fn placement_options(scale: Option<ImageScale>, offset_y: u32) -> String {
    let mut size = match scale {
        Some(ImageScale::Columns(cols)) => format!(",c={cols}"),
        Some(ImageScale::Rows(rows)) => format!(",r={rows}"),
        Some(ImageScale::Pixels(..)) | None => String::new(),
    };
    if offset_y != 0 {
        size.push_str(&format!(",Y={offset_y}"));
    }
    size
}

/// Delete a single placement of `id`. Keeps the cached image data so future
/// `place` calls on the same id are cheap.
pub fn delete_placement<W: Write>(w: &mut W, id: u32) -> std::io::Result<()> {
    write!(w, "\x1b_Ga=d,d=i,i={id},p={id},q=2;\x1b\\")
}

/// Delete `id`'s placements AND free its cached image data (`d=I`, capital).
/// Unlike `delete_placement` (`d=i`), the terminal reclaims the stored PNG.
/// Used to reap ephemeral File Browser previews the user has scrolled past so
/// a long browse session doesn't accumulate orphaned image data.
pub fn delete_image_data<W: Write>(w: &mut W, id: u32) -> std::io::Result<()> {
    write!(w, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\")
}

/// Delete all placements and image data this client has created. Used at
/// TUI exit to clean up the terminal.
pub fn delete_all_for_client<W: Write>(w: &mut W) -> std::io::Result<()> {
    write!(w, "\x1b_Ga=d,d=A,q=2;\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{CellMetrics, CellSize};

    #[test]
    fn transmit_produces_a_eq_t_with_id() {
        let mut buf = Vec::new();
        transmit(&mut buf, 42, b"\x89PNG\r\n").unwrap();
        let s = String::from_utf8(buf).unwrap();
        // Lowercase 'a=t' — transmit without displaying.
        assert!(s.starts_with("\x1b_Gf=100,a=t,i=42,q=2"));
        assert!(s.ends_with("\x1b\\"));
    }

    #[test]
    fn transmit_chunks_large_payload() {
        // 8 KB PNG-ish payload; base64 is ~10.6 KB → 3 chunks of 4 KB.
        let mut buf = Vec::new();
        let payload = vec![0u8; 8_000];
        transmit(&mut buf, 7, &payload).unwrap();
        let s = String::from_utf8(buf).unwrap();
        // Every chunk is an APC-wrapped escape: count \x1b_G occurrences.
        let chunk_count = s.matches("\x1b_G").count();
        assert!(
            chunk_count >= 2,
            "expected chunked transmission, got {chunk_count} escape(s)"
        );
        // Middle chunks use m=1, final uses m=0.
        assert!(s.contains(";") && s.ends_with("\x1b\\"));
    }

    #[test]
    fn display_transmits_and_displays() {
        let s = display(b"\x89PNG\r\n", None, None);
        assert!(s.starts_with("\x1b_Gf=100,a=T,q=2"));
        assert!(s.ends_with("\x1b\\"));
    }

    #[test]
    fn fitted_images_only_send_the_limiting_axis() {
        let pixels = CellMetrics::default();
        let area = CellSize { cols: 80, rows: 15 };
        for (width, height, rows, scale, kitty_size) in [
            (608, 176, 11, None, ""),
            (800, 200, 10, Some(ImageScale::Columns(80)), ",c=80"),
            (320, 640, 15, Some(ImageScale::Rows(15)), ",r=15"),
        ] {
            let fit = pixels.body_fit(width, height, area);
            assert_eq!(fit.rows, rows);
            assert_eq!(fit.scale, scale);
            let display = display(b"png", fit.scale, None);
            assert!(display.starts_with(&format!("\x1b_Gf=100,a=T,q=2,m=0{kitty_size};")));
        }
    }

    #[test]
    fn iterm2_crops_the_resized_body_image_in_pixels() {
        let pixels = CellMetrics {
            iterm2: true,
            ..CellMetrics::default()
        };
        let fit = pixels.body_fit(800, 550, CellSize { cols: 40, rows: 20 });
        assert_eq!(fit.scale, Some(ImageScale::Pixels(320, 220)));
        assert_eq!(fit.rows, 14);
        let (scale, crop) = fit.visible_slice(550, 10, 4);
        assert_eq!(scale, fit.scale);
        assert_eq!(crop, Some(SourceRows { y: 160, height: 60 }));
    }

    #[test]
    fn clipped_diagram_rows_cover_the_source_at_the_original_scale() {
        let fit = CellMetrics::default().body_fit(320, 640, CellSize { cols: 80, rows: 15 });
        let (scale, top) = fit.visible_slice(640, 0, 7);
        let (next_scale, bottom) = fit.visible_slice(640, 7, 8);
        let (top, bottom) = (top.unwrap(), bottom.unwrap());
        assert_eq!(scale, Some(ImageScale::Rows(7)));
        assert_eq!(next_scale, Some(ImageScale::Rows(8)));
        assert_eq!(top.y, 0);
        assert_eq!(top.height, bottom.y);
        assert_eq!(bottom.y + bottom.height, 640);
    }

    #[test]
    fn place_produces_cursor_move_then_a_eq_p() {
        let mut buf = Vec::new();
        place(&mut buf, 7, 3, 5, None, None, 0).unwrap();
        let s = String::from_utf8(buf).unwrap();
        // Cursor move is 1-indexed (row+1, col+1), then place by image and
        // placement id with C=1 so kitty doesn't advance the cursor.
        assert_eq!(s, "\x1b7\x1b[6;4H\x1b_Ga=p,i=7,p=7,C=1,q=2;\x1b\\\x1b8");
    }

    #[test]
    fn delete_placement_preserves_cached_image() {
        let mut buf = Vec::new();
        delete_placement(&mut buf, 9).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(s, "\x1b_Ga=d,d=i,i=9,p=9,q=2;\x1b\\");
    }

    #[test]
    fn delete_all_for_client_sends_d_cap_a() {
        let mut buf = Vec::new();
        delete_all_for_client(&mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(s, "\x1b_Ga=d,d=A,q=2;\x1b\\");
    }
}
