//! WorDF Document structural analysis and pre-flight quality diagnosis engine.
//! License: GPL-3.0-or-later

use std::collections::HashSet;
use std::io::Cursor;

use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};

use crate::docx_adapt::{analyze_xml_cjk_runs, read_zip_entry_string_bounded};
use crate::format::docx::validate_docx_package;
use crate::{ConversionError, ConversionErrorKind, ConversionOptions, Diagnostic, InputFormat};

mod render;

/// Comprehensive document structural and typographical analysis summary.
#[derive(Debug, Clone)]
pub struct DocumentAnalysis {
    pub format_name: String,
    pub input_bytes: usize,
    pub paragraph_count: usize,
    pub table_count: usize,
    pub run_count: usize,
    pub media_count: usize,
    pub media_bytes: u64,
    pub header_footer_count: usize,
    pub cjk_char_count: usize,
    pub detected_fonts: Vec<String>,
    pub missing_glyphs: Vec<char>,
    pub metadata: crate::metadata::DocumentMetadata,
    pub warnings: Vec<Diagnostic>,
}

/// Analyze a DOC or DOCX document in-memory without invoking full PDF rendering.
pub fn analyze_document(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<DocumentAnalysis, ConversionError> {
    if bytes.len() > crate::format::MAX_INPUT_BYTES {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "Input size ({} bytes) exceeds maximum allowed limit of {} bytes (128 MiB)",
                bytes.len(),
                crate::format::MAX_INPUT_BYTES
            ),
        });
    }

    let decrypted_holder =
        crate::crypto::decrypt_office_document(bytes, options.password.as_deref())?;
    let effective_bytes = decrypted_holder.as_deref().unwrap_or(bytes);

    let (fmt, mut pre_warnings) =
        crate::format::verify_and_detect_format(effective_bytes, options.format)?;

    let mut analysis = match fmt {
        InputFormat::Docx => analyze_docx_package(effective_bytes, options)?,
        InputFormat::Doc => analyze_doc_package(effective_bytes, options)?,
        InputFormat::Auto => unreachable!(),
    };

    if !pre_warnings.is_empty() {
        pre_warnings.extend(analysis.warnings);
        analysis.warnings = pre_warnings;
    }

    Ok(analysis)
}

fn parse_font_table_xml(font_xml: &str, detected_fonts: &mut Vec<String>) {
    let mut reader = Reader::from_str(font_xml);
    reader.config_mut().check_end_names = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"font" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"name" {
                            if let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0) {
                                let font_name = val.trim().to_string();
                                if !font_name.is_empty() && !detected_fonts.contains(&font_name) {
                                    detected_fonts.push(font_name);
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
}

/// Counts `(paragraphs, tables, runs)` in a Word XML part using `quick-xml`,
/// matching exact local names `p`, `tbl`, `r` regardless of namespace prefix
/// and ignoring XML comments and CDATA.
fn count_xml_elements(xml: &str) -> (usize, usize, usize) {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = false;

    let mut paragraphs = 0;
    let mut tables = 0;
    let mut runs = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"p" => paragraphs += 1,
                b"tbl" => tables += 1,
                b"r" => runs += 1,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }

    (paragraphs, tables, runs)
}

fn analyze_docx_package(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<DocumentAnalysis, ConversionError> {
    let cursor = Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(cursor).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("Corrupted DOCX zip archive: {}", e),
    })?;

    let (mut paragraph_count, mut table_count, mut run_count) = (0, 0, 0);
    let (mut media_count, mut media_bytes, mut header_footer_count) = (0, 0u64, 0);
    let mut cjk_char_count = 0;
    let mut remapped_cjk_count = 0;
    let mut detected_fonts = Vec::new();
    let mut missing_glyphs = Vec::new();
    let mut warnings = Vec::new();
    let mut total_read_bytes: u64 = 0;

    let resolver = options.font_resolver();
    let mut checked_chars = HashSet::new();

    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Failed to read entry {}: {}", i, e),
        })?;

        let name = crate::format::docx::zip_entry_name(&file)?;

        let is_media_part = name
            .as_bytes()
            .get(..11)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"word/media/"));
        if !file.is_dir() && is_media_part {
            media_count += 1;
            media_bytes = media_bytes.saturating_add(file.size());
        } else if (name.starts_with("word/header") || name.starts_with("word/footer"))
            && name.ends_with(".xml")
        {
            header_footer_count += 1;
        }

        if name == "word/fontTable.xml" {
            let font_xml = read_zip_entry_string_bounded(
                &mut file,
                &name,
                crate::format::docx::MAX_DOCX_AUX_XML_BYTES,
                &mut total_read_bytes,
            )?;
            parse_font_table_xml(&font_xml, &mut detected_fonts);
            continue;
        }

        // Inspect text parts
        if crate::docx_adapt::is_text_part(&name) {
            let xml_content = read_zip_entry_string_bounded(
                &mut file,
                &name,
                crate::format::docx::MAX_DOCX_MAIN_XML_BYTES,
                &mut total_read_bytes,
            )?;

            let (p, tbl, r) = count_xml_elements(&xml_content);
            paragraph_count += p;
            table_count += tbl;
            run_count += r;

            let (part_cjk, part_remapped) = analyze_xml_cjk_runs(
                &xml_content,
                &resolver,
                !resolver.has_fallback(),
                &mut checked_chars,
                &mut missing_glyphs,
            );
            cjk_char_count += part_cjk;
            remapped_cjk_count += part_remapped;
        }
    }

    if !missing_glyphs.is_empty() {
        let message = if !resolver.has_fallback() {
            format!(
                "Conversion requires a CJK fallback font for {} unmapped East Asian character(s)",
                missing_glyphs.len()
            )
        } else {
            format!(
                "Configured CJK fallback lacks glyphs for {} East Asian character(s); conversion may find coverage in another renderer font",
                missing_glyphs.len()
            )
        };
        warnings.push(Diagnostic {
            code: "font.missing_glyphs".to_string(),
            message,
        });
    }

    if remapped_cjk_count > 0 {
        if let Some(fb) = resolver.effective_fallback_name() {
            warnings.push(Diagnostic {
                code: "font.fallback".to_string(),
                message: format!(
                    "Generic CJK fallback active: {} characters mapped to '{}'",
                    remapped_cjk_count, fb
                ),
            });
        }
    }

    let raw_meta = crate::metadata::docx::extract_docx_metadata(bytes);
    let metadata = match &options.metadata {
        Some(o) => raw_meta.merge_with_overrides(o),
        None => raw_meta,
    };

    Ok(DocumentAnalysis {
        format_name: "OOXML DOCX".to_string(),
        input_bytes: bytes.len(),
        paragraph_count,
        table_count,
        run_count,
        media_count,
        media_bytes,
        header_footer_count,
        cjk_char_count,
        detected_fonts,
        missing_glyphs,
        metadata,
        warnings,
    })
}

fn analyze_doc_package(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<DocumentAnalysis, ConversionError> {
    let document = rwml::Document::open(bytes).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("rwml DOC open error: {:?}", e),
    })?;
    let docx_bytes = rwml::try_write_docx(&document.model()).map_err(|e| ConversionError {
        kind: ConversionErrorKind::BackendFailure,
        message: format!("rwml DOCX bridge export error: {:?}", e),
    })?;

    validate_docx_package(&docx_bytes)?;
    let mut analysis = analyze_docx_package(&docx_bytes, options)?;
    analysis.format_name = "Word 97-2003 Binary DOC".to_string();
    analysis.input_bytes = bytes.len();

    let raw_meta = crate::metadata::doc::extract_doc_metadata(bytes);
    analysis.metadata = match &options.metadata {
        Some(o) => raw_meta.merge_with_overrides(o),
        None => raw_meta,
    };
    analysis.warnings.insert(
        0,
        Diagnostic {
            code: "layout.approximate".to_string(),
            message: "Preview-grade layout via rwml DOCX bridge".to_string(),
        },
    );

    Ok(analysis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_count_xml_elements_prefixes_and_comments() {
        let xml = "<w:p><w:pPr><w:pStyle/></w:pPr><w:r><w:rPr/><w:t>A</w:t></w:r><w:r/></w:p>";
        assert_eq!(count_xml_elements(xml), (1, 0, 2));

        let tbl_xml = "<w:tbl><w:tblPr><w:tblGrid/></w:tblPr></w:tbl>";
        assert_eq!(count_xml_elements(tbl_xml), (0, 1, 0));

        // Non-w: prefixes and comments/CDATA must be handled properly
        let prefixed = r#"
            <ns0:body xmlns:ns0="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
                <!-- <ns0:p><ns0:r><ns0:t>Commented out</ns0:t></ns0:r></ns0:p> <w:tbl/> -->
                <![CDATA[<w:p><w:r/></w:p>]]>
                <ns0:p><ns0:r><ns0:t>Real</ns0:t></ns0:r></ns0:p>
                <ns0:tbl><ns0:tr><ns0:tc><p><r><t>Default NS</t></r></p></ns0:tc></ns0:tr></ns0:tbl>
            </ns0:body>
        "#;
        assert_eq!(count_xml_elements(prefixed), (2, 1, 2));
    }

    #[test]
    fn test_parse_font_table_xml_prefixes_and_comments() {
        let xml = r#"
            <ns:fonts xmlns:ns="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
                <!-- <ns:font ns:name="FakeCommentFont"/> -->
                <ns:font ns:name="Calibri"/>
                <font name="SimSun &amp; KaiTi"></font>
                <ns:font ns:name="Calibri"/>
            </ns:fonts>
        "#;
        let mut fonts = Vec::new();
        parse_font_table_xml(xml, &mut fonts);
        assert_eq!(fonts, vec!["Calibri", "SimSun & KaiTi"]);
    }
}
