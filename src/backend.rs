//! WorDF backend dispatch (DOC via rwml DOCX bridge, DOCX via docxide-pdf).
//! License: GPL-3.0-or-later

use crate::docx_adapt::{
    adapt_docx_reporting_missing_glyphs, describe_chars, missing_glyphs_error,
};
use crate::{
    ConversionError, ConversionErrorKind, ConversionOptions, ConversionOutput, Diagnostic,
};

pub fn convert_doc_route_b(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<ConversionOutput, ConversionError> {
    #[cfg(feature = "metadata")]
    let merged_meta = {
        let doc_meta = crate::metadata::doc::extract_doc_metadata(bytes);
        match &options.metadata {
            Some(overrides) => doc_meta.merge_with_overrides(overrides),
            None => doc_meta,
        }
    };

    let document = rwml::Document::open(bytes).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("rwml DOC open error: {:?}", e),
    })?;

    let docx_bytes = rwml::try_write_docx(&document.model()).map_err(|e| ConversionError {
        kind: ConversionErrorKind::BackendFailure,
        message: format!("rwml DOCX bridge export error: {:?}", e),
    })?;

    #[cfg(feature = "metadata")]
    let mut output = {
        let mut opts_with_meta = options.clone();
        opts_with_meta.metadata = if merged_meta.is_empty() {
            None
        } else {
            Some(merged_meta)
        };
        convert_docx_route_c(&docx_bytes, &opts_with_meta)?
    };
    #[cfg(not(feature = "metadata"))]
    let mut output = convert_docx_route_c(&docx_bytes, options)?;

    output.warnings.insert(
        0,
        Diagnostic {
            code: "layout.approximate".to_string(),
            message: "Preview-grade layout via rwml DOCX bridge".to_string(),
        },
    );

    Ok(output)
}

pub fn convert_docx_route_c(
    bytes: &[u8],
    options: &ConversionOptions,
) -> Result<ConversionOutput, ConversionError> {
    let embedded_bytes = crate::font::embedded_cjk_font_bytes();
    if !embedded_bytes.is_empty() {
        docxide_pdf::register_default_embedded_font(
            crate::font::embedded_cjk_font_names(),
            embedded_bytes,
        );
    }

    let mut resolver = options.font_resolver();
    let (mut final_docx, mut cjk_count, mut missing_glyphs) =
        adapt_docx_reporting_missing_glyphs(bytes, &resolver, options.metadata.as_ref())?;

    if !crate::font::has_embedded_cjk_font()
        && cjk_count > 0
        && !resolver.has_fallback()
        && resolver.primary_fallback_name.is_none()
    {
        if let Some((sys_name, sys_bytes)) =
            crate::font::system::discover_system_cjk_fallback_cached()
        {
            let mut reg_names = crate::font::extract_font_family_names(sys_bytes);
            if !reg_names.iter().any(|n| n.eq_ignore_ascii_case(sys_name)) {
                reg_names.insert(0, sys_name.to_string());
            }
            docxide_pdf::register_default_embedded_font(reg_names.clone(), sys_bytes);

            let mut available = resolver.available_fonts.clone();
            for name in &reg_names {
                if !available.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                    available.push(name.clone());
                }
            }

            resolver = crate::font::FontResolver::from_cow(
                resolver.fallback_chain.clone(),
                available,
                Some(sys_name.to_string()),
                Some(std::borrow::Cow::Borrowed(sys_bytes)),
            );

            let (re_docx, re_cjk_count, re_missing_glyphs) =
                adapt_docx_reporting_missing_glyphs(bytes, &resolver, options.metadata.as_ref())?;
            final_docx = re_docx;
            cjk_count = re_cjk_count;
            missing_glyphs = re_missing_glyphs;
        }
    }

    let fallback_name = resolver.primary_fallback_name.as_deref();

    if cjk_count > 0 && fallback_name.is_none() && resolver.fallback_chain.is_empty() {
        return Err(ConversionError {
            kind: ConversionErrorKind::MissingFont,
            message: format!(
                "Document contains {} East Asian characters, but no CJK font is available (built without 'embedded-cjk-font' feature and no fallback font configured).",
                cjk_count
            ),
        });
    }

    #[cfg(not(feature = "pages"))]
    if options.pages.is_some() {
        return Err(ConversionError {
            kind: ConversionErrorKind::UnsupportedCapability,
            message: "Page range selection is disabled in this build (enable the 'pages' feature)."
                .to_string(),
        });
    }

    #[cfg(feature = "pages")]
    let page_filter = options.pages.as_deref();
    #[cfg(not(feature = "pages"))]
    let page_filter: Option<&[usize]> = None;

    let (pdf_bytes, raw_page_count) =
        docxide_pdf::convert_docx_bytes_to_pdf_bytes_requiring_glyphs(
            final_docx.as_ref(),
            page_filter,
            &missing_glyphs,
        )
        .map_err(|e| {
            if let docxide_pdf::Error::MissingGlyphs(ref chars) = e {
                let mut err = missing_glyphs_error(&resolver, chars);
                err.message
                    .push_str("; no other available font has them either");
                return err;
            }
            let msg = format!("docxide-pdf render error: {:?}", e);
            if msg.contains("out of range") {
                ConversionError {
                    kind: ConversionErrorKind::PageOutOfRange,
                    message: msg,
                }
            } else {
                ConversionError {
                    kind: ConversionErrorKind::BackendFailure,
                    message: msg,
                }
            }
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
    if cjk_count > 0 {
        if let Some(fb) = fallback_name {
            warnings.push(Diagnostic {
                code: "font.fallback".to_string(),
                message: format!(
                    "Generic CJK fallback active: {} characters mapped to '{}'",
                    cjk_count, fb
                ),
            });
        }
    }

    if !missing_glyphs.is_empty() {
        warnings.push(Diagnostic {
            code: "font.glyph_fallback".to_string(),
            message: format!(
                "Fallback font '{}' lacks {} characters, drawn with another font: {}",
                fallback_name.unwrap_or("fallback font chain"),
                missing_glyphs.len(),
                describe_chars(&missing_glyphs)
            ),
        });
    }

    Ok(ConversionOutput {
        pdf: pdf_bytes,
        page_count,
        warnings,
    })
}
