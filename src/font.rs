use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};

use ab_glyph::{Font, FontRef, GlyphId};
use font_kit::family_name::FamilyName;
use font_kit::handle::Handle;
use font_kit::properties::{Properties, Stretch, Style, Weight};
use font_kit::source::SystemSource;

use crate::config::Config;

pub(crate) const FALLBACK_FONT: &[u8] = include_bytes!("../fonts/SourceSerif4-SemiBold.ttf");

// ─── Platform Default Fonts ─────────────────────────────────────────────────

fn preferred_latin_families() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["Avenir", "Avenir Next", "Futura", "Helvetica Neue"]
    }
    #[cfg(target_os = "linux")]
    {
        &["Inter", "Noto Sans", "DejaVu Sans", "Liberation Sans"]
    }
    #[cfg(target_os = "windows")]
    {
        &["Segoe UI", "Arial", "Verdana"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        &[]
    }
}

fn preferred_cjk_families() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &[
            "Noto Serif CJK SC",
            "Source Han Serif SC",
            "Songti SC",
            "STSong",
        ]
    }
    #[cfg(target_os = "linux")]
    {
        &[
            "Noto Serif CJK SC",
            "Source Han Serif SC",
            "Noto Serif",
            "DejaVu Serif",
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &["SimSun", "KaiTi", "Microsoft YaHei"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        &[]
    }
}

#[cfg(target_os = "macos")]
const APPLE_COLOR_EMOJI: &str = "Apple Color Emoji";

fn preferred_emoji_families() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &[APPLE_COLOR_EMOJI, "Apple Symbols", "Symbol"]
    }
    #[cfg(target_os = "linux")]
    {
        &[
            "Noto Color Emoji",
            "Noto Emoji",
            "Emoji One Color",
            "Symbola",
            "DejaVu Sans",
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &["Segoe UI Emoji", "Segoe UI Symbol"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        &[]
    }
}

// ─── CJK Detection ─────────────────────────────────────────────────────────

/// Returns `true` if the character should be rendered with the CJK font.
pub fn is_cjk(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x2E80..=0x9FFF     // CJK Radicals … Unified Ideographs (includes Hiragana, Katakana, CJK Symbols)
        | 0xAC00..=0xD7AF   // Hangul Syllables
        | 0xF900..=0xFAFF   // CJK Compatibility Ideographs
        | 0xFE30..=0xFE4F   // CJK Compatibility Forms
        | 0xFF00..=0xFFEF   // Halfwidth and Fullwidth Forms
        | 0x20000..=0x2FA1F // CJK Extensions B-F, Supplement
    )
}

pub fn is_emoji_like(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x2190..=0x21FF
        | 0x2300..=0x23FF
        | 0x2460..=0x24FF
        | 0x2600..=0x27FF
        | 0x2900..=0x297F
        | 0x2B00..=0x2BFF
        | 0x1F000..=0x1FAFF
    )
}

// ─── Font Set ───────────────────────────────────────────────────────────────

/// Fonts used for image-rendered headings.
pub struct FontSet {
    pub latin: FontRef<'static>,
    pub cjk: FontRef<'static>,
    emoji_family: Option<String>,
    emoji: OnceLock<Option<FontRef<'static>>>,
}

pub struct GlyphFont<'a> {
    pub font: &'a FontRef<'static>,
    pub glyph_id: GlyphId,
}

impl FontSet {
    fn has_renderable_glyph(font: &FontRef<'static>, ch: char) -> Option<GlyphId> {
        let glyph_id = font.glyph_id(ch);
        if glyph_id.0 == 0 {
            return None;
        }
        if font.outline(glyph_id).is_some()
            || font.glyph_raster_image2(glyph_id, u16::MAX).is_some()
        {
            return Some(glyph_id);
        }
        None
    }

    fn try_font<'a>(font: &'a FontRef<'static>, ch: char) -> Option<GlyphFont<'a>> {
        Some(GlyphFont {
            font,
            glyph_id: Self::has_renderable_glyph(font, ch)?,
        })
    }

    fn emoji_font(&self) -> Option<&FontRef<'static>> {
        self.emoji
            .get_or_init(|| {
                resolve_optional_font(
                    new_system_source().as_ref(),
                    &Properties::default(),
                    self.emoji_family.as_deref(),
                    preferred_emoji_families(),
                )
            })
            .as_ref()
    }

    /// A custom face contributes to heading height even in text-only titles.
    pub fn configured_emoji(&self) -> Option<&FontRef<'static>> {
        self.emoji_family.as_ref()?;
        self.emoji_font()
    }

    /// Prefer emoji for symbols and keep it as the last fallback for missing text.
    pub fn for_char(&self, ch: char) -> GlyphFont<'_> {
        let (first, second) = if is_cjk(ch) {
            (&self.cjk, &self.latin)
        } else {
            (&self.latin, &self.cjk)
        };
        let text = || Self::try_font(first, ch).or_else(|| Self::try_font(second, ch));
        let emoji = || Self::try_font(self.emoji_font()?, ch);
        let glyph = if is_emoji_like(ch) {
            emoji().or_else(text)
        } else if ch.is_whitespace() {
            // Spaces have advance width but usually no outline or bitmap.
            text()
        } else {
            text().or_else(emoji)
        };
        glyph.unwrap_or_else(|| GlyphFont {
            font: &self.latin,
            glyph_id: self.latin.glyph_id(ch),
        })
    }
}

// ─── Font Loading ───────────────────────────────────────────────────────────

static FONT_DATA_CACHE: OnceLock<Mutex<HashMap<String, &'static [u8]>>> = OnceLock::new();

fn load_from_handle(handle: &Handle) -> Option<FontRef<'static>> {
    let cache = FONT_DATA_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().ok()?;

    match handle {
        Handle::Path { path, font_index } => {
            let key = path.to_string_lossy().into_owned();
            let data = if let Some(existing) = map.get(&key) {
                *existing
            } else {
                let bytes = fs::read(path).ok()?;
                let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                map.insert(key, leaked);
                leaked
            };
            FontRef::try_from_slice_and_index(data, *font_index).ok()
        }
        Handle::Memory { bytes, font_index } => {
            let key = format!("mem:{}:{}", bytes.as_ptr() as usize, font_index);
            // Keep the original buffer alive for both FontRef and the pointer key.
            let data = map
                .entry(key)
                .or_insert_with(|| Box::leak(Box::new(Arc::clone(bytes))).as_slice());
            FontRef::try_from_slice_and_index(data, *font_index).ok()
        }
    }
}

// font-kit copies the whole collection while matching faces on macOS. Map the
// system emoji collection so only pages needed for the chosen glyphs are read.
#[cfg(target_os = "macos")]
fn apple_color_emoji() -> Option<FontRef<'static>> {
    use resvg::usvg::fontdb;
    use std::sync::LazyLock;

    type FaceData = (Arc<dyn AsRef<[u8]> + Send + Sync>, u32);
    static FACE: LazyLock<Option<FaceData>> = LazyLock::new(|| {
        let mut db = fontdb::Database::new();
        db.load_font_file("/System/Library/Fonts/Apple Color Emoji.ttc")
            .ok()?;
        let id = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(APPLE_COLOR_EMOJI)],
            ..Default::default()
        })?;
        // SAFETY: This specific font is on the read-only macOS system volume.
        unsafe { db.make_shared_face_data(id) }
    });
    let (bytes, index) = FACE.as_ref()?;
    FontRef::try_from_slice_and_index(bytes.as_ref().as_ref(), *index).ok()
}

fn try_load(source: &SystemSource, family: &str, props: &Properties) -> Option<FontRef<'static>> {
    #[cfg(target_os = "macos")]
    if family == APPLE_COLOR_EMOJI {
        if let Some(font) = apple_color_emoji() {
            return Some(font);
        }
    }
    let handle = source
        .select_best_match(&[FamilyName::Title(family.to_string())], props)
        .ok()?;
    load_from_handle(&handle)
}

/// Try explicit Black and Heavy family names first because macOS can register
/// them separately from the regular family.
fn try_font(source: &SystemSource, family: &str, props: &Properties) -> Option<FontRef<'static>> {
    if props.weight == Weight::BLACK {
        let normal_props = Properties {
            weight: Weight::NORMAL,
            ..*props
        };
        for suffix in ["Black", "Heavy"] {
            let variant = format!("{family} {suffix}");
            if let Some(font) = try_load(source, &variant, &normal_props) {
                return Some(font);
            }
        }
    }

    // Fall back to standard weight matching
    try_load(source, family, props)
}

fn resolve_font(
    source: Option<&SystemSource>,
    props: &Properties,
    user_choice: Option<&str>,
    platform_defaults: &[&str],
) -> Option<FontRef<'static>> {
    if let Some(source) = source {
        if let Some(family) = user_choice {
            if let Some(font) = try_font(source, family, props) {
                return Some(font);
            }
        }
        for family in platform_defaults {
            if let Some(font) = try_font(source, family, props) {
                return Some(font);
            }
        }
    }
    // No system source (e.g. fontconfig unavailable on a bare server), or no
    // family matched — fall back to the bundled font.
    FontRef::try_from_slice(FALLBACK_FONT).ok()
}

fn resolve_optional_font(
    source: Option<&SystemSource>,
    props: &Properties,
    user_choice: Option<&str>,
    platform_defaults: &[&str],
) -> Option<FontRef<'static>> {
    let source = source?;
    if let Some(family) = user_choice {
        if let Some(font) = try_font(source, family, props) {
            return Some(font);
        }
    }
    for family in platform_defaults {
        if let Some(font) = try_font(source, family, props) {
            return Some(font);
        }
    }
    None
}

static HEADING_FONTS: OnceLock<Option<FontSet>> = OnceLock::new();

/// Resolve the shared heading fonts once using the startup configuration.
pub fn get_fonts(config: &Config) -> Option<&'static FontSet> {
    HEADING_FONTS
        .get_or_init(|| resolve_font_set(config))
        .as_ref()
}

/// Build the system font source, returning `None` when it can't be used.
///
/// On Linux, fontconfig is loaded lazily via dlopen (see `Cargo.toml`). If
/// `libfontconfig` isn't installed at runtime, calling into font-kit would
/// panic deep inside the FFI layer, so we probe for the shared library first
/// and degrade to the bundled font instead of crashing.
fn new_system_source() -> Option<SystemSource> {
    #[cfg(target_os = "linux")]
    if !fontconfig_available() {
        return None;
    }
    Some(SystemSource::new())
}

#[cfg(target_os = "linux")]
fn fontconfig_available() -> bool {
    for name in [c"libfontconfig.so.1", c"libfontconfig.so"] {
        // SAFETY: `name` is a valid NUL-terminated C string; we release the
        // handle immediately. This only checks that the library can be loaded.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY) };
        if !handle.is_null() {
            unsafe { libc::dlclose(handle) };
            return true;
        }
    }
    false
}

fn resolve_font_set(config: &Config) -> Option<FontSet> {
    let source = new_system_source();
    let props = Properties {
        style: Style::Normal,
        weight: Weight::BLACK,
        stretch: Stretch::NORMAL,
    };

    let latin = resolve_font(
        source.as_ref(),
        &props,
        config.font.heading.latin.as_deref(),
        preferred_latin_families(),
    )?;

    let cjk = resolve_font(
        source.as_ref(),
        &props,
        config.font.heading.cjk.as_deref(),
        preferred_cjk_families(),
    )?;

    // Naming the platform default explicitly should keep the same lazy path.
    let emoji_family = config
        .font
        .heading
        .emoji
        .as_deref()
        .filter(|name| Some(name) != preferred_emoji_families().first());
    Some(FontSet {
        latin,
        cjk,
        emoji_family: emoji_family.map(str::to_owned),
        emoji: OnceLock::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fallback_font_is_a_valid_font() {
        // Regression guard: the bundled fallback is the only font available when
        // no system font resolves (e.g. a Linux server with no fontconfig). That
        // path never runs on a dev machine, so a corrupt asset stays invisible —
        // which is exactly how a non-font HTML file shipped as the fallback from
        // v0.1.0 until it surfaced. Parsing it here keeps that from regressing.
        let font = FontRef::try_from_slice(FALLBACK_FONT)
            .expect("bundled fallback font must parse as a valid font");
        let glyph_id = font.glyph_id('A');
        assert_ne!(glyph_id.0, 0, "fallback font should map basic Latin 'A'");
        assert!(
            font.outline(glyph_id).is_some(),
            "fallback font should provide a renderable outline for 'A'"
        );
    }

    #[test]
    fn memory_handle_shares_the_font_buffer() {
        let bytes = Arc::new(FALLBACK_FONT.to_vec());
        let handle = Handle::from_memory(Arc::clone(&bytes), 0);
        let font = load_from_handle(&handle).unwrap();
        assert_eq!(font.font_data().as_ptr(), bytes.as_ptr());
    }

    #[test]
    fn plain_heading_with_spaces_keeps_emoji_unloaded() {
        let fonts = resolve_font_set(&Config::default()).unwrap();
        assert!(fonts.configured_emoji().is_none());
        for ch in "Quick Start".chars() {
            fonts.for_char(ch);
        }
        assert!(fonts.emoji.get().is_none());
    }

    #[test]
    fn emoji_font_prefers_renderable_emoji_glyph() {
        let config = Config::default();
        let fonts = get_fonts(&config).expect("fonts should resolve");
        let glyph = fonts.for_char('😀');
        let raster = glyph.font.glyph_raster_image2(glyph.glyph_id, u16::MAX);

        assert!(
            glyph.font.outline(glyph.glyph_id).is_some() || raster.is_some(),
            "selected font should be able to render 😀"
        );

        if let Some(emoji_font) = fonts.emoji.get().expect("emoji lookup should have run") {
            assert!(
                std::ptr::eq(glyph.font, emoji_font),
                "emoji-like code points should prefer the emoji font when available"
            );
        }
    }
}
