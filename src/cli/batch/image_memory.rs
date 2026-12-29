//! Estimates PNG working buffers from source dimensions and OOXML display extents.
//! License: GPL-3.0-or-later

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::NsReader;

const DRAWING_NS: &[u8] = b"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const ART_NS: &[u8] = b"http://schemas.openxmlformats.org/drawingml/2006/main";
const PICTURE_NS: &[u8] = b"http://schemas.openxmlformats.org/drawingml/2006/picture";
const WORD_NS: &[u8] = b"http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const RENDER_DPI: u64 = 192;
const EMU_PER_INCH: u64 = 914_400;

#[derive(Clone, Copy)]
pub(super) struct Png {
    width: u64,
    height: u64,
    depth: u8,
    row_decode_bytes_per_pixel: Option<u64>,
    opaque_rgb8: bool,
}

impl Png {
    pub(super) fn from_header(width: u64, height: u64, prefix: &[u8]) -> Option<Self> {
        let pixel_format = prefix.get(24..29);
        let row_decode_bytes_per_pixel = match pixel_format {
            Some([8, 2 | 6, 0, 0, 0]) => Some(4),
            Some([16, 2, 0, 0, 0]) if opaque_before_image_data(prefix) => Some(6),
            _ => None,
        };
        Some(Self {
            width,
            height,
            depth: *prefix.get(24)?,
            row_decode_bytes_per_pixel,
            opaque_rgb8: matches!(pixel_format, Some([8, 2, 0, 0, 0]))
                && opaque_before_image_data(prefix),
        })
    }
}

fn opaque_before_image_data(prefix: &[u8]) -> bool {
    // An RGB PNG with tRNS can decode to four channels. Check the bounded
    // prefix up to the first IDAT before claiming it is opaque.
    let Some(mut chunks) = prefix.get(33..) else {
        return false;
    };
    while let Some(header) = chunks.get(..8) {
        match &header[4..8] {
            b"IDAT" => return true,
            b"tRNS" | b"IEND" | b"acTL" => return false,
            _ => {}
        }
        let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let Some(next) = length.checked_add(12).and_then(|end| chunks.get(end..)) else {
            return false;
        };
        chunks = next;
    }
    false
}

pub(super) struct DrawingExtents {
    width: u64,
    height: u64,
    min_width: u64,
    min_height: u64,
    inline_count: usize,
    extent_count: usize,
    allow_shared_scratch: bool,
    direct_inline_extents: usize,
    inline_pictures: usize,
    blips: usize,
    plain_inline: bool,
}

fn pixels_at_render_dpi(element: &BytesStart<'_>, name: &[u8]) -> Option<u64> {
    let attribute = element.try_get_attribute(name).ok()??;
    let emu: u32 = std::str::from_utf8(&attribute.value).ok()?.parse().ok()?;
    (emu > 0).then_some((u64::from(emu) * RENDER_DPI).div_ceil(EMU_PER_INCH))
}

impl DrawingExtents {
    pub(super) fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            min_width: u64::MAX,
            min_height: u64::MAX,
            inline_count: 0,
            extent_count: 0,
            allow_shared_scratch: true,
            direct_inline_extents: 0,
            inline_pictures: 0,
            blips: 0,
            plain_inline: true,
        }
    }

    pub(super) fn observe_xml(&mut self, xml: &[u8], complete: bool) {
        self.allow_shared_scratch &= complete;
        let mut reader = NsReader::from_reader(xml);
        let mut depth = 0usize;
        let mut inline_depth = None;
        loop {
            let (namespace, event) = match reader.read_resolved_event() {
                Ok(event) => event,
                Err(_) => {
                    self.allow_shared_scratch = false;
                    return;
                }
            };
            let (element, opens) = match event {
                Event::Start(element) => (element, true),
                Event::Empty(element) => (element, false),
                Event::End(_) => {
                    if inline_depth == Some(depth) {
                        inline_depth = None;
                    }
                    let Some(parent) = depth.checked_sub(1) else {
                        self.allow_shared_scratch = false;
                        return;
                    };
                    depth = parent;
                    continue;
                }
                Event::Eof => {
                    self.allow_shared_scratch &= depth == 0;
                    return;
                }
                _ => continue,
            };
            let parent_depth = depth;
            depth += usize::from(opens);
            let ResolveResult::Bound(Namespace(uri)) = namespace else {
                continue;
            };
            match (uri, element.local_name().as_ref()) {
                (DRAWING_NS, b"inline") => {
                    self.inline_count += 1;
                    if opens {
                        inline_depth = Some(depth);
                    }
                }
                (DRAWING_NS, b"extent") => {
                    self.direct_inline_extents += usize::from(inline_depth == Some(parent_depth));
                    if let (Some(width), Some(height)) = (
                        pixels_at_render_dpi(&element, b"cx"),
                        pixels_at_render_dpi(&element, b"cy"),
                    ) {
                        self.width = self.width.max(width);
                        self.height = self.height.max(height);
                        self.min_width = self.min_width.min(width);
                        self.min_height = self.min_height.min(height);
                        self.extent_count += 1;
                    } else {
                        self.allow_shared_scratch = false;
                    }
                }
                (DRAWING_NS, b"anchor") | (WORD_NS, b"pict" | b"object") => {
                    self.allow_shared_scratch = false;
                }
                (PICTURE_NS, b"pic") if inline_depth.is_some() => self.inline_pictures += 1,
                (ART_NS, b"blip") => self.blips += 1,
                (ART_NS, b"srcRect" | b"effectLst" | b"effectDag") => self.plain_inline = false,
                (ART_NS, b"graphicData") if inline_depth.is_some() => {
                    self.plain_inline &= element
                        .try_get_attribute("uri")
                        .ok()
                        .flatten()
                        .is_some_and(|uri| uri.value.as_ref() == PICTURE_NS);
                }
                _ => {}
            }
        }
    }

    pub(super) fn png_bytes(&self, images: &[Png], other_image_bytes: u64) -> u64 {
        if other_image_bytes == 0 {
            let calibrated = match images {
                [png] => self.row_scaled_png_bytes(png),
                _ => self.unscaled_rgb_png_bytes(images),
            };
            if let Some(bytes) = calibrated {
                return bytes;
            }
        }

        // Only share resize scratch when all pictures are accounted for as small inline PNGs.
        let share_scratch = other_image_bytes == 0
            && images.len() > 1
            && self.all_plain_inline_pictures(images.len())
            && images.iter().all(|png| {
                png.depth == 8 && self.width <= png.width / 2 && self.height <= png.height / 2
            });

        let mut retained = 0;
        let mut scratch_peak = 0;
        for png in images {
            let pixels = png.width * png.height;
            let deep = png.depth > 8;
            let baseline = pixels * if deep { 12 } else { 8 };
            if !self.plain_inline {
                // Crops can keep the source at full resolution. Effects can
                // also retain an alpha plane or decode the source a second time.
                retained += pixels * if deep { 20 } else { 16 };
                continue;
            }
            if self.width < 4
                || self.height < 4
                || self.width >= png.width
                || self.height >= png.height
            {
                retained += baseline;
                continue;
            }

            let output_bytes = self.width * self.height * 8;
            // Retain the calibrated full-intermediate allowance for other layouts.
            let resize_bytes = 16 * png.width * self.height;
            let decode_bytes = pixels * if deep { 8 } else { 4 };
            if share_scratch {
                scratch_peak = scratch_peak.max(decode_bytes + resize_bytes);
                retained += output_bytes;
            } else {
                retained += baseline.max(decode_bytes + resize_bytes + output_bytes);
            }
        }
        other_image_bytes + retained + scratch_peak
    }

    fn all_plain_inline_pictures(&self, count: usize) -> bool {
        count > 0
            && self.allow_shared_scratch
            && self.plain_inline
            && self.inline_count == count
            && self.extent_count == count
            && self.direct_inline_extents == count
            && self.inline_pictures == count
            && self.blips == count
    }

    fn unscaled_rgb_png_bytes(&self, images: &[Png]) -> Option<u64> {
        if !self.all_plain_inline_pictures(images.len()) {
            return None;
        }
        let mut total = 0;
        let mut largest = 0;
        for png in images {
            // Without matching relationships, the smallest display extent must
            // safely contain every source. Leave a pixel of rounding margin.
            if !png.opaque_rgb8 || self.min_width <= png.width || self.min_height <= png.height {
                return None;
            }
            let pixels = png.width * png.height;
            total += pixels;
            largest = largest.max(pixels);
        }
        // Pixel preparation and encoding finish for each image before the
        // next one starts. An inline drawing can reuse the largest image, so
        // use that size for every drawing, capped by the aggregate estimate.
        // Keep enough for the largest active image's decoded and encoded
        // buffers plus streams retained from the other images.
        Some(
            (4 * largest * (images.len() as u64 + 1))
                .min(8 * total)
                .max(9 * largest + 4 * (total - largest)),
        )
    }

    fn row_scaled_png_bytes(&self, png: &Png) -> Option<u64> {
        let decode = png.row_decode_bytes_per_pixel?;
        // Use the smaller estimate only for a single fully inspected picture
        // whose inline extent guarantees downscaling in both dimensions.
        if !self.all_plain_inline_pictures(1)
            || !(5..=png.width / 2).contains(&self.width)
            || !(5..=png.height / 2).contains(&self.height)
        {
            return None;
        }

        let source_pixels = png.width * png.height;
        // Row data, sampling weights, their allocation slack and decoder lines.
        let scratch = 128 * (png.width + png.height);
        // Retained resized pixels, RGBA conversion, RGB/alpha split, and
        // transient encoded buffers before the selected stream goes into the PDF.
        let output = 24 * self.width * self.height;
        // The fallback decoder can allocate a four-channel source buffer
        // before declining a failed 16-bit image.
        let fallback_decode = source_pixels * if png.depth == 16 { 8 } else { 4 };
        Some((source_pixels * decode + output).max(fallback_decode) + scratch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_rgb_cost_requires_a_verified_opaque_prefix() {
        let mut header = vec![0; 33];
        header[24..29].copy_from_slice(&[16, 2, 0, 0, 0]);
        let mut opaque = header.clone();
        opaque.extend(b"\0\0\0\0sRGB\0\0\0\0\0\0\0\0IDAT");
        let mut transparent = header.clone();
        transparent.extend(b"\0\0\0\0tRNS\0\0\0\0\0\0\0\0IDAT");
        for (prefix, bytes) in [
            (header.as_slice(), None),
            (opaque.as_slice(), Some(6)),
            (transparent.as_slice(), None),
        ] {
            let png = Png::from_header(3600, 2600, prefix).unwrap();
            assert_eq!(png.row_decode_bytes_per_pixel, bytes);
        }
        opaque[24] = 8;
        transparent[24] = 8;
        assert!(Png::from_header(3600, 2600, &opaque).unwrap().opaque_rgb8);
        assert!(
            !Png::from_header(3600, 2600, &transparent)
                .unwrap()
                .opaque_rgb8
        );
    }

    #[test]
    fn plain_unscaled_pngs_share_the_largest_workspace() {
        let picture = format!(
            "<wp:inline xmlns:wp=\"{}\" xmlns:a=\"{}\" xmlns:pic=\"{}\">
                <wp:extent cx=\"16459200\" cy=\"11887200\"/>
                <a:graphicData uri=\"{}\"><pic:pic><a:blip/></pic:pic></a:graphicData>
            </wp:inline>",
            std::str::from_utf8(DRAWING_NS).unwrap(),
            std::str::from_utf8(ART_NS).unwrap(),
            std::str::from_utf8(PICTURE_NS).unwrap(),
            std::str::from_utf8(PICTURE_NS).unwrap(),
        );
        let mut header = vec![0; 33];
        header[24..29].copy_from_slice(&[8, 2, 0, 0, 0]);
        header.extend(b"\0\0\0\0IDAT");
        let images = [
            Png::from_header(2800, 1900, &header).unwrap(),
            Png::from_header(2200, 1700, &header).unwrap(),
        ];
        let mut extents = DrawingExtents::new();
        extents.observe_xml(format!("<root>{picture}{picture}</root>").as_bytes(), true);
        assert_eq!(extents.png_bytes(&images, 0), 12 * 2800 * 1900);

        let narrow = picture.replace("16459200", "4572000");
        let cropped = picture.replace("<a:blip/>", "<a:blip/><a:srcRect l=\"50000\"/>");
        for second in [&narrow, &cropped] {
            let mut guarded = DrawingExtents::new();
            guarded.observe_xml(format!("<root>{picture}{second}</root>").as_bytes(), true);
            assert!(guarded.png_bytes(&images, 0) > extents.png_bytes(&images, 0));
        }
        let mut transparent = images;
        transparent[1].opaque_rgb8 = false;
        assert!(extents.png_bytes(&transparent, 0) > extents.png_bytes(&images, 0));
        assert!(extents.png_bytes(&images, 1) > extents.png_bytes(&images, 0));
    }

    #[test]
    fn row_estimate_requires_a_complete_plain_picture_with_direct_extent() {
        let drawing = format!(
            "<wp:inline xmlns:wp=\"{}\" xmlns:a=\"{}\" xmlns:pic=\"{}\">
                <wp:extent cx=\"4572000\" cy=\"3265714\"/>
                <a:graphicData uri=\"{}\"><pic:pic><a:blip/></pic:pic></a:graphicData>
            </wp:inline>",
            std::str::from_utf8(DRAWING_NS).unwrap(),
            std::str::from_utf8(ART_NS).unwrap(),
            std::str::from_utf8(PICTURE_NS).unwrap(),
            std::str::from_utf8(PICTURE_NS).unwrap(),
        );
        let png = Png {
            width: 3600,
            height: 2600,
            depth: 16,
            row_decode_bytes_per_pixel: Some(6),
            opaque_rgb8: false,
        };
        let estimate = |xml: &str, complete| {
            let mut extents = DrawingExtents::new();
            extents.observe_xml(xml.as_bytes(), complete);
            extents.row_scaled_png_bytes(&png)
        };
        assert_eq!(
            estimate(&drawing, true),
            Some(8 * 3600 * 2600 + 128 * (3600 + 2600))
        );
        let cropped = drawing.replace("<a:blip/>", "<a:blip/><a:srcRect l=\"50000\"/>");
        let nested_extent = drawing
            .replace("<wp:extent", "<a:graphic><wp:extent")
            .replace("cy=\"3265714\"/>", "cy=\"3265714\"/></a:graphic>");
        let wide = drawing.replace("4572000", "12801600");
        assert_eq!(estimate(&drawing, false), None);
        for guarded in [&cropped, &nested_extent, &wide] {
            assert_eq!(estimate(guarded, true), None);
        }
    }

    #[test]
    fn small_inline_pngs_share_resize_scratch_but_large_resizes_and_deep_pngs_cost_more() {
        let images = [
            Png {
                width: 2800,
                height: 1900,
                depth: 8,
                row_decode_bytes_per_pixel: Some(4),
                opaque_rgb8: true,
            },
            Png {
                width: 2200,
                height: 1700,
                depth: 8,
                row_decode_bytes_per_pixel: Some(4),
                opaque_rgb8: true,
            },
        ];
        let wp = std::str::from_utf8(DRAWING_NS).unwrap();
        let a = std::str::from_utf8(ART_NS).unwrap();
        let pic = std::str::from_utf8(PICTURE_NS).unwrap();
        let drawings = |width, height| {
            let inline = format!(
                r#"<wp:inline><wp:extent cx="{width}" cy="{height}"/><a:graphicData uri="{pic}"><pic:pic><a:blip/></pic:pic></a:graphicData></wp:inline>"#
            );
            format!(
                r#"<root xmlns:wp="{wp}" xmlns:a="{a}" xmlns:pic="{pic}">{inline}{inline}</root>"#
            )
        };
        let mut bounds = DrawingExtents::new();
        bounds.observe_xml(drawings(4_572_000, 3_265_714).as_bytes(), true);
        let small = bounds.png_bytes(&images, 0);
        assert_eq!(small, 4 * 2800 * 1900 + 16 * 2800 * 686 + 2 * 960 * 686 * 8);

        let cropped = drawings(4_572_000, 3_265_714).replacen(
            "<a:blip/>",
            "<a:blip/><a:srcRect l=\"50000\"/>",
            1,
        );
        let mut guarded = DrawingExtents::new();
        guarded.observe_xml(cropped.as_bytes(), true);
        assert_eq!(
            guarded.png_bytes(&images, 0),
            16 * (2800 * 1900 + 2200 * 1700)
        );

        let mut incomplete = DrawingExtents::new();
        incomplete.observe_xml(drawings(4_572_000, 3_265_714).as_bytes(), false);
        assert!(incomplete.png_bytes(&images, 0) > small);
        let mut wide = DrawingExtents::new();
        wide.observe_xml(drawings(9_144_000, 7_315_200).as_bytes(), true);
        assert!(wide.png_bytes(&images, 0) > incomplete.png_bytes(&images, 0));

        let deep = [
            Png {
                depth: 16,
                ..images[0]
            },
            images[1],
        ];
        assert!(bounds.png_bytes(&deep, 0) > bounds.png_bytes(&images, 0));
    }
}
