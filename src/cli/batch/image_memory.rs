//! Estimates PNG working buffers from source dimensions and OOXML display extents.
//! License: GPL-3.0-or-later

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::NsReader;

const DRAWING_NS: &[u8] = b"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const WORD_NS: &[u8] = b"http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const RENDER_DPI: u64 = 192;
const EMU_PER_INCH: u64 = 914_400;

#[derive(Clone, Copy)]
pub(super) struct Png {
    pub(super) width: u64,
    pub(super) height: u64,
    pub(super) depth: u8,
}

pub(super) struct DrawingExtents {
    width: u64,
    height: u64,
    inline_count: usize,
    extent_count: usize,
    allow_shared_scratch: bool,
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
            inline_count: 0,
            extent_count: 0,
            allow_shared_scratch: true,
        }
    }

    pub(super) fn observe_xml(&mut self, xml: &[u8], complete: bool) {
        self.allow_shared_scratch &= complete;
        let mut reader = NsReader::from_reader(xml);
        loop {
            let (namespace, event) = match reader.read_resolved_event() {
                Ok(event) => event,
                Err(_) => {
                    self.allow_shared_scratch = false;
                    return;
                }
            };
            let element = match event {
                Event::Start(element) | Event::Empty(element) => element,
                Event::Eof => return,
                _ => continue,
            };
            let ResolveResult::Bound(Namespace(uri)) = namespace else {
                continue;
            };
            match (uri, element.local_name().as_ref()) {
                (DRAWING_NS, b"inline") => self.inline_count += 1,
                (DRAWING_NS, b"extent") => {
                    if let (Some(width), Some(height)) = (
                        pixels_at_render_dpi(&element, b"cx"),
                        pixels_at_render_dpi(&element, b"cy"),
                    ) {
                        self.width = self.width.max(width);
                        self.height = self.height.max(height);
                        self.extent_count += 1;
                    } else {
                        self.allow_shared_scratch = false;
                    }
                }
                (DRAWING_NS, b"anchor") | (WORD_NS, b"pict" | b"object") => {
                    self.allow_shared_scratch = false;
                }
                _ => {}
            }
        }
    }

    pub(super) fn png_bytes(&self, images: &[Png], other_image_bytes: u64) -> u64 {
        // Only share resize scratch when all pictures are accounted for as small inline PNGs.
        let share_scratch = self.allow_shared_scratch
            && other_image_bytes == 0
            && images.len() > 1
            && self.inline_count == images.len()
            && self.extent_count == images.len()
            && images.iter().all(|png| {
                png.depth == 8 && self.width <= png.width / 2 && self.height <= png.height / 2
            });

        let mut retained = 0;
        let mut scratch_peak = 0;
        for png in images {
            let pixels = png.width * png.height;
            let deep = png.depth > 8;
            let baseline = pixels * if deep { 12 } else { 8 };
            if self.width < 4
                || self.height < 4
                || self.width >= png.width
                || self.height >= png.height
            {
                retained += baseline;
                continue;
            }

            let output_bytes = self.width * self.height * 8;
            // Lanczos resizing uses a float RGBA intermediate at source width and target height.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_inline_pngs_share_resize_scratch_but_large_resizes_and_deep_pngs_cost_more() {
        let images = [
            Png {
                width: 2800,
                height: 1900,
                depth: 8,
            },
            Png {
                width: 2200,
                height: 1700,
                depth: 8,
            },
        ];
        let drawing_namespace = std::str::from_utf8(DRAWING_NS).unwrap();
        let drawings = |width, height| {
            format!(
                "<root xmlns:wp=\"{drawing_namespace}\">{}</root>",
                format!("<wp:inline><wp:extent cx=\"{width}\" cy=\"{height}\"/></wp:inline>")
                    .repeat(2)
            )
        };
        let mut bounds = DrawingExtents::new();
        bounds.observe_xml(drawings(4_572_000, 3_265_714).as_bytes(), true);
        let small = bounds.png_bytes(&images, 0);
        assert_eq!(small, 4 * 2800 * 1900 + 16 * 2800 * 686 + 2 * 960 * 686 * 8);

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
