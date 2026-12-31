//! Namespace resolution for WordprocessingML text and property edits.

use std::borrow::Cow;

use quick_xml::events::Event;
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::{NsReader, Reader};

const WORD_NS: &[u8] = b"http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const STRICT_WORD_NS: &[u8] = b"http://purl.oclc.org/ooxml/wordprocessingml/main";
const STRICT_WORD_DECLARATION: &str =
    r#" xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main""#;
const WORD_DECLARATION: &str =
    r#" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

pub(super) fn is_word_name(resolved: ResolveResult<'_>, name: &[u8]) -> bool {
    match resolved {
        ResolveResult::Bound(Namespace(uri)) => matches!(uri, WORD_NS | STRICT_WORD_NS),
        // Public XML helpers also accept snippets cut from a Word part.
        ResolveResult::Unknown(prefix) => prefix.as_slice() == b"w",
        ResolveResult::Unbound => name == b"t" || name == b"tblText",
    }
}

type Edit<'a> = (usize, usize, &'a str);

fn offset(xml: &str, name: &[u8]) -> usize {
    name.as_ptr() as usize - xml.as_ptr() as usize
}

fn apply_edits(xml: &str, mut edits: Vec<Edit<'_>>) -> String {
    edits.sort_unstable_by_key(|&(start, end, _)| (start, end));
    let mut result = String::with_capacity(xml.len());
    let mut cursor = 0;
    for (start, end, replacement) in edits {
        result.push_str(&xml[cursor..start]);
        result.push_str(replacement);
        cursor = end;
    }
    result.push_str(&xml[cursor..]);
    result
}

fn unused_prefix(xml: &str, base: &str) -> String {
    let mut prefix = base.to_owned();
    while xml.contains(&prefix) {
        prefix.push('_');
    }
    prefix
}

pub(super) struct WordXml<'a> {
    original: &'a str,
    pub text: Cow<'a, str>,
    shadow: Option<String>,
}

impl<'a> WordXml<'a> {
    pub fn new(xml: &'a str) -> Self {
        let mut result = Self {
            original: xml,
            text: Cow::Borrowed(xml),
            shadow: None,
        };
        if let Some((text, shadow)) = canonical_word_xml(xml) {
            result.text = Cow::Owned(text);
            result.shadow = shadow;
        }
        result
    }

    pub fn finish(&self, edited: String) -> String {
        if edited == self.text {
            return self.original.to_string();
        }
        let Some(shadow) = &self.shadow else {
            return edited;
        };
        // Restore any displaced declarations, including those used by markup
        // compatibility attributes. Give the canonical names a free prefix.
        let word = unused_prefix(&edited, "wordfWord");
        let shadow_declaration = format!("xmlns:{shadow}");
        let mut changes = Vec::new();
        let mut reader = Reader::from_str(&edited);
        let mut rename = |name: &[u8]| {
            let start = offset(&edited, name);
            if name == b"xmlns:w" {
                changes.push((start + 6, start + 7, word.as_str()));
            } else if name == shadow_declaration.as_bytes() {
                changes.push((start + 6, start + name.len(), "w"));
            } else if name.starts_with(b"w:") {
                changes.push((start, start + 1, word.as_str()));
            } else if name.starts_with(shadow.as_bytes()) && name.get(shadow.len()) == Some(&b':') {
                changes.push((start, start + shadow.len(), "w"));
            }
        };
        loop {
            match reader.read_event() {
                Ok(Event::Start(tag) | Event::Empty(tag)) => {
                    rename(tag.name().as_ref());
                    for attr in tag.attributes().flatten() {
                        rename(attr.key.as_ref());
                    }
                }
                Ok(Event::End(tag)) => rename(tag.name().as_ref()),
                Ok(Event::Eof) => break,
                Err(_) => return self.original.to_string(),
                _ => {}
            }
        }
        apply_edits(&edited, changes)
    }
}

// The existing run editor operates on a single lexical prefix. Resolve actual
// names first, then give it a canonical view without changing values or text.
fn canonical_word_xml(xml: &str) -> Option<(String, Option<String>)> {
    let shadow = unused_prefix(xml, "wordfOriginal");
    let mut reader = NsReader::from_str(xml);
    let mut changes = Vec::new();
    let mut declarations = Vec::new();
    let mut root_name_end = None;
    let mut canonical_declaration = None;
    let mut name_edit = |name: &[u8], resolved: ResolveResult<'_>| {
        let prefix_len = name.iter().position(|&byte| byte == b':');
        let declaration = match &resolved {
            ResolveResult::Bound(Namespace(WORD_NS)) => Some(WORD_DECLARATION),
            ResolveResult::Bound(Namespace(STRICT_WORD_NS)) => Some(STRICT_WORD_DECLARATION),
            _ => None,
        };
        let has_w = prefix_len == Some(1) && name[0] == b'w';
        let start = offset(xml, name);
        if let Some(declaration) = declaration {
            canonical_declaration.get_or_insert(declaration);
            if !has_w {
                changes.push((start, start + prefix_len.map_or(0, |len| len + 1), "w:"));
            }
        } else if has_w && !is_word_name(resolved, name) {
            changes.push((start, start + 1, shadow.as_str()));
        }
    };
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.name();
                root_name_end.get_or_insert(offset(xml, name.as_ref()) + name.as_ref().len());
                name_edit(name.as_ref(), reader.resolver().resolve_element(name).0);
                for attr in tag.attributes() {
                    let key = attr.ok()?.key;
                    if key.as_ref() == b"xmlns:w" {
                        let start = offset(xml, key.as_ref()) + 6;
                        declarations.push((start, start + 1, shadow.as_str()));
                    } else {
                        name_edit(key.as_ref(), reader.resolver().resolve_attribute(key).0);
                    }
                }
            }
            Event::End(tag) => {
                let name = tag.name();
                name_edit(name.as_ref(), reader.resolver().resolve_element(name).0);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if changes.is_empty() {
        return None;
    }
    let root_name_end = root_name_end?;
    let has_shadow = !declarations.is_empty();
    changes.extend(declarations);
    changes.push((
        root_name_end,
        root_name_end,
        canonical_declaration.unwrap_or(WORD_DECLARATION),
    ));
    let rewritten = apply_edits(xml, changes);
    Some((rewritten, has_shadow.then_some(shadow)))
}
