//! WorDF backend dispatch (DOC via rwml DOCX bridge, DOCX via docxide-pdf).
//! License: GPL-3.0-or-later

use std::sync::Once;

use crate::docx_adapt::{
    adapt_docx_with_resolver_and_metadata_stats, describe_chars, missing_glyphs_error,
};
use crate::{
    ConversionError, ConversionErrorKind, ConversionOptions, ConversionOutput, Diagnostic,
};

static EMBEDDED_FONT_REGISTERED: Once = Once::new();

pub fn convert_doc_route_b(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<ConversionOutput, ConversionError> {
    let doc_meta = crate::metadata::doc::extract_doc_metadata(bytes);
    let merged_meta = match &options.metadata {
        Some(overrides) => doc_meta.merge_with_overrides(overrides),
        None => doc_meta,
    };

    let document = rwml::Document::open(bytes).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("rwml DOC open error: {:?}", e),
    })?;

    let docx_bytes = rwml::try_write_docx(&document.model()).map_err(|e| ConversionError {
        kind: ConversionErrorKind::BackendFailure,
        message: format!("rwml DOCX bridge export error: {:?}", e),
    })?;

    let mut opts_with_meta = options.clone();
    opts_with_meta.metadata = if merged_meta.is_empty() {
        None
    } else {
        Some(merged_meta)
    };

    let mut output = convert_docx_route_c(&docx_bytes, &opts_with_meta)?;

    output.warnings.insert(
        0,
        Diagnostic {
            code: "layout.approximate".to_string(),
            message: "Preview-grade layout via rwml DOCX bridge".to_string(),
        },
    );

    Ok(output)
}

fn register_custom_fallback_fonts(options: &ConversionOptions) {
    if let Some(ref custom_bytes) = options.fallback_font_bytes {
        let mut names = crate::font::extract_font_family_names(custom_bytes);
        if let Some(ref fb_name) = options.fallback_font_name {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(fb_name)) {
                names.push(fb_name.clone());
            }
        }
        if !names.is_empty() {
            docxide_pdf::register_fallback_font_bytes(names, custom_bytes.clone());
        }
    }

    if let Some(ref chain) = options.fallback_chain {
        for item in &chain.items {
            let mut names = crate::font::extract_font_family_names(&item.font_bytes);
            if !names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&item.family_name))
            {
                names.push(item.family_name.clone());
            }
            if !names.is_empty() {
                docxide_pdf::register_fallback_font_bytes(names, (*item.font_bytes).clone());
            }
        }
    }
}

pub fn convert_docx_route_c(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<ConversionOutput, ConversionError> {
    let resolver = options.font_resolver();
    let adapt =
        adapt_docx_with_resolver_and_metadata_stats(bytes, &resolver, options.metadata.as_ref())?;
    let fallback_name = resolver.effective_fallback_name();

    if adapt.remapped_cjk_count > 0 && !resolver.has_fallback() && fallback_name.is_none() {
        return Err(ConversionError {
            kind: ConversionErrorKind::MissingFont,
            message: format!(
                "Document contains {} unmapped East Asian characters, but no CJK font is available (built without 'embedded-cjk-font' feature and no fallback font configured).",
                adapt.remapped_cjk_count
            ),
        });
    }

    // Register caller-provided custom fallback font bytes and fallback chain items
    register_custom_fallback_fonts(options);

    // Lazily decompress & register the built-in embedded CJK font at most once per process,
    // and only when the document actually contains CJK characters and the resolver uses it.
    if adapt.total_cjk_count > 0 && resolver.uses_embedded_font() {
        EMBEDDED_FONT_REGISTERED.call_once(|| {
            let embedded_bytes = crate::font::embedded_cjk_font_bytes();
            if !embedded_bytes.is_empty() {
                docxide_pdf::register_default_embedded_font(
                    crate::font::embedded_cjk_font_names(),
                    embedded_bytes,
                );
            }
        });
    }

    let (pdf_bytes, raw_page_count) =
        docxide_pdf::convert_docx_bytes_to_pdf_bytes_requiring_glyphs(
            adapt.docx.as_ref(),
            options.pages.as_deref(),
            &adapt.missing_glyphs,
        )
        .map_err(|e| match e {
            docxide_pdf::Error::InvalidDocx(_)
            | docxide_pdf::Error::Zip(_)
            | docxide_pdf::Error::Xml(_) => ConversionError {
                kind: ConversionErrorKind::CorruptInput,
                message: format!("docxide-pdf input error: {}", e),
            },
            docxide_pdf::Error::MissingGlyphs(ref chars) => {
                let mut err = missing_glyphs_error(&resolver, chars);
                err.message
                    .push_str("; no other available font has them either");
                err
            }
            docxide_pdf::Error::Pdf(ref m)
                if m.contains("out of range")
                    || m.contains("empty page filter")
                    || m.contains("duplicated") =>
            {
                ConversionError {
                    kind: ConversionErrorKind::PageOutOfRange,
                    message: format!("docxide-pdf page filter error: {}", m),
                }
            }
            other => ConversionError {
                kind: ConversionErrorKind::BackendFailure,
                message: format!("docxide-pdf render error: {}", other),
            },
        })?;

    if raw_page_count == 0 {
        return Err(ConversionError {
            kind: ConversionErrorKind::BackendFailure,
            message: "Generated PDF contains zero pages".to_string(),
        });
    }

    if pdf_bytes.len() < 100 || !pdf_bytes.starts_with(b"%PDF-") {
        return Err(ConversionError {
            kind: ConversionErrorKind::BackendFailure,
            message: "Generated PDF header is corrupt or truncated".to_string(),
        });
    }

    let page_count = u32::try_from(raw_page_count).map_err(|_| ConversionError {
        kind: ConversionErrorKind::BackendFailure,
        message: format!("Page count {} overflows u32", raw_page_count),
    })?;

    let mut warnings = Vec::new();
    if adapt.remapped_cjk_count > 0 {
        if let Some(fb) = fallback_name {
            warnings.push(Diagnostic {
                code: "font.fallback".to_string(),
                message: format!(
                    "Generic CJK fallback active: {} characters mapped to '{}'",
                    adapt.remapped_cjk_count, fb
                ),
            });
        }
    }

    if !adapt.missing_glyphs.is_empty() {
        warnings.push(Diagnostic {
            code: "font.glyph_fallback".to_string(),
            message: format!(
                "Fallback font '{}' lacks {} characters, drawn with another font: {}",
                fallback_name.unwrap_or("fallback font chain"),
                adapt.missing_glyphs.len(),
                describe_chars(&adapt.missing_glyphs)
            ),
        });
    }

    Ok(ConversionOutput {
        pdf: pdf_bytes,
        page_count,
        warnings,
    })
}
