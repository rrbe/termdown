use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::ImageScale;
use image::ImageFormat;

/// Each occurrence has its own layout and shares the underlying PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentImage {
    pub png: Arc<[u8]>,
    pub px_width: u32,
    pub px_height: u32,
}

/// Scoped to a single document build so a reload sees changed files.
pub struct LocalImages<'a> {
    base: &'a Path,
    decoded: HashMap<PathBuf, DocumentImage>,
}

impl<'a> LocalImages<'a> {
    pub fn new(base: &'a Path) -> Self {
        Self {
            base,
            decoded: HashMap::new(),
        }
    }

    pub fn load(&mut self, url: &str) -> Option<DocumentImage> {
        let path = percent_encoding::percent_decode_str(url.split(['?', '#']).next()?)
            .decode_utf8()
            .ok()?;
        if path.contains("://") || path.starts_with("//") || path.starts_with(r"\\") {
            return None;
        }
        let path = self.base.join(path.as_ref());

        if let Some(image) = self.decoded.get(&path) {
            return Some(image.clone());
        }
        let image = DocumentImage::decode(&path)?;
        self.decoded.insert(path, image.clone());
        Some(image)
    }
}

impl DocumentImage {
    /// Animated formats use their first frame.
    fn decode(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > 32 * 1024 * 1024 {
            return None;
        }

        // Bound both the decode and the preview retained in document history.
        let mut reader = image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let mut image = reader.decode().ok()?;
        const MAX_SIDE: u32 = 2048;
        if image.width().max(image.height()) > MAX_SIDE {
            image = image.thumbnail(MAX_SIDE, MAX_SIDE);
        }
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
            .ok()?;
        Some(Self {
            png: png.into(),
            px_width: image.width(),
            px_height: image.height(),
        })
    }

    pub(super) fn height_at_width(&self, width: u32) -> u32 {
        if self.px_width <= width {
            return self.px_height;
        }
        let ratio = f64::from(width) / f64::from(self.px_width);
        ((f64::from(self.px_height) * ratio).round() as u32).max(1)
    }

    pub fn png_for(
        &self,
        scale: Option<ImageScale>,
    ) -> image::ImageResult<std::borrow::Cow<'_, [u8]>> {
        let Some(ImageScale::Pixels(width, height)) = scale else {
            return Ok(std::borrow::Cow::Borrowed(&self.png));
        };
        let image = image::load_from_memory_with_format(&self.png, ImageFormat::Png)?.resize_exact(
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)?;
        Ok(std::borrow::Cow::Owned(png))
    }
}
