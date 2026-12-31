//! Low-level XML inspection, bracket scanning, attribute manipulation, and text node traversal.
//! License: GPL-3.0-or-later

use quick_xml::events::Event;
use quick_xml::NsReader;

use crate::font::count_cjk_chars;

/// Determines if the given ZIP entry is a Word text-bearing XML part.
pub fn is_text_part(name: &str) -> bool {
    let name = name.as_bytes();
    [
        b"word/document.xml".as_slice(),
        b"word/footnotes.xml",
        b"word/endnotes.xml",
        b"word/comments.xml",
    ]
    .iter()
    .any(|part| name.eq_ignore_ascii_case(part))
        || (name.get(..11).is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case(b"word/header")
                || prefix.eq_ignore_ascii_case(b"word/footer")
        }) && name
            .get(name.len().saturating_sub(4)..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".xml")))
}

/// Find the index of the matching '>' tag closing bracket in `slice`,
/// ignoring any '>' that appear inside quoted attribute strings.
pub fn find_tag_closing_bracket(slice: &str) -> Option<usize> {
    let mut in_quote = None;
    for (i, b) in slice.bytes().enumerate() {
        match b {
            b'"' | b'\'' => {
                if in_quote == Some(b) {
                    in_quote = None;
                } else if in_quote.is_none() {
                    in_quote = Some(b);
                }
            }
            b'>' if in_quote.is_none() => return Some(i),
            _ => {}
        }
    }
    None
}

/// Traverse WordprocessingML text nodes, skipping comments, CDATA,
/// tags, and attribute values, while decoding XML character and predefined entities
/// (e.g., `&#x4E2D;`, `&#20013;`, `&amp;`).
pub fn for_each_xml_text_node<F>(xml: &str, mut f: F)
where
    F: FnMut(&str),
{
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().check_end_names = false;

    let mut in_text_depth: usize = 0;
    let mut text_buf = String::new();

    loop {
        match reader.read_resolved_event() {
            Ok((namespace, Event::Start(e))) => {
                let local = e.local_name();
                if matches!(local.as_ref(), b"t" | b"tblText")
                    && super::namespaces::is_word_name(namespace, e.name().as_ref())
                {
                    in_text_depth += 1;
                }
            }
            Ok((namespace, Event::End(e))) => {
                let local = e.local_name();
                if matches!(local.as_ref(), b"t" | b"tblText")
                    && in_text_depth > 0
                    && super::namespaces::is_word_name(namespace, e.name().as_ref())
                {
                    in_text_depth -= 1;
                    if in_text_depth == 0 && !text_buf.is_empty() {
                        f(&text_buf);
                        text_buf.clear();
                    }
                }
            }
            Ok((_, Event::Text(e))) if in_text_depth > 0 => {
                if let Ok(decoded) = e.xml10_content() {
                    text_buf.push_str(&decoded);
                }
            }
            Ok((_, Event::GeneralRef(e))) if in_text_depth > 0 => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    text_buf.push(ch);
                } else if let Ok(name) = e.decode() {
                    if let Some(resolved) = quick_xml::escape::resolve_predefined_entity(&name) {
                        text_buf.push_str(resolved);
                    }
                }
            }
            Ok((_, Event::CData(_) | Event::Comment(_))) => {
                // Skip CDATA and XML comments
            }
            Ok((_, Event::Eof)) => break,
            Err(_) => break,
            _ => {}
        }
    }

    if !text_buf.is_empty() {
        f(&text_buf);
    }
}

/// Count CJK characters across all decoded text nodes in an XML snippet.
pub fn count_cjk_in_xml_text_nodes(xml: &str) -> usize {
    let mut count = 0;
    for_each_xml_text_node(xml, |text| {
        count += count_cjk_chars(text);
    });
    count
}

#[derive(Debug, Clone, Copy)]
struct AttrSpan {
    ws_start: usize,
    name_start: usize,
    val_start: usize,
    val_end: usize,
    attr_end: usize,
}

fn is_xml_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// Locate an XML attribute within a start/empty tag string while respecting quoted values.
fn find_attribute_span(tag: &str, attr_name: &str) -> Option<AttrSpan> {
    let bytes = tag.as_bytes();
    let mut pos = 0;

    // Skip opening '<tagName' if present
    if bytes.first() == Some(&b'<') {
        pos += 1;
        while pos < bytes.len()
            && !is_xml_ws(bytes[pos])
            && bytes[pos] != b'>'
            && bytes[pos] != b'/'
        {
            pos += 1;
        }
    }

    while pos < bytes.len() {
        let ws_start = pos;
        while pos < bytes.len() && is_xml_ws(bytes[pos]) {
            pos += 1;
        }
        if pos >= bytes.len() || bytes[pos] == b'>' || bytes[pos] == b'/' {
            break;
        }

        let name_start = pos;
        while pos < bytes.len()
            && !is_xml_ws(bytes[pos])
            && bytes[pos] != b'='
            && bytes[pos] != b'>'
            && bytes[pos] != b'/'
        {
            pos += 1;
        }
        let name_end = pos;
        if name_end == name_start {
            pos += 1;
            continue;
        }

        while pos < bytes.len() && is_xml_ws(bytes[pos]) {
            pos += 1;
        }
        if pos >= bytes.len() || bytes[pos] != b'=' {
            continue;
        }
        pos += 1; // skip '='

        while pos < bytes.len() && is_xml_ws(bytes[pos]) {
            pos += 1;
        }
        if pos >= bytes.len() || (bytes[pos] != b'"' && bytes[pos] != b'\'') {
            continue;
        }
        let quote = bytes[pos];
        pos += 1;
        let val_start = pos;
        while pos < bytes.len() && bytes[pos] != quote {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let val_end = pos;
        let attr_end = pos + 1;
        pos = attr_end;

        if &tag[name_start..name_end] == attr_name {
            return Some(AttrSpan {
                ws_start,
                name_start,
                val_start,
                val_end,
                attr_end,
            });
        }
    }

    None
}

/// Extracts the value of an XML attribute in `tag`, if present.
pub fn extract_attribute_value<'a>(tag: &'a str, attr_name: &str) -> Option<&'a str> {
    find_attribute_span(tag, attr_name).map(|s| &tag[s.val_start..s.val_end])
}

/// Escapes string for safe inclusion in XML attribute values.
pub fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Escapes string for safe inclusion in XML element text nodes.
pub fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// Removes all occurrences of `attr_name` from an XML start/empty tag.
pub fn remove_attribute(tag: &str, attr_name: &str) -> String {
    let mut current = tag.to_string();
    while let Some(span) = find_attribute_span(&current, attr_name) {
        let mut next = String::with_capacity(current.len());
        next.push_str(&current[..span.ws_start]);
        next.push_str(&current[span.attr_end..]);
        current = next;
    }
    current
}

/// Updates an existing XML attribute or inserts it before the closing `>` or `/>`.
pub fn update_or_insert_attribute(tag: &str, attr_name: &str, new_value: &str) -> String {
    let escaped_val = escape_xml_attr(new_value);
    let new_value = &escaped_val;

    if let Some(span) = find_attribute_span(tag, attr_name) {
        let mut res = String::with_capacity(tag.len() + attr_name.len() + new_value.len() + 4);
        res.push_str(&tag[..span.name_start]);
        res.push_str(attr_name);
        res.push_str("=\"");
        res.push_str(new_value);
        res.push('"');
        res.push_str(&tag[span.attr_end..]);
        res
    } else {
        let trimmed = tag.trim_end();
        if let Some(stripped) = trimmed.strip_suffix("/>") {
            let prefix = stripped.trim_end();
            let mut res =
                String::with_capacity(prefix.len() + attr_name.len() + new_value.len() + 6);
            res.push_str(prefix);
            res.push(' ');
            res.push_str(attr_name);
            res.push_str("=\"");
            res.push_str(new_value);
            res.push_str("\"/>");
            res
        } else if let Some(stripped) = trimmed.strip_suffix('>') {
            let prefix = stripped.trim_end();
            let mut res =
                String::with_capacity(prefix.len() + attr_name.len() + new_value.len() + 6);
            res.push_str(prefix);
            res.push(' ');
            res.push_str(attr_name);
            res.push_str("=\"");
            res.push_str(new_value);
            res.push_str("\">");
            res
        } else {
            let mut res = String::with_capacity(tag.len() + attr_name.len() + new_value.len() + 5);
            res.push_str(tag);
            res.push(' ');
            res.push_str(attr_name);
            res.push_str("=\"");
            res.push_str(new_value);
            res.push('"');
            res
        }
    }
}
