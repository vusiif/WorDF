use std::io::Cursor;

use image::{DynamicImage, ImageFormat, ImageReader, ImageResult, Limits};

// Match WorDF's DOCX limits for images decoded inside the renderer.
pub(crate) const MAX_RASTER_DIMENSION: u32 = 8192;
pub(crate) const MAX_RASTER_PIXELS: u64 = MAX_RASTER_DIMENSION as u64 * MAX_RASTER_DIMENSION as u64;

pub(crate) fn valid_raster_size(width: u32, height: u32) -> bool {
    (1..=MAX_RASTER_DIMENSION).contains(&width) && (1..=MAX_RASTER_DIMENSION).contains(&height)
}

pub(crate) fn decode_raster(data: &[u8], format: ImageFormat) -> ImageResult<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_RASTER_DIMENSION);
    limits.max_image_height = Some(MAX_RASTER_DIMENSION);
    reader.limits(limits);
    reader.decode()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_size_checks_each_axis() {
        assert!(valid_raster_size(
            MAX_RASTER_DIMENSION,
            MAX_RASTER_DIMENSION
        ));
        assert!(!valid_raster_size(0, 1));
        assert!(!valid_raster_size(MAX_RASTER_DIMENSION + 1, 1));
        assert!(!valid_raster_size(1, MAX_RASTER_DIMENSION + 1));
    }
}
