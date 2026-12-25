//! DOCX styles.xml parser and document-default CJK font injection.
//! License: GPL-3.0-or-later

use super::xml_util::{
    escape_xml_attr, extract_attribute_value, find_tag_closing_bracket, remove_attribute,
    update_or_insert_attribute,
};

pub fn is_styles_part(name: &str) -> bool {
    name == "word/styles.xml"
}

fn is_tag_boundary(b: u8) -> bool {
    matches!(b, b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
}

/// Find the next occurrence of `<tag_name` outside XML comments and CDATA with a valid tag boundary.
fn find_open_tag(xml: &str, tag_name: &str, from: usize) -> Option<(usize, usize)> {
    let needle = format!("<{}", tag_name);
    let mut cursor = from;

    while cursor < xml.len() {
        let rel_lt = xml[cursor..].find('<')?;
        let pos = cursor + rel_lt;
        let rem = &xml[pos..];

        if let Some(after_comment) = rem.strip_prefix("<!--") {
            let end = after_comment.find("-->")?;
            cursor = pos + 4 + end + 3;
            continue;
        }
        if let Some(after_cdata) = rem.strip_prefix("<![CDATA[") {
            let end = after_cdata.find("]]>")?;
            cursor = pos + 9 + end + 3;
            continue;
        }

        if rem.starts_with(&needle) {
            let after = pos + needle.len();
            if xml
                .as_bytes()
                .get(after)
                .is_some_and(|&b| is_tag_boundary(b))
            {
                if let Some(gt_rel) = find_tag_closing_bracket(&xml[after..]) {
                    return Some((pos, after + gt_rel));
                }
                return None;
            }
        }
        cursor = pos + 1;
    }

    None
}

fn patch_rfonts_tag(
    rf_tag: &str,
    fallback_font: &str,
    available_fonts: &[String],
) -> Option<String> {
    let already_has_cjk = extract_attribute_value(rf_tag, "w:eastAsia")
        .map(|font_name| {
            available_fonts
                .iter()
                .any(|f| f.eq_ignore_ascii_case(font_name))
        })
        .unwrap_or(false);

    if already_has_cjk {
        return None;
    }

    let cleaned = remove_attribute(rf_tag, "w:eastAsiaTheme");
    Some(update_or_insert_attribute(
        &cleaned,
        "w:eastAsia",
        fallback_font,
    ))
}

fn adapt_rpr_container_block(
    block: &str,
    fallback_font: &str,
    available_fonts: &[String],
    is_doc_defaults: bool,
) -> String {
    let escaped_font = escape_xml_attr(fallback_font);

    // 1. Existing <w:rFonts ...>
    if let Some((rf_start, rf_end)) = find_open_tag(block, "w:rFonts", 0) {
        let rf_tag = &block[rf_start..=rf_end];
        if let Some(updated_rf) = patch_rfonts_tag(rf_tag, fallback_font, available_fonts) {
            let mut out = String::with_capacity(block.len() + 64);
            out.push_str(&block[..rf_start]);
            out.push_str(&updated_rf);
            out.push_str(&block[rf_end + 1..]);
            return out;
        }
        return block.to_string();
    }

    // 2. Self-closing <w:rPr .../>
    if let Some((rpr_start, rpr_end)) = find_open_tag(block, "w:rPr", 0) {
        let rpr_tag = &block[rpr_start..=rpr_end];
        if let Some(stripped) = rpr_tag.trim_end().strip_suffix("/>") {
            let open_prefix = stripped.trim_end();
            let mut out = String::with_capacity(block.len() + 64);
            out.push_str(&block[..rpr_start]);
            out.push_str(open_prefix);
            out.push_str(&format!(
                r#"><w:rFonts w:eastAsia="{}"/></w:rPr>"#,
                escaped_font
            ));
            out.push_str(&block[rpr_end + 1..]);
            return out;
        }
    }

    // 3. Paired </w:rPr>
    if let Some(rpr_close) = block.find("</w:rPr>") {
        let mut out = String::with_capacity(block.len() + 64);
        out.push_str(&block[..rpr_close]);
        out.push_str(&format!(r#"<w:rFonts w:eastAsia="{}"/>"#, escaped_font));
        out.push_str(&block[rpr_close..]);
        return out;
    }

    if is_doc_defaults {
        // 4a. Self-closing <w:rPrDefault .../>
        if let Some((rprd_start, rprd_end)) = find_open_tag(block, "w:rPrDefault", 0) {
            let rprd_tag = &block[rprd_start..=rprd_end];
            if let Some(stripped) = rprd_tag.trim_end().strip_suffix("/>") {
                let open_prefix = stripped.trim_end();
                let mut out = String::with_capacity(block.len() + 96);
                out.push_str(&block[..rprd_start]);
                out.push_str(open_prefix);
                out.push_str(&format!(
                    r#"><w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr></w:rPrDefault>"#,
                    escaped_font
                ));
                out.push_str(&block[rprd_end + 1..]);
                return out;
            }
        }
        // 4b. Paired </w:rPrDefault>
        if let Some(rprd_close) = block.find("</w:rPrDefault>") {
            let mut out = String::with_capacity(block.len() + 96);
            out.push_str(&block[..rprd_close]);
            out.push_str(&format!(
                r#"<w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr>"#,
                escaped_font
            ));
            out.push_str(&block[rprd_close..]);
            return out;
        }
        // 4c. Insert <w:rPrDefault> right before </w:docDefaults>
        if let Some(dd_close) = block.rfind("</w:docDefaults>") {
            let mut out = String::with_capacity(block.len() + 128);
            out.push_str(&block[..dd_close]);
            out.push_str(&format!(
                r#"<w:rPrDefault><w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr></w:rPrDefault>"#,
                escaped_font
            ));
            out.push_str(&block[dd_close..]);
            return out;
        }
    } else if let Some(style_close) = block.rfind("</w:style>") {
        let mut out = String::with_capacity(block.len() + 96);
        out.push_str(&block[..style_close]);
        out.push_str(&format!(
            r#"<w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr>"#,
            escaped_font
        ));
        out.push_str(&block[style_close..]);
        return out;
    }

    block.to_string()
}

/// Adapt `word/styles.xml` to ensure document-level default styles (`<w:docDefaults>`,
/// `Normal` style, and localized default paragraph styles with `w:default="1"`)
/// include the CJK fallback font in `w:eastAsia`, stripping `w:eastAsiaTheme` when injecting.
pub fn adapt_styles_xml(
    styles_xml: &str,
    fallback_font: &str,
    available_fonts: &[String],
) -> String {
    let escaped_font = escape_xml_attr(fallback_font);
    let mut result = styles_xml.to_string();

    // 1. Handle <w:docDefaults> (paired or self-closing) or insert inside <w:styles>
    if let Some((dd_start, dd_open_end)) = find_open_tag(&result, "w:docDefaults", 0) {
        let open_tag = &result[dd_start..=dd_open_end];
        if let Some(stripped) = open_tag.trim_end().strip_suffix("/>") {
            let open_prefix = stripped.trim_end();
            let mut new_xml = String::with_capacity(result.len() + 128);
            new_xml.push_str(&result[..dd_start]);
            new_xml.push_str(open_prefix);
            new_xml.push_str(&format!(
                r#"><w:rPrDefault><w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr></w:rPrDefault></w:docDefaults>"#,
                escaped_font
            ));
            new_xml.push_str(&result[dd_open_end + 1..]);
            result = new_xml;
        } else if let Some(dd_close_rel) = result[dd_open_end + 1..].find("</w:docDefaults>") {
            let dd_end = dd_open_end + 1 + dd_close_rel + "</w:docDefaults>".len();
            let dd_block = &result[dd_start..dd_end];
            let adapted_dd =
                adapt_rpr_container_block(dd_block, fallback_font, available_fonts, true);
            if adapted_dd != dd_block {
                let mut new_xml = String::with_capacity(result.len() + 128);
                new_xml.push_str(&result[..dd_start]);
                new_xml.push_str(&adapted_dd);
                new_xml.push_str(&result[dd_end..]);
                result = new_xml;
            }
        }
    } else if let Some((styles_start, styles_tag_end)) = find_open_tag(&result, "w:styles", 0) {
        let styles_tag = &result[styles_start..=styles_tag_end];
        let doc_defaults_snippet = format!(
            r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr></w:rPrDefault></w:docDefaults>"#,
            escaped_font
        );
        if let Some(stripped) = styles_tag.trim_end().strip_suffix("/>") {
            // Expand self-closing <w:styles .../>
            let open_prefix = stripped.trim_end();
            let mut new_xml = String::with_capacity(result.len() + doc_defaults_snippet.len() + 16);
            new_xml.push_str(&result[..styles_start]);
            new_xml.push_str(open_prefix);
            new_xml.push('>');
            new_xml.push_str(&doc_defaults_snippet);
            new_xml.push_str("</w:styles>");
            new_xml.push_str(&result[styles_tag_end + 1..]);
            result = new_xml;
        } else {
            let mut new_xml = String::with_capacity(result.len() + doc_defaults_snippet.len() + 8);
            new_xml.push_str(&result[..=styles_tag_end]);
            new_xml.push_str(&doc_defaults_snippet);
            new_xml.push_str(&result[styles_tag_end + 1..]);
            result = new_xml;
        }
    }

    // 2. Handle Normal style (`w:styleId="Normal"`) and localized default paragraph styles
    // (`w:type="paragraph"` + `w:default="1"` or `w:default="true"`), supporting single & double quotes.
    let mut out = String::with_capacity(result.len() + 128);
    let mut cursor = 0;

    while let Some((style_start, open_end)) = find_open_tag(&result, "w:style", cursor) {
        let open_tag = &result[style_start..=open_end];
        if open_tag.trim_end().ends_with("/>") {
            out.push_str(&result[cursor..=open_end]);
            cursor = open_end + 1;
            continue;
        }

        let Some(close_rel) = result[open_end + 1..].find("</w:style>") else {
            break;
        };
        let style_end = open_end + 1 + close_rel + "</w:style>".len();

        let is_normal = extract_attribute_value(open_tag, "w:styleId") == Some("Normal");
        let is_default_paragraph = extract_attribute_value(open_tag, "w:type") == Some("paragraph")
            && matches!(
                extract_attribute_value(open_tag, "w:default"),
                Some("1" | "true")
            );

        out.push_str(&result[cursor..style_start]);
        let style_block = &result[style_start..style_end];
        if is_normal || is_default_paragraph {
            let adapted_style =
                adapt_rpr_container_block(style_block, fallback_font, available_fonts, false);
            out.push_str(&adapted_style);
        } else {
            out.push_str(style_block);
        }
        cursor = style_end;
    }

    out.push_str(&result[cursor..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_adapt_styles_inject_doc_defaults_when_missing() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"></w:styles>"#;
        let adapted = adapt_styles_xml(styles, "LXGW WenKai Lite", &[]);
        assert!(adapted.contains(r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:eastAsia="LXGW WenKai Lite"/></w:rPr></w:rPrDefault></w:docDefaults>"#));
    }

    #[test]
    fn test_adapt_styles_self_closing_styles_tag() {
        let styles = r#"<?xml version="1.0" encoding="UTF-8"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#;
        let adapted = adapt_styles_xml(styles, "LXGW WenKai Lite", &[]);
        assert!(adapted.contains(r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:eastAsia="LXGW WenKai Lite"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#));
        assert!(!adapted.contains("/></w:styles>"));
    }

    #[test]
    fn test_adapt_styles_self_closing_rpr_in_doc_defaults() {
        let styles = r#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr/></w:rPrDefault></w:docDefaults></w:styles>"#;
        let adapted = adapt_styles_xml(styles, "SimSun", &[]);
        assert!(adapted.contains(r#"<w:rPr><w:rFonts w:eastAsia="SimSun"/></w:rPr>"#));
    }

    #[test]
    fn test_adapt_styles_localized_default_paragraph_and_strip_theme() {
        let styles = r#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:eastAsiaTheme="minorEastAsia"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type='paragraph' w:default='1' w:styleId='a'><w:rPr><w:rFonts w:ascii='Calibri' w:eastAsiaTheme='majorEastAsia'/></w:rPr></w:style></w:styles>"#;
        let adapted = adapt_styles_xml(styles, "SimSun", &[]);
        assert!(!adapted.contains("w:eastAsiaTheme"));
        assert_eq!(adapted.matches(r#"w:eastAsia="SimSun""#).count(), 2);
    }

    #[test]
    fn test_adapt_styles_update_existing_rfonts_preserving_ascii() {
        let styles = r#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#;
        let adapted = adapt_styles_xml(styles, "SimSun", &[]);
        assert!(
            adapted.contains(r#"w:ascii="Calibri""#),
            "West-European font must be preserved"
        );
        assert!(
            adapted.contains(r#"w:eastAsia="SimSun""#),
            "East Asian font must be injected"
        );
    }

    #[test]
    fn test_adapt_styles_not_skipped_by_available_western_font() {
        let styles = r#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#;
        let available = vec!["Calibri".to_string(), "Arial".to_string()];
        let adapted = adapt_styles_xml(styles, "SimSun", &available);
        assert!(adapted.contains(r#"w:eastAsia="SimSun""#));
    }

    #[test]
    fn test_adapt_styles_skip_when_available_font_already_present() {
        let styles = r#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:eastAsia="SimHei"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#;
        let available = vec!["SimHei".to_string()];
        let adapted = adapt_styles_xml(styles, "SimSun", &available);
        assert_eq!(
            adapted, styles,
            "Must not overwrite existing available Chinese font"
        );
    }
}
