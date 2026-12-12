//! Size and crop an image in terminal cells and source pixels.
use super::DocumentImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageScale {
    Columns(u16),
    Rows(u16),
    /// Resize the PNG before transmission, then place it at its native size.
    Pixels(u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceRows {
    pub y: u32,
    pub height: u32,
}

pub struct ImageFit {
    /// Offset within the first cell, in display pixels.
    pub offset_y: u32,
    pub source_pixels_per_row: f64,
    pub rows: u16,
    pub scale: Option<ImageScale>,
}

impl ImageFit {
    pub fn visible_slice(
        &self,
        height: u32,
        first: u16,
        count: u16,
    ) -> (Option<ImageScale>, Option<SourceRows>) {
        if count == self.rows {
            return (self.scale, None);
        }
        // The first row holds fewer source pixels when the heading starts lower.
        let boundary = |row| {
            ((f64::from(row) * self.source_pixels_per_row) as u32).saturating_sub(self.offset_y)
        };
        let y = boundary(first);
        let end = if first + count == self.rows {
            match self.scale {
                Some(ImageScale::Pixels(_, resized)) => resized,
                _ => height,
            }
        } else {
            boundary(first + count)
        };
        let crop = SourceRows { y, height: end - y };
        let scale = match self.scale {
            Some(ImageScale::Rows(_)) => Some(ImageScale::Rows(count)),
            other => other,
        };
        (scale, Some(crop))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPixels {
    pub width: u32,
    pub height: u32,
}

impl Default for CellPixels {
    fn default() -> Self {
        Self {
            width: 8,
            height: 16,
        }
    }
}

/// Body images keep the PTY dimensions. Headings can use a more precise
/// character cell when the window size includes partial rows or columns.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CellMetrics {
    pub heading: Option<CellPixels>,
    pub body: Option<CellPixels>,
    pub iterm2: bool,
}

impl CellMetrics {
    /// Decide how many rows to reserve and which axis, if any, limits the image.
    pub fn body_fit(self, width: u32, height: u32, area: CellSize) -> ImageFit {
        let cell = self.body.unwrap_or_default();
        let natural_cols = f64::from(width) / f64::from(cell.width);
        let natural_rows = f64::from(height) / f64::from(cell.height);
        let cols = area.cols.max(1);
        let rows = area.rows.max(1);
        let horizontal_scale = f64::from(cols) / natural_cols;
        let vertical_scale = f64::from(rows) / natural_rows;
        // Some terminals stretch to the exact cell rectangle when both axes
        // are given. Send only the limiting axis to preserve the aspect ratio.
        let (factor, scale) = if horizontal_scale < 1.0 && horizontal_scale <= vertical_scale {
            (horizontal_scale, Some(ImageScale::Columns(cols)))
        } else if vertical_scale < 1.0 {
            (vertical_scale, Some(ImageScale::Rows(rows)))
        } else {
            (1.0, None)
        };
        // iTerm2 drops placements that specify only rows or only columns.
        // Resize before transmission and crop in the resized PNG's coordinates.
        if self.iterm2 && scale.is_some() {
            let width = ((f64::from(width) * factor).round() as u32).max(1);
            let height = ((f64::from(height) * factor).round() as u32).max(1);
            return ImageFit {
                offset_y: 0,
                source_pixels_per_row: f64::from(cell.height),
                rows: height.div_ceil(cell.height) as u16,
                scale: Some(ImageScale::Pixels(width, height)),
            };
        }
        ImageFit {
            offset_y: 0,
            source_pixels_per_row: f64::from(cell.height) / factor,
            rows: ((natural_rows * factor).ceil() as u16).clamp(1, rows),
            scale,
        }
    }
}

impl CellPixels {
    pub fn width_for(self, cols: u16) -> u32 {
        self.width * u32::from(cols.max(1))
    }

    pub fn heading_fit(self, image: &DocumentImage, cols: u16, before_paragraph: bool) -> ImageFit {
        let width = self.width_for(cols);
        let height = image.height_at_width(width);
        let gap = if before_paragraph {
            self.height.div_ceil(2)
        } else {
            0
        };
        let rows = (height + gap).div_ceil(self.height);
        ImageFit {
            rows: rows as u16,
            offset_y: if before_paragraph {
                rows * self.height - height - gap
            } else {
                0
            },
            source_pixels_per_row: f64::from(self.height),
            scale: (image.px_width > width).then_some(ImageScale::Pixels(width, height)),
        }
    }
}
