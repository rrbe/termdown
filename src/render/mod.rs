//! Pixel resources, their on-screen geometry and the Kitty wire protocol.
mod geometry;
mod heading;
mod image;
pub mod kitty;

pub use geometry::{CellMetrics, CellPixels, CellSize, ImageFit, ImageScale, SourceRows};
pub use heading::render_heading;
pub use image::{DocumentImage, LocalImages};
