//! Office Open XML (DOCX) ZIP container pre-flight validation.
//! License: GPL-3.0-or-later

use imagesize::ImageType;
use std::collections::HashSet;
use std::io::{self, Cursor, Read, Seek};
use zip::{CompressionMethod, ZipArchive};

use crate::{ConversionError, ConversionErrorKind};

pub const MAX_DOCX_ENTRIES: usize = 1_000;
pub const MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB
pub const MAX_DOCX_MAIN_XML_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
pub const MAX_DOCX_AUX_XML_BYTES: u64 = 8 * 1024 * 1024; // 8 MiB
pub const MAX_DOCX_MEDIA_BYTES: u64 = 20 * 1024 * 1024; // 20 MiB
pub const MAX_IMAGE_DIMENSION: usize = 8_192;
pub const MAX_IMAGE_PIXELS: usize = 67_108_864; // 64 Mpx (8192 x 8192)
pub const MAX_COMPRESSION_RATIO: u64 = 100;

const IMAGE_HEADER_BYTES: u64 = 64 * 1024;

fn requires_extended_image_probe(header: &[u8]) -> bool {
    match imagesize::image_type(header) {
        // The complete prefix can change the selected dimensions or footer check.
        Ok(ImageType::Heif(_) | ImageType::Ico | ImageType::Tga) => true,
        // These formats may place dimensions after large metadata or at an offset.
        Ok(
            ImageType::Exr
            | ImageType::Hdr
            | ImageType::Ilbm
            | ImageType::Jpeg
            | ImageType::Jxl
            | ImageType::Pnm
            | ImageType::Tiff,
        ) => imagesize::blob_size(header).is_err(),
        Ok(_) => false,
        // TGA recognition can depend on the footer even when the header heuristic fails.
        Err(_) => matches!(header, [_, 0 | 1, 1 | 2 | 3 | 9 | 10 | 11, ..]),
    }
}

fn read_entry_with_image_probe(mut entry: impl Read, probe: &mut Vec<u8>) -> io::Result<u64> {
    probe.clear();
    entry.by_ref().take(IMAGE_HEADER_BYTES).read_to_end(probe)?;
    if probe.len() as u64 == IMAGE_HEADER_BYTES && requires_extended_image_probe(probe) {
        entry
            .by_ref()
            .take(MAX_DOCX_MEDIA_BYTES - IMAGE_HEADER_BYTES)
            .read_to_end(probe)?;
    }
    // Continue through EOF so the ZIP reader verifies CRC and all bytes count toward limits.
    Ok(probe.len() as u64 + io::copy(&mut entry, &mut io::sink())?)
}

fn has_illegal_zip_path(name: &str) -> bool {
    name.split(['/', '\\']).any(|s| s == "..")
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || (name.len() >= 2 && name.as_bytes()[1] == b':')
}

fn is_media_path(lower_name: &str) -> bool {
    lower_name.starts_with("word/media/")
        || lower_name.ends_with(".png")
        || lower_name.ends_with(".jpg")
        || lower_name.ends_with(".jpeg")
        || lower_name.ends_with(".gif")
        || lower_name.ends_with(".bmp")
        || lower_name.ends_with(".tiff")
        || lower_name.ends_with(".tif")
        || lower_name.ends_with(".webp")
        || lower_name.ends_with(".emf")
        || lower_name.ends_with(".wmf")
}

/// Validate DOCX ZIP container, check mandatory parts, limits, and potential bombs.
pub fn validate_docx_package(bytes: &[u8]) -> Result<(), ConversionError> {
    validate_docx_zip_limits(bytes, true)
}

/// Validate DOCX ZIP container with optional enforcement of relationship parts
/// (used by full package validation with `require_rels = true` and low-level
/// XML adaptation helpers with `require_rels = false`).
pub(crate) fn validate_docx_zip_limits(
    bytes: &[u8],
    require_rels: bool,
) -> Result<(), ConversionError> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("Corrupted DOCX ZIP archive: {}", e),
    })?;

    validate_zip_directory(&archive)?;
    let entry_count = archive.len();

    let mut has_content_types = false;
    let mut has_document_xml = false;
    let mut has_rels = false;
    let mut total_uncompressed: u64 = 0;
    let mut image_buf = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::with_capacity(entry_count);

    for i in 0..entry_count {
        let file = archive.by_index(i).map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Corrupted entry header in DOCX ZIP: {}", e),
        })?;

        let name = zip_entry_name(&file)?;

        let lower_name = validate_zip_part_name(&name, &mut seen_names)?;

        // Encryption check
        if name.contains("EncryptedPackage") || name.contains("EncryptionInfo") {
            return Err(ConversionError {
                kind: ConversionErrorKind::Encrypted,
                message: "Document is password protected / encrypted OOXML package".to_string(),
            });
        }

        if name == "[Content_Types].xml" {
            has_content_types = true;
        } else if name == "word/document.xml" {
            has_document_xml = true;
        } else if name == "_rels/.rels" || name == "word/_rels/document.xml.rels" {
            has_rels = true;
        }

        let declared_size = file.size();
        let compressed_size = file.compressed_size();
        let compression = file.compression();

        let is_main_xml = lower_name == "word/document.xml";
        let is_aux_xml =
            !is_main_xml && (lower_name.ends_with(".xml") || lower_name.ends_with(".rels"));
        let is_xml_like = is_main_xml || is_aux_xml;
        let is_known_media = !is_xml_like && is_media_path(&lower_name);

        let part_limit = if is_main_xml {
            MAX_DOCX_MAIN_XML_BYTES
        } else if is_aux_xml {
            MAX_DOCX_AUX_XML_BYTES
        } else if is_known_media {
            MAX_DOCX_MEDIA_BYTES
        } else {
            MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES
        };

        let remaining_total = MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let entry_limit = part_limit.min(remaining_total);

        let actual_bytes = read_entry_with_image_probe(file.take(entry_limit + 1), &mut image_buf)
            .map_err(|e| ConversionError {
                kind: ConversionErrorKind::CorruptInput,
                message: format!("Failed to decompress DOCX ZIP entry '{}': {}", name, e),
            })?;

        // Enforce per-part limit on actual decompressed bytes
        if actual_bytes > part_limit {
            let msg = if is_main_xml {
                format!(
                    "Main XML part 'word/document.xml' decompressed size exceeds limit of {} bytes",
                    MAX_DOCX_MAIN_XML_BYTES
                )
            } else if is_aux_xml {
                format!(
                    "Auxiliary XML/rels part '{}' decompressed size exceeds limit of {} bytes",
                    name, MAX_DOCX_AUX_XML_BYTES
                )
            } else if is_known_media {
                format!(
                    "Media item '{}' decompressed size exceeds limit of {} bytes",
                    name, MAX_DOCX_MEDIA_BYTES
                )
            } else {
                format!(
                    "ZIP entry '{}' decompressed size exceeds limit of {} bytes",
                    name, part_limit
                )
            };
            return Err(ConversionError {
                kind: ConversionErrorKind::ResourceLimit,
                message: msg,
            });
        }

        total_uncompressed = total_uncompressed
            .checked_add(actual_bytes)
            .ok_or_else(|| ConversionError {
                kind: ConversionErrorKind::ResourceLimit,
                message: "Cumulative decompressed size overflow".to_string(),
            })?;
        if total_uncompressed > MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES {
            return Err(ConversionError {
                kind: ConversionErrorKind::ResourceLimit,
                message: format!(
                    "Cumulative decompressed size exceeds limit of {} bytes (64 MiB)",
                    MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES
                ),
            });
        }

        // Reject header-vs-actual size spoofing
        if actual_bytes != declared_size {
            return Err(ConversionError {
                kind: ConversionErrorKind::CorruptInput,
                message: format!(
                    "ZIP entry '{}' declared uncompressed size {} does not match actual decompressed size {}",
                    name, declared_size, actual_bytes
                ),
            });
        }

        // Compression ratio and Stored integrity checks on actual bytes
        if compression == CompressionMethod::Stored {
            if (compressed_size == 0 && actual_bytes > 0) || compressed_size != actual_bytes {
                return Err(ConversionError {
                    kind: ConversionErrorKind::CorruptInput,
                    message: format!(
                        "Stored ZIP entry '{}' compressed size {} does not match actual size {}",
                        name, compressed_size, actual_bytes
                    ),
                });
            }
        } else {
            if actual_bytes > 1024 * 1024
                && (compressed_size == 0 || actual_bytes / compressed_size > MAX_COMPRESSION_RATIO)
            {
                return Err(ConversionError {
                    kind: ConversionErrorKind::ResourceLimit,
                    message: format!(
                        "Abnormal compression ratio for entry '{}' ({} decompressed / {} compressed bytes)",
                        name, actual_bytes, compressed_size
                    ),
                });
            }
            if compressed_size == 0 && actual_bytes > 0 {
                return Err(ConversionError {
                    kind: ConversionErrorKind::CorruptInput,
                    message: format!(
                        "ZIP entry '{}' has zero compressed size for {} decompressed bytes",
                        name, actual_bytes
                    ),
                });
            }
        }

        // Image dimension/pixel bomb check on every entry, as a relationship can name any part
        if !image_buf.is_empty() {
            if let Ok(size) = imagesize::blob_size(&image_buf) {
                if actual_bytes > MAX_DOCX_MEDIA_BYTES {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: format!(
                            "Media item '{}' decompressed size {} exceeds limit of {} bytes",
                            name, actual_bytes, MAX_DOCX_MEDIA_BYTES
                        ),
                    });
                }
                if size.width > MAX_IMAGE_DIMENSION || size.height > MAX_IMAGE_DIMENSION {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: format!(
                            "Image '{}' dimensions {}x{} exceed maximum allowed single-dimension limit of {}px",
                            name, size.width, size.height, MAX_IMAGE_DIMENSION
                        ),
                    });
                }
                let pixels =
                    size.width
                        .checked_mul(size.height)
                        .ok_or_else(|| ConversionError {
                            kind: ConversionErrorKind::ResourceLimit,
                            message: format!(
                                "Image '{}' dimensions {}x{} overflow pixel count limit",
                                name, size.width, size.height
                            ),
                        })?;
                if pixels > MAX_IMAGE_PIXELS {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: format!(
                            "Image '{}' total pixels {} exceed maximum allowed limit of {}px",
                            name, pixels, MAX_IMAGE_PIXELS
                        ),
                    });
                }
            }
        }
    }

    if !has_content_types {
        return Err(ConversionError {
            kind: ConversionErrorKind::UnsupportedFormat,
            message: "Missing '[Content_Types].xml' part; input is a generic ZIP archive, not a Word document".to_string(),
        });
    }

    if !has_document_xml {
        return Err(ConversionError {
            kind: ConversionErrorKind::UnsupportedFormat,
            message: "Missing mandatory 'word/document.xml' part in package; non-Word OOXML packages (e.g. XLSX/PPTX) are not supported".to_string(),
        });
    }

    if require_rels && !has_rels {
        return Err(ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message:
                "Missing 'word/_rels/document.xml.rels' or package relationships in DOCX package"
                    .to_string(),
        });
    }

    Ok(())
}

pub(crate) fn validate_zip_directory<R: Read + Seek>(
    archive: &ZipArchive<R>,
) -> Result<(), ConversionError> {
    let entry_count = archive.len();
    if entry_count > MAX_DOCX_ENTRIES {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "DOCX ZIP entry count {} exceeds maximum allowed limit of {}",
                entry_count, MAX_DOCX_ENTRIES
            ),
        });
    }

    // `ZipArchive` keeps only one of several identically named entries, so the
    // per-entry check below cannot see exact duplicates.
    if archive.has_duplicate_names() {
        return Err(ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: "Duplicate ZIP entry: package lists the same part name more than once"
                .to_string(),
        });
    }
    Ok(())
}

pub(crate) fn validate_zip_part_name(
    name: &str,
    seen_names: &mut HashSet<String>,
) -> Result<String, ConversionError> {
    // Path traversal / unsafe path check (segment-based, allows benign "fig..1.png")
    if has_illegal_zip_path(name) {
        return Err(ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Illegal path traversal attempt in ZIP entry: '{}'", name),
        });
    }

    // OOXML part names are case-insensitive (ASCII), so these are duplicates too
    let lower_name = name.to_ascii_lowercase();
    if !seen_names.insert(lower_name.clone()) {
        return Err(ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Duplicate ZIP entry (case-insensitive): '{}'", name),
        });
    }
    Ok(lower_name)
}

/// An entry's name, or a `CorruptInput` error when it cannot be decoded.
pub(crate) fn zip_entry_name<R: Read>(
    file: &zip::read::ZipFile<'_, R>,
) -> Result<String, ConversionError> {
    file.name()
        .map(|name| name.into_owned())
        .map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Undecodable zip entry name: {}", e),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn make_docx_with_extra(extra_entries: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let opt = SimpleFileOptions::default();
            writer.start_file("[Content_Types].xml", opt).unwrap();
            writer.write_all(b"<Types/>").unwrap();
            writer.start_file("_rels/.rels", opt).unwrap();
            writer.write_all(b"<Relationships/>").unwrap();
            writer.start_file("word/document.xml", opt).unwrap();
            writer.write_all(b"<w:document/>").unwrap();
            for &(name, data, method) in extra_entries {
                let entry_opt = SimpleFileOptions::default().compression_method(method);
                writer.start_file(name, entry_opt).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        buf.into_inner()
    }

    fn make_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = Vec::with_capacity(33);
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend_from_slice(&[0u8; 4]);
        png
    }

    #[test]
    fn test_path_traversal_rules() {
        assert!(!has_illegal_zip_path("word/media/fig..1.png"));
        assert!(!has_illegal_zip_path("word/document.xml"));
        assert!(has_illegal_zip_path("../evil.xml"));
        assert!(has_illegal_zip_path("word/../evil.xml"));
        assert!(has_illegal_zip_path("word\\evil.xml"));
        assert!(has_illegal_zip_path("/etc/passwd"));
        assert!(has_illegal_zip_path("C:evil.xml"));
    }

    #[test]
    fn test_benign_double_dot_filename_accepted() {
        let docx = make_docx_with_extra(&[(
            "word/media/fig..1.png",
            &make_png_header(100, 100),
            CompressionMethod::Deflated,
        )]);
        assert!(validate_docx_package(&docx).is_ok());
    }

    #[test]
    fn test_hidden_and_uppercase_image_dimension_bomb_rejected() {
        let bomb_png = make_png_header(10_000, 10_000);
        let docx_upper = make_docx_with_extra(&[(
            "WORD/MEDIA/BOMB.PNG",
            &bomb_png,
            CompressionMethod::Deflated,
        )]);
        let err = validate_docx_package(&docx_upper).unwrap_err();
        assert_eq!(err.kind, ConversionErrorKind::ResourceLimit);

        let docx_hidden =
            make_docx_with_extra(&[("custom/blob.bin", &bomb_png, CompressionMethod::Stored)]);
        let err2 = validate_docx_package(&docx_hidden).unwrap_err();
        assert_eq!(err2.kind, ConversionErrorKind::ResourceLimit);
    }

    #[test]
    fn test_oversized_image_named_as_xml_rejected() {
        let docx = make_docx_with_extra(&[(
            "word/image.xml",
            &make_png_header(10_000, 10_000),
            CompressionMethod::Deflated,
        )]);
        let err = validate_docx_package(&docx).unwrap_err();
        assert_eq!(err.kind, ConversionErrorKind::ResourceLimit);
    }

    #[test]
    fn test_oversized_jpeg_behind_long_metadata_rejected() {
        // Dimensions come after more than 64 KiB of APP1 segments.
        let mut jpeg = vec![0xff, 0xd8];
        for _ in 0..3 {
            jpeg.extend_from_slice(&[0xff, 0xe1, 0xff, 0xff]);
            jpeg.extend(std::iter::repeat_n(0u8, 0xffff - 2));
        }
        jpeg.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 8]);
        jpeg.extend_from_slice(&10_000u16.to_be_bytes());
        jpeg.extend_from_slice(&10_000u16.to_be_bytes());
        jpeg.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
        let docx = make_docx_with_extra(&[("custom/photo.bin", &jpeg, CompressionMethod::Stored)]);
        let err = validate_docx_package(&docx).unwrap_err();
        assert_eq!(err.kind, ConversionErrorKind::ResourceLimit);
    }

    #[test]
    fn test_image_probe_reuses_buffer_and_counts_beyond_header() {
        let mut probe = Vec::new();
        let mut png = make_png_header(100, 100);
        png.resize(IMAGE_HEADER_BYTES as usize + 32, 0);
        let xml = b"<p>text</p>".repeat(8192);

        assert_eq!(
            read_entry_with_image_probe(png.as_slice(), &mut probe).unwrap(),
            png.len() as u64
        );
        assert_eq!(probe.len() as u64, IMAGE_HEADER_BYTES);
        assert!(imagesize::blob_size(&probe).is_ok());
        let capacity = probe.capacity();

        assert_eq!(
            read_entry_with_image_probe(xml.as_slice(), &mut probe).unwrap(),
            xml.len() as u64
        );
        assert_eq!(&probe, &xml[..IMAGE_HEADER_BYTES as usize]);
        assert_eq!(probe.capacity(), capacity);
        assert!(imagesize::blob_size(&probe).is_err());

        let short = b"<p/>";
        assert_eq!(
            read_entry_with_image_probe(short.as_slice(), &mut probe).unwrap(),
            short.len() as u64
        );
        assert_eq!(probe, short);
        assert_eq!(probe.capacity(), capacity);
    }

    #[test]
    fn test_image_probe_preserves_tga_footer_detection() {
        let mut tga = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 100, 0, 24, 0x10];
        tga.resize(tga.len() + 256 * 100 * 3, 0);
        tga.extend_from_slice(b"\0\0\0\0\0\0\0\0TRUEVISION-XFILE.\0");
        assert!(imagesize::image_type(&tga[..IMAGE_HEADER_BYTES as usize]).is_err());

        let mut probe = Vec::new();
        assert_eq!(
            read_entry_with_image_probe(tga.as_slice(), &mut probe).unwrap(),
            tga.len() as u64
        );
        assert_eq!(imagesize::image_type(&probe).unwrap(), ImageType::Tga);
        assert_eq!(
            imagesize::blob_size(&probe).unwrap(),
            imagesize::ImageSize {
                width: 256,
                height: 100
            }
        );
    }

    #[test]
    fn test_high_compression_ratio_rejected() {
        let zeros = vec![0u8; 2 * 1024 * 1024];
        let docx = make_docx_with_extra(&[("word/extra.bin", &zeros, CompressionMethod::Deflated)]);
        let err = validate_docx_package(&docx).unwrap_err();
        assert_eq!(err.kind, ConversionErrorKind::ResourceLimit);
        assert!(err.message.contains("compression ratio"));
    }

    #[test]
    fn test_stored_large_entry_allowed() {
        let data = vec![0x41u8; 2 * 1024 * 1024];
        let docx = make_docx_with_extra(&[("word/extra.bin", &data, CompressionMethod::Stored)]);
        assert!(validate_docx_package(&docx).is_ok());
    }
}
