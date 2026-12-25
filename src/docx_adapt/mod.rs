//! WorDF DOCX XML text parsing and CJK font adaptation.
//! License: GPL-3.0-or-later

pub mod styles;
pub mod xml;
pub mod xml_util;

pub use styles::{adapt_styles_xml, is_styles_part};
pub use xml::{
    adapt_run_xml, adapt_xml_text, adapt_xml_text_with_resolver,
    adapt_xml_text_with_resolver_detailed, analyze_xml_cjk_runs, count_cjk_in_xml_text_nodes,
    find_missing_glyphs_in_xml, for_each_xml_text_node, is_text_part,
};
pub use xml_util::extract_attribute_value;

use std::borrow::Cow;
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::{ConversionError, ConversionErrorKind};

/// Detailed adaptation result separating total CJK characters from characters
/// that were genuinely remapped to a fallback font.
#[derive(Debug, Clone)]
pub struct DocxAdaptResult<'a> {
    pub docx: Cow<'a, [u8]>,
    pub total_cjk_count: usize,
    pub remapped_cjk_count: usize,
    /// Characters the configured fallback fonts lack, in order of appearance.
    /// The renderer may still find another installed font for them.
    pub missing_glyphs: Vec<char>,
}

/// Reads a ZIP entry enforcing both the per-entry byte cap and the cumulative
/// decompressed byte budget (`MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES`, 64 MiB).
pub(crate) fn read_zip_entry_bounded<R: Read>(
    file: &mut R,
    name: &str,
    entry_limit: u64,
    total_read_bytes: &mut u64,
) -> Result<Vec<u8>, ConversionError> {
    let total_limit = crate::format::docx::MAX_DOCX_TOTAL_UNCOMPRESSED_BYTES;
    let remaining_total = total_limit.saturating_sub(*total_read_bytes);
    let effective_limit = entry_limit.min(remaining_total);

    let mut data = Vec::new();
    file.take(effective_limit.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Failed to read ZIP entry '{}': {}", name, e),
        })?;

    let read_len = data.len() as u64;
    if read_len > entry_limit {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "ZIP entry '{}' decompressed size exceeds limit of {} bytes",
                name, entry_limit
            ),
        });
    }

    *total_read_bytes = total_read_bytes.saturating_add(read_len);
    if *total_read_bytes > total_limit {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "Cumulative decompressed bytes across DOCX entries exceed limit of {} bytes (64 MiB)",
                total_limit
            ),
        });
    }

    Ok(data)
}

/// Reads a UTF-8 XML ZIP entry enforcing per-entry and cumulative 64 MiB budgets.
pub(crate) fn read_zip_entry_string_bounded<R: Read>(
    file: &mut R,
    name: &str,
    entry_limit: u64,
    total_read_bytes: &mut u64,
) -> Result<String, ConversionError> {
    let bytes = read_zip_entry_bounded(file, name, entry_limit, total_read_bytes)?;
    String::from_utf8(bytes).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("XML entry '{}' is not valid UTF-8: {}", name, e),
    })
}

pub fn adapt_docx_cjk_in_memory<'a>(
    docx_bytes: &'a [u8],
    fallback_font: Option<&str>,
    available_fonts: &[String],
) -> Result<(Cow<'a, [u8]>, usize), ConversionError> {
    adapt_docx_cjk_in_memory_with_bytes(docx_bytes, fallback_font, None, available_fonts)
}

pub fn adapt_docx_cjk_in_memory_with_bytes<'a>(
    docx_bytes: &'a [u8],
    fallback_font: Option<&str>,
    fallback_font_bytes: Option<&[u8]>,
    available_fonts: &[String],
) -> Result<(Cow<'a, [u8]>, usize), ConversionError> {
    let resolver = crate::font::FontResolver::new(
        crate::font::FontFallbackChain::new(),
        available_fonts.to_vec(),
        fallback_font.map(|s| s.to_string()),
        fallback_font_bytes.map(|b| b.to_vec()),
    );
    adapt_docx_cjk_with_resolver(docx_bytes, &resolver)
}

fn write_zip_entry<W: Write + std::io::Seek>(
    writer: &mut ZipWriter<W>,
    name: &str,
    data: &[u8],
    options: SimpleFileOptions,
) -> Result<(), ConversionError> {
    writer
        .start_file(name, options)
        .map_err(|e| ConversionError {
            kind: ConversionErrorKind::Internal,
            message: format!("Failed to start zip entry '{}': {}", name, e),
        })?;
    writer.write_all(data).map_err(|e| ConversionError {
        kind: ConversionErrorKind::Internal,
        message: format!("Failed to write zip entry '{}': {}", name, e),
    })
}

pub fn adapt_docx_cjk_with_resolver<'a>(
    docx_bytes: &'a [u8],
    resolver: &crate::font::FontResolver,
) -> Result<(Cow<'a, [u8]>, usize), ConversionError> {
    adapt_docx_with_resolver_and_metadata(docx_bytes, resolver, None)
}

/// Error for East Asian characters (`missing`) that cannot be drawn.
pub(crate) fn missing_glyphs_error(
    resolver: &crate::font::FontResolver,
    missing: &[char],
) -> ConversionError {
    let font_desc = resolver
        .effective_fallback_name()
        .unwrap_or("fallback font chain");
    ConversionError {
        kind: ConversionErrorKind::MissingFont,
        message: format!(
            "Font diagnostic failure: fallback font '{}' lacks glyphs for {} East Asian characters: [{}]",
            font_desc,
            missing.len(),
            describe_chars(missing)
        ),
    }
}

/// `'x' (U+0078), ...`, shortened after 20 characters.
pub(crate) fn describe_chars(chars: &[char]) -> String {
    const MAX_LISTED: usize = 20;
    let mut listed: Vec<String> = chars
        .iter()
        .take(MAX_LISTED)
        .map(|&c| format!("'{}' (U+{:04X})", c, c as u32))
        .collect();
    if chars.len() > MAX_LISTED {
        listed.push(format!("and {} more", chars.len() - MAX_LISTED));
    }
    listed.join(", ")
}

/// Adapts the package, failing with `MissingFont` if the fallback fonts lack a character.
pub fn adapt_docx_with_resolver_and_metadata<'a>(
    docx_bytes: &'a [u8],
    resolver: &crate::font::FontResolver,
    metadata: Option<&crate::DocumentMetadata>,
) -> Result<(Cow<'a, [u8]>, usize), ConversionError> {
    let res = adapt_docx_with_resolver_and_metadata_stats(docx_bytes, resolver, metadata)?;
    if !res.missing_glyphs.is_empty() {
        return Err(missing_glyphs_error(resolver, &res.missing_glyphs));
    }
    Ok((res.docx, res.total_cjk_count))
}

/// Adapts the package and reports characters the fallback fonts lack instead of failing.
pub fn adapt_docx_with_resolver_and_metadata_stats<'a>(
    docx_bytes: &'a [u8],
    resolver: &crate::font::FontResolver,
    metadata: Option<&crate::DocumentMetadata>,
) -> Result<DocxAdaptResult<'a>, ConversionError> {
    let reader = Cursor::new(docx_bytes);
    let mut archive = ZipArchive::new(reader).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("Corrupt DOCX package: {}", e),
    })?;

    let meta_override = metadata.filter(|m| !m.is_empty());
    let mut replaced_core = false;
    let mut saw_rels = false;

    let mut out_buf = Cursor::new(Vec::with_capacity(docx_bytes.len()));
    let mut writer = ZipWriter::new(&mut out_buf);
    let mut total_cjk_in_package = 0;
    let mut remapped_cjk_in_package = 0;
    let mut missing_glyphs: Vec<char> = Vec::new();
    let mut modified_entries = 0;
    let mut total_read_bytes: u64 = 0;

    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Corrupt zip entry: {}", e),
        })?;
        let name = crate::format::docx::zip_entry_name(&file)?;

        if is_text_part(&name) {
            let xml_content = read_zip_entry_string_bounded(
                &mut file,
                &name,
                crate::format::docx::MAX_DOCX_MAIN_XML_BYTES,
                &mut total_read_bytes,
            )?;

            // Run-aware glyph coverage check: only inspects decoded text nodes
            // of runs whose declared `w:eastAsia` font is not in `resolver.available_fonts`.
            if resolver.has_fallback() {
                for ch in find_missing_glyphs_in_xml(&xml_content, resolver, false) {
                    if !missing_glyphs.contains(&ch) {
                        missing_glyphs.push(ch);
                    }
                }
            }

            let (adapted_xml, cjk_count, remapped_count) =
                adapt_xml_text_with_resolver_detailed(&xml_content, resolver);
            total_cjk_in_package += cjk_count;
            remapped_cjk_in_package += remapped_count;

            if adapted_xml != xml_content {
                let options = SimpleFileOptions::default()
                    .compression_method(file.compression())
                    .unix_permissions(file.unix_mode().unwrap_or(0o644));
                write_zip_entry(&mut writer, &name, adapted_xml.as_bytes(), options)?;
                modified_entries += 1;
                continue;
            }
            drop(file);
            let fresh = archive.by_index(i).map_err(|e| ConversionError {
                kind: ConversionErrorKind::CorruptInput,
                message: format!("Corrupt zip entry: {}", e),
            })?;
            writer.raw_copy_file(fresh).map_err(|e| ConversionError {
                kind: ConversionErrorKind::Internal,
                message: format!("Failed to raw-copy entry '{}': {}", name, e),
            })?;
            continue;
        }

        if is_styles_part(&name) {
            if let Some(fb) = resolver.effective_fallback_name() {
                let xml_content = read_zip_entry_string_bounded(
                    &mut file,
                    &name,
                    crate::format::docx::MAX_DOCX_AUX_XML_BYTES,
                    &mut total_read_bytes,
                )?;
                let adapted_styles = adapt_styles_xml(&xml_content, fb, &resolver.available_fonts);
                if adapted_styles != xml_content {
                    let options = SimpleFileOptions::default()
                        .compression_method(file.compression())
                        .unix_permissions(file.unix_mode().unwrap_or(0o644));
                    write_zip_entry(&mut writer, &name, adapted_styles.as_bytes(), options)?;
                    modified_entries += 1;
                    continue;
                }
                drop(file);
                let fresh = archive.by_index(i).map_err(|e| ConversionError {
                    kind: ConversionErrorKind::CorruptInput,
                    message: format!("Corrupt zip entry: {}", e),
                })?;
                writer.raw_copy_file(fresh).map_err(|e| ConversionError {
                    kind: ConversionErrorKind::Internal,
                    message: format!("Failed to raw-copy entry '{}': {}", name, e),
                })?;
                continue;
            }
        }

        if let Some(meta) = meta_override {
            if name == "docProps/core.xml" {
                let existing = read_zip_entry_bounded(
                    &mut file,
                    &name,
                    crate::format::docx::MAX_DOCX_AUX_XML_BYTES,
                    &mut total_read_bytes,
                )?;
                let new_core =
                    crate::metadata::docx::build_core_properties_xml(meta, Some(&existing));
                let options = SimpleFileOptions::default()
                    .compression_method(file.compression())
                    .unix_permissions(file.unix_mode().unwrap_or(0o644));
                write_zip_entry(&mut writer, &name, new_core.as_bytes(), options)?;
                replaced_core = true;
                modified_entries += 1;
                continue;
            }
            if name == "[Content_Types].xml" || name == "_rels/.rels" {
                if name == "_rels/.rels" {
                    saw_rels = true;
                }
                let data = read_zip_entry_bounded(
                    &mut file,
                    &name,
                    crate::format::docx::MAX_DOCX_AUX_XML_BYTES,
                    &mut total_read_bytes,
                )?;
                let (patched, changed) =
                    crate::metadata::docx::patch_core_manifest_entry(&name, data);
                if changed {
                    let options = SimpleFileOptions::default()
                        .compression_method(file.compression())
                        .unix_permissions(file.unix_mode().unwrap_or(0o644));
                    write_zip_entry(&mut writer, &name, &patched, options)?;
                    modified_entries += 1;
                } else {
                    drop(file);
                    let fresh = archive.by_index(i).map_err(|e| ConversionError {
                        kind: ConversionErrorKind::CorruptInput,
                        message: format!("Corrupt zip entry: {}", e),
                    })?;
                    writer.raw_copy_file(fresh).map_err(|e| ConversionError {
                        kind: ConversionErrorKind::Internal,
                        message: format!("Failed to raw-copy entry '{}': {}", name, e),
                    })?;
                }
                continue;
            }
        }

        // Raw-copy unmodified entry without decompression or re-compression
        writer.raw_copy_file(file).map_err(|e| ConversionError {
            kind: ConversionErrorKind::Internal,
            message: format!("Failed to raw-copy entry '{}': {}", name, e),
        })?;
    }

    if let Some(meta) = meta_override {
        if !replaced_core {
            let new_core = crate::metadata::docx::build_core_properties_xml(meta, None);
            write_zip_entry(
                &mut writer,
                "docProps/core.xml",
                new_core.as_bytes(),
                SimpleFileOptions::default(),
            )?;
            modified_entries += 1;

            if !saw_rels {
                write_zip_entry(
                    &mut writer,
                    "_rels/.rels",
                    crate::metadata::docx::minimal_rels_with_core().as_bytes(),
                    SimpleFileOptions::default(),
                )?;
                modified_entries += 1;
            }
        }
    }

    if modified_entries > 0 {
        writer.finish().map_err(|e| ConversionError {
            kind: ConversionErrorKind::Internal,
            message: format!("Failed to finalize adapted zip archive: {}", e),
        })?;
        Ok(DocxAdaptResult {
            docx: Cow::Owned(out_buf.into_inner()),
            total_cjk_count: total_cjk_in_package,
            remapped_cjk_count: remapped_cjk_in_package,
            missing_glyphs,
        })
    } else {
        Ok(DocxAdaptResult {
            docx: Cow::Borrowed(docx_bytes),
            total_cjk_count: total_cjk_in_package,
            remapped_cjk_count: remapped_cjk_in_package,
            missing_glyphs,
        })
    }
}

#[cfg(test)]
mod tests;
