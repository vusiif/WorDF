use image::{DynamicImage, RgbImage};

/// Prepare PDF RGB samples and an optional soft mask from decoded pixels.
pub(super) fn prepare_pixels(decoded: DynamicImage) -> (RgbImage, Option<Vec<u8>>) {
    if let DynamicImage::ImageRgb8(rgb) = decoded {
        return (rgb, None);
    }

    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    let pixel_count = width as usize * height as usize;
    let mut samples = rgba.into_raw();
    samples.truncate(pixel_count * 4);
    let alphas = samples.iter().skip(3).step_by(4).copied();
    let alpha = alphas
        .clone()
        .any(|sample| sample != 255)
        .then(|| alphas.collect());

    // The destination never overtakes the unread RGBA samples.
    for pixel in 0..pixel_count {
        let source = pixel * 4;
        let dest = pixel * 3;
        samples[dest] = samples[source];
        samples[dest + 1] = samples[source + 1];
        samples[dest + 2] = samples[source + 2];
    }
    samples.truncate(pixel_count * 3);
    let rgb = RgbImage::from_raw(width, height, samples).expect("RGB data size matches dimensions");
    (rgb, alpha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Luma, LumaA, Rgb, Rgba};

    #[test]
    fn rgb_and_rgba_reuse_the_decoded_allocation() {
        let rgb = RgbImage::from_raw(2, 1, vec![1, 2, 3, 4, 5, 6]).unwrap();
        let original = rgb.as_raw().as_ptr();
        let (rgb, alpha) = prepare_pixels(rgb.into());
        assert_eq!(rgb.as_raw().as_ptr(), original);
        assert_eq!(rgb.as_raw(), &[1, 2, 3, 4, 5, 6]);
        assert_eq!(alpha, None);

        let rgba =
            image::RgbaImage::from_raw(3, 1, vec![1, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 128]).unwrap();
        let original = rgba.as_raw().as_ptr();
        let (rgb, alpha) = prepare_pixels(rgba.into());
        assert_eq!(rgb.as_raw().as_ptr(), original);
        assert_eq!(rgb.as_raw(), &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(alpha.as_deref(), Some(&[255, 0, 128][..]));
    }

    #[test]
    fn converted_pixels_match_the_previous_rgba_split() {
        let pictures: [DynamicImage; 7] = [
            ImageBuffer::from_pixel(2, 1, Luma([34_u8])).into(),
            ImageBuffer::from_pixel(2, 1, LumaA([196_u8, 217])).into(),
            ImageBuffer::from_pixel(2, 1, Luma([53106_u16])).into(),
            ImageBuffer::from_pixel(2, 1, LumaA([10577_u16, 4115])).into(),
            ImageBuffer::from_pixel(2, 1, Rgb([1024_u16, 4115, 53319])).into(),
            ImageBuffer::from_pixel(2, 1, Rgba([63354_u16, 42, 48888, 1543])).into(),
            ImageBuffer::from_pixel(2, 1, Rgba([3_u8, 127, 254, 255])).into(),
        ];
        for picture in pictures {
            let rgba = picture.to_rgba8();
            let expected_rgb: Vec<_> = rgba.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
            let expected_alpha: Vec<_> = rgba.pixels().map(|p| p[3]).collect();
            let expected_alpha = expected_alpha
                .iter()
                .any(|&a| a != 255)
                .then_some(expected_alpha);
            let (rgb, alpha) = prepare_pixels(picture);
            assert_eq!(rgb.dimensions(), rgba.dimensions());
            assert_eq!(rgb.into_raw(), expected_rgb);
            assert_eq!(alpha, expected_alpha);
        }
    }
}
