use std::io::{self, Write};

use image::{ImageResult, RgbImage, codecs::jpeg::JpegEncoder};

// Word's online export writes JPEGs at quality 75. At 85 our re-encoded
// images outgrew Word's in the reference documents.
const JPEG_QUALITY: u8 = 75;

fn encode(rgb: &RgbImage, output: impl Write) -> ImageResult<()> {
    JpegEncoder::new_with_quality(output, JPEG_QUALITY).encode_image(rgb)
}

pub(super) fn encode_jpeg(rgb: &RgbImage) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    match encode(rgb, &mut bytes) {
        Ok(()) => Some(bytes),
        Err(error) => {
            log::warn!("JPEG encode failed: {error}");
            None
        }
    }
}

/// Return a JPEG only if it is strictly smaller than the competing stream.
pub(super) fn encode_smaller_jpeg(rgb: &RgbImage, competing_size: usize) -> Option<Vec<u8>> {
    let mut candidate = JpegCandidate {
        bytes: Vec::new(),
        competing_size,
        reached_limit: false,
    };
    match encode(rgb, &mut candidate) {
        Ok(()) => Some(candidate.bytes),
        Err(_) if candidate.reached_limit => None,
        Err(error) => {
            log::warn!("JPEG encode failed: {error}");
            None
        }
    }
}

struct JpegCandidate {
    bytes: Vec<u8>,
    competing_size: usize,
    reached_limit: bool,
}

impl Write for JpegCandidate {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.write_all(input)?;
        Ok(input.len())
    }

    fn write_all(&mut self, input: &[u8]) -> io::Result<()> {
        if !input.is_empty() && input.len() >= self.competing_size - self.bytes.len() {
            self.reached_limit = true;
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(input);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn bounded_jpeg_preserves_winners_and_rejects_ties_and_larger_outputs() {
        let rgb = RgbImage::from_fn(23, 17, |x, y| {
            Rgb([(x * 9) as u8, (y * 13) as u8, (x * y) as u8])
        });
        let original = encode_jpeg(&rgb).unwrap();
        assert_eq!(
            encode_smaller_jpeg(&rgb, original.len() + 1).as_deref(),
            Some(original.as_slice())
        );
        assert!(encode_smaller_jpeg(&rgb, original.len()).is_none());
        assert!(encode_smaller_jpeg(&rgb, original.len() - 1).is_none());
        assert!(encode_smaller_jpeg(&rgb, 1).is_none());
    }
}
