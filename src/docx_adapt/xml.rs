//! DOCX XML text run adaptation and CJK font injection.
//! License: GPL-3.0-or-later

use std::collections::HashSet;

pub use super::xml_util::{
    count_cjk_in_xml_text_nodes, escape_xml_attr, escape_xml_text, extract_attribute_value,
    find_tag_closing_bracket, for_each_xml_text_node, is_text_part, remove_attribute,
    update_or_insert_attribute,
};
use crate::font::{count_cjk_chars, is_cjk_char, FontResolver};

fn is_tag_boundary(b: u8) -> bool {
    matches!(b, b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
}

/// Find the matching balanced `</w:r>` for an open `<w:r ...>` whose body starts at `body_start`,
/// skipping comments, CDATA, and properly counting nested `<w:r>` / `</w:r>` depth.
/// Returns `Some((close_start, close_end_after_gt))`.
fn find_matching_run_end(xml: &str, body_start: usize) -> Option<(usize, usize)> {
    let mut depth: usize = 1;
    let mut cursor = body_start;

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

        if rem.starts_with("<w:r") {
            let after = pos + 4;
            if xml
                .as_bytes()
                .get(after)
                .is_some_and(|&b| is_tag_boundary(b))
            {
                let gt_rel = find_tag_closing_bracket(&xml[after..])?;
                let abs_gt = after + gt_rel;
                let tag = &xml[pos..=abs_gt];
                if !tag.trim_end().ends_with("/>") {
                    depth += 1;
                }
                cursor = abs_gt + 1;
                continue;
            }
        } else if rem.starts_with("</w:r") {
            let mut check = pos + 5;
            while check < xml.len() && matches!(xml.as_bytes()[check], b' ' | b'\t' | b'\r' | b'\n')
            {
                check += 1;
            }
            if xml.as_bytes().get(check) == Some(&b'>') {
                depth -= 1;
                if depth == 0 {
                    return Some((pos, check + 1));
                }
                cursor = check + 1;
                continue;
            }
        }

        cursor = pos + 1;
    }

    None
}

/// Find the next `<w:r` opening tag outside comments and CDATA.
/// Returns `Some((r_start, open_tag_end_inclusive, is_self_closing))`.
fn find_next_run_open(xml: &str, from: usize) -> Option<(usize, usize, bool)> {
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

        if rem.starts_with("<w:r") {
            let after = pos + 4;
            if xml
                .as_bytes()
                .get(after)
                .is_some_and(|&b| is_tag_boundary(b))
            {
                let gt_rel = find_tag_closing_bracket(&xml[after..])?;
                let abs_gt = after + gt_rel;
                let is_self_closing = xml[pos..=abs_gt].trim_end().ends_with("/>");
                return Some((pos, abs_gt, is_self_closing));
            }
        }

        cursor = pos + 1;
    }
    None
}

/// Returns true if `run_inner` contains any nested `<w:r` element (outside comments/CDATA).
fn contains_nested_run(run_inner: &str) -> bool {
    find_next_run_open(run_inner, 0).is_some()
}

/// Extracts decoded text from `<w:t>` and `<w:tblText>` elements directly belonging to
/// `run_inner`, excluding any nested `<w:r>...</w:r>` blocks, comments, CDATA, and attributes.
fn extract_direct_run_text(run_inner: &str) -> String {
    let mut out = String::new();
    let mut cursor = 0;

    while cursor < run_inner.len() {
        let Some((nested_start, nested_open_end, is_self_closing)) =
            find_next_run_open(run_inner, cursor)
        else {
            for_each_xml_text_node(&run_inner[cursor..], |t| out.push_str(t));
            break;
        };

        if nested_start > cursor {
            for_each_xml_text_node(&run_inner[cursor..nested_start], |t| out.push_str(t));
        }

        if is_self_closing {
            cursor = nested_open_end + 1;
        } else if let Some((_, nested_end)) = find_matching_run_end(run_inner, nested_open_end + 1)
        {
            cursor = nested_end;
        } else {
            break;
        }
    }

    out
}

/// Finds a direct child tag span `<tag_name ...>` (or `<tag_name ...>...</tag_name>`) inside
/// `run_inner` outside comments, CDATA, and nested `<w:r>...</w:r>`.
fn find_direct_tag_in_run(run_inner: &str, tag_name: &str, paired: bool) -> Option<(usize, usize)> {
    let open_needle = format!("<{}", tag_name);
    let close_needle = format!("</{}>", tag_name);
    let mut cursor = 0;

    while cursor < run_inner.len() {
        let rel_lt = run_inner[cursor..].find('<')?;
        let pos = cursor + rel_lt;
        let rem = &run_inner[pos..];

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
        // Skip nested <w:r>...</w:r>
        if rem.starts_with("<w:r") {
            let after = pos + 4;
            if run_inner
                .as_bytes()
                .get(after)
                .is_some_and(|&b| is_tag_boundary(b))
            {
                if let Some(gt_rel) = find_tag_closing_bracket(&run_inner[after..]) {
                    let abs_gt = after + gt_rel;
                    if run_inner[pos..=abs_gt].trim_end().ends_with("/>") {
                        cursor = abs_gt + 1;
                        continue;
                    }
                    if let Some((_, nested_end)) = find_matching_run_end(run_inner, abs_gt + 1) {
                        cursor = nested_end;
                        continue;
                    }
                }
                return None;
            }
        }

        if rem.starts_with(&open_needle) {
            let after = pos + open_needle.len();
            if run_inner
                .as_bytes()
                .get(after)
                .is_some_and(|&b| is_tag_boundary(b))
            {
                let gt_rel = find_tag_closing_bracket(&run_inner[after..])?;
                let abs_gt = after + gt_rel;
                if !paired || run_inner[pos..=abs_gt].trim_end().ends_with("/>") {
                    return Some((pos, abs_gt + 1));
                }
                let close_rel = run_inner[abs_gt + 1..].find(&close_needle)?;
                return Some((pos, abs_gt + 1 + close_rel + close_needle.len()));
            }
        }

        cursor = pos + 1;
    }

    None
}

/// Checks whether the run's own `<w:rFonts>` already declares a `w:eastAsia` font
/// present in `available_fonts`.
fn run_has_available_east_asia_font(run_inner: &str, available_fonts: &[String]) -> bool {
    let rfonts_slice =
        if let Some((rpr_s, rpr_e)) = find_direct_tag_in_run(run_inner, "w:rPr", true) {
            let rpr = &run_inner[rpr_s..rpr_e];
            find_direct_tag_in_run(rpr, "w:rFonts", false).map(|(s, e)| &rpr[s..e])
        } else {
            find_direct_tag_in_run(run_inner, "w:rFonts", false).map(|(s, e)| &run_inner[s..e])
        };

    rfonts_slice
        .and_then(|tag| extract_attribute_value(tag, "w:eastAsia"))
        .map(|font_name| {
            available_fonts
                .iter()
                .any(|f| f.eq_ignore_ascii_case(font_name))
        })
        .unwrap_or(false)
}

/// Builds or updates a `<w:rPr>...</w:rPr>` block with `w:eastAsia` set to `fallback_font`
/// and any `w:eastAsiaTheme` attribute removed.
fn build_rpr_with_east_asia(rpr_opt: Option<&str>, fallback_font: &str) -> String {
    let escaped_font = escape_xml_attr(fallback_font);
    let Some(rpr) = rpr_opt else {
        return format!(
            r#"<w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr>"#,
            escaped_font
        );
    };

    if let Some((rf_s, rf_e)) = find_direct_tag_in_run(rpr, "w:rFonts", false) {
        let rf_tag = &rpr[rf_s..rf_e];
        let cleaned = remove_attribute(rf_tag, "w:eastAsiaTheme");
        let updated = update_or_insert_attribute(&cleaned, "w:eastAsia", fallback_font);
        let mut out = String::with_capacity(rpr.len() + 64);
        out.push_str(&rpr[..rf_s]);
        out.push_str(&updated);
        out.push_str(&rpr[rf_e..]);
        return out;
    }

    if let Some(stripped) = rpr.trim_end().strip_suffix("/>") {
        let open_prefix = stripped.trim_end();
        return format!(
            r#"{}><w:rFonts w:eastAsia="{}"/></w:rPr>"#,
            open_prefix, escaped_font
        );
    }

    if let Some(rpr_end) = rpr.rfind("</w:rPr>") {
        let mut out = String::with_capacity(rpr.len() + 64);
        out.push_str(&rpr[..rpr_end]);
        out.push_str(&format!(r#"<w:rFonts w:eastAsia="{}"/>"#, escaped_font));
        out.push_str(&rpr[rpr_end..]);
        return out;
    }

    rpr.to_string()
}

/// Injects or updates `w:eastAsia="fallback_font"` in a `<w:r>...</w:r>` XML run slice,
/// stripping `w:eastAsiaTheme` whenever `w:eastAsia` is set/updated.
pub fn adapt_run_xml(run_xml: &str, fallback_font: &str, available_fonts: &[String]) -> String {
    let mut has_cjk = false;
    for_each_xml_text_node(run_xml, |text| {
        if !has_cjk && count_cjk_chars(text) > 0 {
            has_cjk = true;
        }
    });

    if !has_cjk {
        return run_xml.to_string();
    }

    adapt_run_xml_prescanned(run_xml, fallback_font, available_fonts)
}

/// Injects or updates `w:eastAsia` (and strips `w:eastAsiaTheme`) on the run's own properties,
/// assuming CJK characters have already been identified in its direct text nodes.
fn adapt_run_xml_prescanned(
    run_xml: &str,
    fallback_font: &str,
    available_fonts: &[String],
) -> String {
    let Some(r_tag_end) = find_tag_closing_bracket(run_xml) else {
        return run_xml.to_string();
    };
    let open_tag = &run_xml[..=r_tag_end];
    let after_open = &run_xml[r_tag_end + 1..];
    let Some(close_pos) = after_open.rfind("</w:r>") else {
        return run_xml.to_string();
    };
    let run_inner = &after_open[..close_pos];
    let close_tail = &after_open[close_pos..];

    if run_has_available_east_asia_font(run_inner, available_fonts) {
        return run_xml.to_string();
    }

    // 1. Direct <w:rPr>...</w:rPr> or <w:rPr .../>
    if let Some((rpr_s, rpr_e)) = find_direct_tag_in_run(run_inner, "w:rPr", true) {
        let new_rpr = build_rpr_with_east_asia(Some(&run_inner[rpr_s..rpr_e]), fallback_font);
        let mut out = String::with_capacity(run_xml.len() + 64);
        out.push_str(open_tag);
        out.push_str(&run_inner[..rpr_s]);
        out.push_str(&new_rpr);
        out.push_str(&run_inner[rpr_e..]);
        out.push_str(close_tail);
        return out;
    }

    // 2. Direct <w:rFonts .../> without enclosing <w:rPr>
    if let Some((rf_s, rf_e)) = find_direct_tag_in_run(run_inner, "w:rFonts", false) {
        let rf_tag = &run_inner[rf_s..rf_e];
        let cleaned = remove_attribute(rf_tag, "w:eastAsiaTheme");
        let updated = update_or_insert_attribute(&cleaned, "w:eastAsia", fallback_font);
        let mut out = String::with_capacity(run_xml.len() + 64);
        out.push_str(open_tag);
        out.push_str(&run_inner[..rf_s]);
        out.push_str(&updated);
        out.push_str(&run_inner[rf_e..]);
        out.push_str(close_tail);
        return out;
    }

    // 3. No <w:rPr> or <w:rFonts>: insert <w:rPr><w:rFonts .../></w:rPr> right after <w:r ...>
    let new_rpr = build_rpr_with_east_asia(None, fallback_font);
    let mut out = String::with_capacity(run_xml.len() + new_rpr.len() + 8);
    out.push_str(open_tag);
    out.push_str(&new_rpr);
    out.push_str(run_inner);
    out.push_str(close_tail);
    out
}

/// Attempts to split a simple `<w:r>` (with no nested `<w:r>`) into consecutive `<w:r>` runs
/// when its CJK characters require multiple distinct fonts from `resolver`.
fn try_split_simple_run(
    open_tag: &str,
    run_inner: &str,
    direct_text: &str,
    resolver: &FontResolver,
    default_font: &str,
) -> Option<String> {
    let mut distinct_fonts: Vec<&str> = Vec::new();
    for ch in direct_text.chars() {
        if is_cjk_char(ch) {
            if let Some(font) = resolver.resolve_glyph(ch) {
                if !distinct_fonts.contains(&font) {
                    distinct_fonts.push(font);
                }
            }
        }
    }
    if distinct_fonts.len() <= 1 {
        return None;
    }

    let rpr_span = find_direct_tag_in_run(run_inner, "w:rPr", true);
    let rpr_str_opt = rpr_span.map(|(s, e)| &run_inner[s..e]);

    // Build body excluding <w:rPr>
    let body = if let Some((s, e)) = rpr_span {
        let mut b = String::with_capacity(run_inner.len());
        b.push_str(&run_inner[..s]);
        b.push_str(&run_inner[e..]);
        b
    } else {
        // If there is a bare <w:rFonts> without <w:rPr>, avoid splitting to prevent malformed XML
        if find_direct_tag_in_run(run_inner, "w:rFonts", false).is_some() {
            return None;
        }
        run_inner.to_string()
    };

    let mut out = String::with_capacity(run_inner.len() * 2 + 128);
    let mut cursor = 0;
    let mut emitted_any = false;

    while cursor < body.len() {
        let Some((t_start, t_end)) = find_direct_tag_in_run(&body[cursor..], "w:t", true) else {
            let tail = &body[cursor..];
            if !tail.trim().is_empty() {
                out.push_str(open_tag);
                if let Some(rpr) = rpr_str_opt {
                    out.push_str(rpr);
                }
                out.push_str(tail);
                out.push_str("</w:r>");
                emitted_any = true;
            }
            break;
        };

        let abs_t_start = cursor + t_start;
        let abs_t_end = cursor + t_end;

        if abs_t_start > cursor {
            let between = &body[cursor..abs_t_start];
            if !between.trim().is_empty() {
                out.push_str(open_tag);
                if let Some(rpr) = rpr_str_opt {
                    out.push_str(rpr);
                }
                out.push_str(between);
                out.push_str("</w:r>");
                emitted_any = true;
            }
        }

        let t_slice = &body[abs_t_start..abs_t_end];
        let t_open_end = find_tag_closing_bracket(t_slice)?;
        let t_open_tag = &t_slice[..=t_open_end];
        if t_open_tag.trim_end().ends_with("/>") {
            out.push_str(open_tag);
            if let Some(rpr) = rpr_str_opt {
                out.push_str(rpr);
            }
            out.push_str(t_slice);
            out.push_str("</w:r>");
            emitted_any = true;
            cursor = abs_t_end;
            continue;
        }

        let mut decoded_t = String::new();
        for_each_xml_text_node(t_slice, |txt| decoded_t.push_str(txt));

        if decoded_t.is_empty() {
            out.push_str(open_tag);
            if let Some(rpr) = rpr_str_opt {
                out.push_str(rpr);
            }
            out.push_str(t_slice);
            out.push_str("</w:r>");
            emitted_any = true;
            cursor = abs_t_end;
            continue;
        }

        let first_font = decoded_t
            .chars()
            .filter(|&c| is_cjk_char(c))
            .find_map(|c| resolver.resolve_glyph(c))
            .unwrap_or(distinct_fonts[0]);

        let mut segments: Vec<(String, &str)> = Vec::new();
        let mut current_font = first_font;
        let mut current_text = String::new();

        for ch in decoded_t.chars() {
            if is_cjk_char(ch) {
                let ch_font = resolver
                    .resolve_font_for_char(ch, Some(default_font))
                    .unwrap_or(default_font);
                if ch_font != current_font && !current_text.is_empty() {
                    segments.push((std::mem::take(&mut current_text), current_font));
                }
                current_font = ch_font;
            }
            current_text.push(ch);
        }
        if !current_text.is_empty() {
            segments.push((current_text, current_font));
        }

        let preserved_t_open = if extract_attribute_value(t_open_tag, "xml:space").is_none() {
            update_or_insert_attribute(t_open_tag, "xml:space", "preserve")
        } else {
            t_open_tag.to_string()
        };

        for (seg_text, seg_font) in segments {
            let seg_rpr = build_rpr_with_east_asia(rpr_str_opt, seg_font);
            out.push_str(open_tag);
            out.push_str(&seg_rpr);
            out.push_str(&preserved_t_open);
            out.push_str(&escape_xml_text(&seg_text));
            out.push_str("</w:t></w:r>");
            emitted_any = true;
        }

        cursor = abs_t_end;
    }

    if emitted_any {
        Some(out)
    } else {
        None
    }
}

/// Adapts all runs in a document XML string for CJK fonts using a unified `FontResolver`.
/// Returns `(adapted_xml, total_cjk_count, remapped_cjk_count)`.
pub fn adapt_xml_text_with_resolver_detailed(
    xml: &str,
    resolver: &FontResolver,
) -> (String, usize, usize) {
    let mut out = String::with_capacity(xml.len() + 1024);
    let mut total_cjk = 0;
    let mut remapped_cjk = 0;
    let mut cursor = 0;

    let default_fallback = resolver
        .effective_fallback_name()
        .unwrap_or(crate::font::EMBEDDED_CJK_FONT_NAME);

    while cursor < xml.len() {
        let Some((abs_r_start, abs_tag_end, is_self_closing)) = find_next_run_open(xml, cursor)
        else {
            break;
        };

        if is_self_closing {
            out.push_str(&xml[cursor..=abs_tag_end]);
            cursor = abs_tag_end + 1;
            continue;
        }

        let Some((close_start, abs_r_end)) = find_matching_run_end(xml, abs_tag_end + 1) else {
            out.push_str(&xml[cursor..]);
            return (out, total_cjk, remapped_cjk);
        };

        out.push_str(&xml[cursor..abs_r_start]);

        let open_tag = &xml[abs_r_start..=abs_tag_end];
        let run_inner = &xml[abs_tag_end + 1..close_start];
        let run_slice = &xml[abs_r_start..abs_r_end];

        if contains_nested_run(run_inner) {
            // Recursively adapt nested <w:r> elements (e.g. inside <w:drawing> / <w:ruby>)
            let (adapted_inner, nested_total, nested_remapped) =
                adapt_xml_text_with_resolver_detailed(run_inner, resolver);
            total_cjk += nested_total;
            remapped_cjk += nested_remapped;

            // Check any direct <w:t> belonging to the outer run itself
            let direct_text = extract_direct_run_text(run_inner);
            let direct_cjk = count_cjk_chars(&direct_text);
            total_cjk += direct_cjk;

            let rebuilt_outer = format!("{}{}</w:r>", open_tag, adapted_inner);
            if direct_cjk > 0
                && !run_has_available_east_asia_font(&adapted_inner, &resolver.available_fonts)
            {
                let chosen_font =
                    resolver.resolve_font_for_run(&direct_text, Some(default_fallback));
                let font_name = chosen_font.as_deref().unwrap_or(default_fallback);
                let adapted_outer =
                    adapt_run_xml_prescanned(&rebuilt_outer, font_name, &resolver.available_fonts);
                remapped_cjk += direct_cjk;
                out.push_str(&adapted_outer);
            } else {
                out.push_str(&rebuilt_outer);
            }
        } else {
            let direct_text = extract_direct_run_text(run_inner);
            let run_cjk = count_cjk_chars(&direct_text);
            total_cjk += run_cjk;

            if run_cjk > 0 {
                if run_has_available_east_asia_font(run_inner, &resolver.available_fonts) {
                    out.push_str(run_slice);
                } else if let Some(split_runs) = try_split_simple_run(
                    open_tag,
                    run_inner,
                    &direct_text,
                    resolver,
                    default_fallback,
                ) {
                    remapped_cjk += run_cjk;
                    out.push_str(&split_runs);
                } else {
                    let chosen_font =
                        resolver.resolve_font_for_run(&direct_text, Some(default_fallback));
                    let font_name = chosen_font.as_deref().unwrap_or(default_fallback);
                    let adapted =
                        adapt_run_xml_prescanned(run_slice, font_name, &resolver.available_fonts);
                    remapped_cjk += run_cjk;
                    out.push_str(&adapted);
                }
            } else {
                out.push_str(run_slice);
            }
        }

        cursor = abs_r_end;
    }

    out.push_str(&xml[cursor..]);
    (out, total_cjk, remapped_cjk)
}

/// Adapts all runs in a document XML string for CJK fonts using a unified `FontResolver`.
pub fn adapt_xml_text_with_resolver(xml: &str, resolver: &FontResolver) -> (String, usize) {
    let (adapted, total_cjk, _) = adapt_xml_text_with_resolver_detailed(xml, resolver);
    (adapted, total_cjk)
}

/// Adapts all runs in a document XML string for CJK fonts, skipping comments and CDATA.
pub fn adapt_xml_text(
    xml: &str,
    fallback_font: &str,
    available_fonts: &[String],
) -> (String, usize) {
    let resolver = FontResolver::new(
        crate::font::FontFallbackChain::new(),
        available_fonts.to_vec(),
        Some(fallback_font.to_string()),
        None,
    );
    adapt_xml_text_with_resolver(xml, &resolver)
}

/// Inspects an XML part run-by-run and accumulates:
/// - `total_cjk`: total East Asian characters across decoded text nodes
/// - `remapped_cjk`: East Asian characters in runs whose declared `w:eastAsia` is not available
/// - `missing_glyphs`: unique unmapped CJK characters lacking coverage (or all unmapped CJK chars
///   when `include_all_when_no_fallback` is true, e.g., Lite builds in analyze mode).
pub fn analyze_xml_cjk_runs(
    xml: &str,
    resolver: &FontResolver,
    include_all_when_no_fallback: bool,
    checked_chars: &mut HashSet<char>,
    missing_glyphs: &mut Vec<char>,
) -> (usize, usize) {
    let mut total_cjk = 0;
    let mut remapped_cjk = 0;
    scan_xml_runs_inner(
        xml,
        resolver,
        include_all_when_no_fallback,
        false,
        checked_chars,
        missing_glyphs,
        &mut total_cjk,
        &mut remapped_cjk,
    );
    (total_cjk, remapped_cjk)
}

/// Convenience helper returning unique missing glyphs across runs in `xml` whose declared
/// `w:eastAsia` font is not in `resolver.available_fonts`.
pub fn find_missing_glyphs_in_xml(
    xml: &str,
    resolver: &FontResolver,
    include_all_when_no_fallback: bool,
) -> Vec<char> {
    if !resolver.has_fallback() && !include_all_when_no_fallback {
        return Vec::new();
    }
    let mut checked = HashSet::new();
    let mut missing = Vec::new();
    analyze_xml_cjk_runs(
        xml,
        resolver,
        include_all_when_no_fallback,
        &mut checked,
        &mut missing,
    );
    missing
}

#[allow(clippy::too_many_arguments)]
fn scan_xml_runs_inner(
    xml: &str,
    resolver: &FontResolver,
    include_all_when_no_fallback: bool,
    only_runs: bool,
    checked_chars: &mut HashSet<char>,
    missing_glyphs: &mut Vec<char>,
    total_cjk: &mut usize,
    remapped_cjk: &mut usize,
) {
    let check_unmapped_text = |text: &str,
                               checked: &mut HashSet<char>,
                               missing: &mut Vec<char>,
                               total: &mut usize,
                               remapped: &mut usize| {
        let count = count_cjk_chars(text);
        if count == 0 {
            return;
        }
        *total += count;
        *remapped += count;
        for c in text.chars() {
            if is_cjk_char(c) && checked.insert(c) {
                if resolver.has_fallback() {
                    if !resolver.is_char_covered(c) {
                        missing.push(c);
                    }
                } else if include_all_when_no_fallback {
                    missing.push(c);
                }
            }
        }
    };

    let mut cursor = 0;
    while cursor < xml.len() {
        let Some((abs_r_start, abs_tag_end, is_self_closing)) = find_next_run_open(xml, cursor)
        else {
            if !only_runs && cursor < xml.len() {
                for_each_xml_text_node(&xml[cursor..], |text| {
                    check_unmapped_text(
                        text,
                        checked_chars,
                        missing_glyphs,
                        total_cjk,
                        remapped_cjk,
                    );
                });
            }
            break;
        };

        if !only_runs && abs_r_start > cursor {
            for_each_xml_text_node(&xml[cursor..abs_r_start], |text| {
                check_unmapped_text(text, checked_chars, missing_glyphs, total_cjk, remapped_cjk);
            });
        }

        if is_self_closing {
            cursor = abs_tag_end + 1;
            continue;
        }

        let Some((close_start, abs_r_end)) = find_matching_run_end(xml, abs_tag_end + 1) else {
            break;
        };

        let run_inner = &xml[abs_tag_end + 1..close_start];
        let direct_text = extract_direct_run_text(run_inner);
        let direct_cjk = count_cjk_chars(&direct_text);
        if direct_cjk > 0 {
            if run_has_available_east_asia_font(run_inner, &resolver.available_fonts) {
                *total_cjk += direct_cjk;
            } else {
                check_unmapped_text(
                    &direct_text,
                    checked_chars,
                    missing_glyphs,
                    total_cjk,
                    remapped_cjk,
                );
            }
        }

        if contains_nested_run(run_inner) {
            scan_xml_runs_inner(
                run_inner,
                resolver,
                include_all_when_no_fallback,
                true,
                checked_chars,
                missing_glyphs,
                total_cjk,
                remapped_cjk,
            );
        }

        cursor = abs_r_end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_skip_xml_comment_containing_fake_run() {
        let xml =
            r#"<w:p><!-- <w:r><w:t>注释中的中文</w:t></w:r> --><w:r><w:t>正文</w:t></w:r></w:p>"#;
        let (adapted, count) = adapt_xml_text(xml, "SimSun", &[]);
        assert_eq!(
            count, 2,
            "Only real run text should be counted, not comments"
        );
        assert!(adapted.contains("<!-- <w:r><w:t>注释中的中文</w:t></w:r> -->"));
        assert!(
            adapted.contains(r#"<w:rPr><w:rFonts w:eastAsia="SimSun"/></w:rPr><w:t>正文</w:t>"#)
        );
    }

    #[test]
    fn test_single_quoted_and_spaced_attributes_no_panic() {
        let run = "<w:r><w:rFonts w:ascii='Calibri' w:eastAsia = 'OldFont' /><w:t>测试</w:t></w:r>";
        let adapted = adapt_run_xml(run, "SimSun", &[]);
        assert!(
            adapted.contains(r#"w:eastAsia="SimSun""#)
                || adapted.contains(r#"w:eastAsia = 'SimSun'"#)
        );
        assert!(!adapted.contains("OldFont"));
    }

    #[test]
    fn test_self_closing_rpr_with_trailing_spaces() {
        let run = "<w:r><w:rPr   /><w:t>测试空格自闭合</w:t></w:r>";
        let adapted = adapt_run_xml(run, "SimSun", &[]);
        assert!(adapted.contains(r#"<w:rPr><w:rFonts w:eastAsia="SimSun"/></w:rPr>"#));
    }

    #[test]
    fn test_attribute_value_with_bracket_no_confusion() {
        let slice = r#" attr="a>b">rest"#;
        assert_eq!(find_tag_closing_bracket(slice), Some(11));
    }

    #[test]
    fn test_run_with_available_western_font_does_not_skip_cjk_fallback() {
        let run = r#"<w:r><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial"/></w:rPr><w:t>中文测试</w:t></w:r>"#;
        let available = vec!["Arial".to_string()];
        let adapted = adapt_run_xml(run, "SimSun", &available);
        assert!(
            adapted.contains(r#"w:eastAsia="SimSun""#),
            "Must inject East Asian fallback even if Arial is available"
        );
        assert!(
            adapted.contains(r#"w:ascii="Arial""#),
            "Must preserve original western font"
        );
    }

    #[test]
    fn test_font_name_with_quotes_properly_escaped() {
        let run = r#"<w:r><w:t>中文</w:t></w:r>"#;
        let adapted = adapt_run_xml(run, "Font\" style=\"injection", &[]);
        assert!(adapted.contains(r#"&quot;"#));
        assert!(!adapted.contains(r#"Font" style"#));
    }
}
