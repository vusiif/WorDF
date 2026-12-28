// Based on the Lanczos3 sampling in image-rs 0.25.10 (Apache-2.0),
// src/imageops/sample.rs. WorDF reuses one intermediate row for both passes.

use std::ops::Range;

use image::{DynamicImage, GenericImageView, ImageBuffer, Pixel, Primitive, imageops::FilterType};

pub(super) fn resize_lanczos3(image: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    if width == 0 || height == 0 || width >= image.width() || height >= image.height() {
        return image.resize_exact(width, height, FilterType::Lanczos3);
    }

    use DynamicImage::*;
    match image {
        ImageLuma8(src) => ImageLuma8(downscale::<_, 1>(src, width, height)),
        ImageLumaA8(src) => ImageLumaA8(downscale::<_, 2>(src, width, height)),
        ImageRgb8(src) => ImageRgb8(downscale::<_, 3>(src, width, height)),
        ImageRgba8(src) => ImageRgba8(downscale::<_, 4>(src, width, height)),
        ImageLuma16(src) => ImageLuma16(downscale::<_, 1>(src, width, height)),
        ImageLumaA16(src) => ImageLumaA16(downscale::<_, 2>(src, width, height)),
        ImageRgb16(src) => ImageRgb16(downscale::<_, 3>(src, width, height)),
        ImageRgba16(src) => ImageRgba16(downscale::<_, 4>(src, width, height)),
        _ => image.resize_exact(width, height, FilterType::Lanczos3),
    }
}

fn downscale<P: Pixel, const CHANNELS: usize>(
    source: &ImageBuffer<P, Vec<P::Subpixel>>,
    width: u32,
    height: u32,
) -> ImageBuffer<P, Vec<P::Subpixel>>
where
    P::Subpixel: IntegerSample,
{
    let source_width = source.width() as usize;
    let (source_pixels, _) = source.as_raw().as_chunks::<CHANNELS>();
    let horizontal = Axis::new(source.width(), width);
    let vertical = Axis::new(source.height(), height);
    let mut column_weights = Vec::new();
    let columns: Vec<_> = (0..width)
        .map(|x| horizontal.append_weights(x, &mut column_weights))
        .collect();
    let mut row_weights = Vec::new();
    let mut intermediate = vec![[0.0; CHANNELS]; source_width];
    let mut output = source.buffer_with_dimensions(width, height);
    let (output_pixels, _) = output.as_chunks_mut::<CHANNELS>();

    for (y, output_row) in output_pixels.chunks_exact_mut(width as usize).enumerate() {
        row_weights.clear();
        let span = vertical.append_weights(y as u32, &mut row_weights);
        let source_rows = source_pixels[span.first * source_width..].chunks_exact(source_width);
        intermediate.fill([0.0; CHANNELS]);
        // Accumulate each channel in source-tap order, keeping both passes in f32.
        for (weight, source_row) in row_weights.iter().copied().zip(source_rows) {
            for (value, pixel) in intermediate.iter_mut().zip(source_row) {
                for channel in 0..CHANNELS {
                    value[channel] += pixel[channel].into() * weight;
                }
            }
        }

        for (pixel, column) in output_row.iter_mut().zip(&columns) {
            let taps = &column_weights[column.weights.clone()];
            let mut value = [0.0; CHANNELS];
            for (weight, sample) in taps.iter().copied().zip(&intermediate[column.first..]) {
                for channel in 0..CHANNELS {
                    value[channel] += sample[channel] * weight;
                }
            }
            for channel in 0..CHANNELS {
                pixel[channel] = P::Subpixel::from_filtered(value[channel]);
            }
        }
    }

    output
}

struct Axis {
    source: i64,
    ratio: f32,
    support: f32,
}

struct Span {
    first: usize,
    weights: Range<usize>,
}

impl Axis {
    fn new(source: u32, target: u32) -> Self {
        let ratio = source as f32 / target as f32;
        Self {
            source: source.into(),
            ratio,
            support: 3.0 * ratio,
        }
    }

    fn append_weights(&self, position: u32, weights: &mut Vec<f32>) -> Span {
        let center = (position as f32 + 0.5) * self.ratio;
        let first = ((center - self.support).floor() as i64).clamp(0, self.source - 1);
        let end = ((center + self.support).ceil() as i64).clamp(first + 1, self.source);
        let origin = center - 0.5;
        let start = weights.len();
        let mut sum = 0.0;
        for tap in first..end {
            let x = (tap as f32 - origin) / self.ratio;
            let weight = if x.abs() < 3.0 {
                sinc(x) * sinc(x / 3.0)
            } else {
                0.0
            };
            weights.push(weight);
            sum += weight;
        }
        for weight in &mut weights[start..] {
            *weight /= sum;
        }
        Span {
            first: first as usize,
            weights: start..weights.len(),
        }
    }
}

fn sinc(x: f32) -> f32 {
    if x == 0.0 {
        1.0
    } else {
        let angle = x * std::f32::consts::PI;
        angle.sin() / angle
    }
}

trait IntegerSample: Primitive + Into<f32> {
    fn from_filtered(value: f32) -> Self;
}

impl IntegerSample for u8 {
    fn from_filtered(value: f32) -> Self {
        value.clamp(0.0, f32::from(Self::MAX)).round() as Self
    }
}

impl IntegerSample for u16 {
    fn from_filtered(value: f32) -> Self {
        value.clamp(0.0, f32::from(Self::MAX)).round() as Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Luma, LumaA, Rgb, Rgba, metadata::Cicp};

    #[test]
    fn matches_image_lanczos3_for_integer_channels() {
        let sample = |x, y, c| ((x * 251 + y * 1747 + x * y * 313 + c * 1217) % 65536) as u16;
        let eight = |x, y, c| (sample(x, y, c) % 256) as u8;
        let images: [DynamicImage; 8] = [
            ImageBuffer::from_fn(37, 23, |x, y| Luma([eight(x, y, 0)])).into(),
            ImageBuffer::from_fn(37, 23, |x, y| LumaA([eight(x, y, 0), eight(x, y, 1)])).into(),
            ImageBuffer::from_fn(37, 23, |x, y| {
                Rgb(std::array::from_fn(|c| eight(x, y, c as u32)))
            })
            .into(),
            ImageBuffer::from_fn(37, 23, |x, y| {
                Rgba(std::array::from_fn(|c| eight(x, y, c as u32)))
            })
            .into(),
            ImageBuffer::from_fn(37, 23, |x, y| Luma([sample(x, y, 0)])).into(),
            ImageBuffer::from_fn(37, 23, |x, y| LumaA([sample(x, y, 0), sample(x, y, 1)])).into(),
            ImageBuffer::from_fn(37, 23, |x, y| {
                Rgb(std::array::from_fn(|c| sample(x, y, c as u32)))
            })
            .into(),
            ImageBuffer::from_fn(37, 23, |x, y| {
                Rgba(std::array::from_fn(|c| sample(x, y, c as u32)))
            })
            .into(),
        ];
        for mut image in images {
            image.set_color_space(Cicp::DISPLAY_P3).unwrap();
            for (width, height) in [(36, 22), (18, 11), (29, 5), (4, 4), (1, 1), (37, 19)] {
                let expected = image.resize_exact(width, height, FilterType::Lanczos3);
                let actual = resize_lanczos3(&image, width, height);
                assert_eq!(actual.color(), expected.color());
                assert_eq!(actual.color_space(), expected.color_space());
                assert_eq!(
                    actual.as_bytes(),
                    expected.as_bytes(),
                    "{:?} at {width}x{height}",
                    image.color(),
                );
            }
        }
    }
}
