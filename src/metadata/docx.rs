//! DOCX (OOXML) core.xml metadata extraction and injection.
//! License: GPL-3.0-or-later

use std::collections::HashSet;
use std::io::{Cursor, Read, Write};

use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::{NsReader, Reader, Writer};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::DocumentMetadata;
use crate::{ConversionError, ConversionErrorKind};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CoreField {
    Title,
    Author,
    Subject,
    Keywords,
}

fn match_core_field(local_name: &[u8]) -> Option<CoreField> {
    match local_name {
        b"title" => Some(CoreField::Title),
        b"creator" => Some(CoreField::Author),
        b"subject" => Some(CoreField::Subject),
        b"keywords" => Some(CoreField::Keywords),
        _ => None,
    }
}

/// Extract core metadata fields from `docProps/core.xml` content using `quick-xml`.
/// Ignores XML comments, CDATA, and self-closing tags; matches exact local names.
pub fn extract_core_metadata_from_xml(core_xml: &str) -> DocumentMetadata {
    let mut reader = Reader::from_str(core_xml);
    reader.config_mut().check_end_names = false;

    let mut meta = DocumentMetadata::default();
    let mut active_field: Option<(CoreField, usize)> = None;
    let mut buf = String::new();
    let mut depth: usize = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if active_field.is_none() {
                    if let Some(field) = match_core_field(e.local_name().as_ref()) {
                        active_field = Some((field, depth));
                        buf.clear();
                    }
                }
            }
            Ok(Event::End(_)) => {
                if let Some((field, field_depth)) = active_field {
                    if depth == field_depth {
                        let trimmed = buf.trim();
                        if !trimmed.is_empty() {
                            let val = trimmed.to_string();
                            match field {
                                CoreField::Title if meta.title.is_none() => meta.title = Some(val),
                                CoreField::Author if meta.author.is_none() => {
                                    meta.author = Some(val)
                                }
                                CoreField::Subject if meta.subject.is_none() => {
                                    meta.subject = Some(val)
                                }
                                CoreField::Keywords if meta.keywords.is_none() => {
                                    meta.keywords = Some(val)
                                }
                                _ => {}
                            }
                        }
                        active_field = None;
                        buf.clear();
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Text(e)) if active_field.is_some() => {
                if let Ok(decoded) = e.xml10_content() {
                    buf.push_str(&decoded);
                }
            }
            Ok(Event::GeneralRef(e)) if active_field.is_some() => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    buf.push(ch);
                } else if let Ok(name) = e.decode() {
                    if let Some(resolved) = quick_xml::escape::resolve_predefined_entity(&name) {
                        buf.push_str(resolved);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }

    meta
}

/// Extract metadata from DOCX docProps/core.xml.
pub fn extract_docx_metadata(bytes: &[u8]) -> DocumentMetadata {
    let cursor = Cursor::new(bytes);
    let mut zip = match ZipArchive::new(cursor) {
        Ok(z) => z,
        Err(_) => return DocumentMetadata::default(),
    };

    let mut core_xml = String::new();
    let core_name = zip
        .file_names()
        .filter_map(Result::ok)
        .find(|name| name.eq_ignore_ascii_case("docProps/core.xml"))
        .map(|name| name.into_owned());
    if let Some(mut file) = core_name.and_then(|name| zip.by_name(&name).ok()) {
        let max_aux = crate::format::docx::MAX_DOCX_AUX_XML_BYTES;
        if (&mut file)
            .take(max_aux + 1)
            .read_to_string(&mut core_xml)
            .is_err()
        {
            return DocumentMetadata::default();
        }
        if core_xml.len() as u64 > max_aux {
            return DocumentMetadata::default();
        }
    }

    if core_xml.is_empty() {
        return DocumentMetadata::default();
    }

    extract_core_metadata_from_xml(&core_xml)
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn build_fresh_core_properties_xml(metadata: &DocumentMetadata) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    out.push_str("<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
        xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
        xmlns:dcterms=\"http://purl.org/dc/terms/\" \
        xmlns:dcmitype=\"http://purl.org/dc/dcmitype/\" \
        xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n");

    if let Some(ref t) = metadata.title {
        out.push_str(&format!("  <dc:title>{}</dc:title>\n", escape_xml(t)));
    }
    if let Some(ref a) = metadata.author {
        out.push_str(&format!("  <dc:creator>{}</dc:creator>\n", escape_xml(a)));
    }
    if let Some(ref s) = metadata.subject {
        out.push_str(&format!("  <dc:subject>{}</dc:subject>\n", escape_xml(s)));
    }
    if let Some(ref k) = metadata.keywords {
        out.push_str(&format!("  <cp:keywords>{}</cp:keywords>\n", escape_xml(k)));
    }

    out.push_str("</cp:coreProperties>");
    out
}

fn write_simple_element(
    writer: &mut Writer<Vec<u8>>,
    tag_name: &str,
    value: &str,
) -> std::io::Result<()> {
    writer.write_event(Event::Start(BytesStart::new(tag_name)))?;
    writer.write_event(Event::Text(BytesText::new(value)))?;
    writer.write_event(Event::End(BytesEnd::new(tag_name)))?;
    Ok(())
}

fn ensure_core_namespaces(root: &mut BytesStart<'_>, metadata: &DocumentMetadata) {
    let needs_dc =
        metadata.title.is_some() || metadata.author.is_some() || metadata.subject.is_some();
    let needs_cp = metadata.keywords.is_some();

    let mut has_dc = false;
    let mut has_cp = false;
    for attr in root.attributes().flatten() {
        if attr.key.as_ref() == b"xmlns:dc" {
            has_dc = true;
        } else if attr.key.as_ref() == b"xmlns:cp" {
            has_cp = true;
        }
    }

    if needs_dc && !has_dc {
        root.push_attribute(("xmlns:dc", "http://purl.org/dc/elements/1.1/"));
    }
    if needs_cp && !has_cp {
        root.push_attribute((
            "xmlns:cp",
            "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
        ));
    }
}

fn write_missing_overrides(
    writer: &mut Writer<Vec<u8>>,
    metadata: &DocumentMetadata,
    wrote_title: bool,
    wrote_author: bool,
    wrote_subject: bool,
    wrote_keywords: bool,
) -> std::io::Result<()> {
    if !wrote_title {
        if let Some(ref t) = metadata.title {
            write_simple_element(writer, "dc:title", t)?;
        }
    }
    if !wrote_author {
        if let Some(ref a) = metadata.author {
            write_simple_element(writer, "dc:creator", a)?;
        }
    }
    if !wrote_subject {
        if let Some(ref s) = metadata.subject {
            write_simple_element(writer, "dc:subject", s)?;
        }
    }
    if !wrote_keywords {
        if let Some(ref k) = metadata.keywords {
            write_simple_element(writer, "cp:keywords", k)?;
        }
    }
    Ok(())
}

fn patch_existing_core_xml(existing: &str, overrides: &DocumentMetadata) -> Option<String> {
    let mut reader = Reader::from_str(existing);
    let mut writer = Writer::new(Vec::with_capacity(existing.len() + 256));

    let mut root_depth: usize = 0;
    let mut saw_root = false;
    let mut skip_depth: usize = 0;

    let mut wrote_title = false;
    let mut wrote_author = false;
    let mut wrote_subject = false;
    let mut wrote_keywords = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                if root_depth == 0 {
                    let mut root = e.to_owned();
                    ensure_core_namespaces(&mut root, overrides);
                    writer.write_event(Event::Start(root)).ok()?;
                    root_depth = 1;
                    saw_root = true;
                } else if root_depth == 1 {
                    let override_val = match match_core_field(e.local_name().as_ref()) {
                        Some(CoreField::Title) if overrides.title.is_some() => {
                            wrote_title = true;
                            overrides.title.as_deref()
                        }
                        Some(CoreField::Author) if overrides.author.is_some() => {
                            wrote_author = true;
                            overrides.author.as_deref()
                        }
                        Some(CoreField::Subject) if overrides.subject.is_some() => {
                            wrote_subject = true;
                            overrides.subject.as_deref()
                        }
                        Some(CoreField::Keywords) if overrides.keywords.is_some() => {
                            wrote_keywords = true;
                            overrides.keywords.as_deref()
                        }
                        _ => None,
                    };

                    if let Some(val) = override_val {
                        let name = e.name();
                        let tag_str = std::str::from_utf8(name.as_ref()).ok()?;
                        write_simple_element(&mut writer, tag_str, val).ok()?;
                        skip_depth = 1;
                    } else {
                        writer.write_event(Event::Start(e)).ok()?;
                        root_depth += 1;
                    }
                } else {
                    writer.write_event(Event::Start(e)).ok()?;
                    root_depth += 1;
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth > 0 {
                    continue;
                }
                if root_depth == 0 {
                    // Self-closing root <cp:coreProperties .../>
                    let mut root = e.to_owned();
                    ensure_core_namespaces(&mut root, overrides);
                    let end = root.to_end().into_owned();
                    writer.write_event(Event::Start(root)).ok()?;
                    write_missing_overrides(&mut writer, overrides, false, false, false, false)
                        .ok()?;
                    writer.write_event(Event::End(end)).ok()?;
                    saw_root = true;
                } else if root_depth == 1 {
                    let override_val = match match_core_field(e.local_name().as_ref()) {
                        Some(CoreField::Title) if overrides.title.is_some() => {
                            wrote_title = true;
                            overrides.title.as_deref()
                        }
                        Some(CoreField::Author) if overrides.author.is_some() => {
                            wrote_author = true;
                            overrides.author.as_deref()
                        }
                        Some(CoreField::Subject) if overrides.subject.is_some() => {
                            wrote_subject = true;
                            overrides.subject.as_deref()
                        }
                        Some(CoreField::Keywords) if overrides.keywords.is_some() => {
                            wrote_keywords = true;
                            overrides.keywords.as_deref()
                        }
                        _ => None,
                    };

                    if let Some(val) = override_val {
                        let name = e.name();
                        let tag_str = std::str::from_utf8(name.as_ref()).ok()?;
                        write_simple_element(&mut writer, tag_str, val).ok()?;
                    } else {
                        writer.write_event(Event::Empty(e)).ok()?;
                    }
                } else {
                    writer.write_event(Event::Empty(e)).ok()?;
                }
            }
            Ok(Event::End(e)) => {
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                if root_depth == 1 {
                    write_missing_overrides(
                        &mut writer,
                        overrides,
                        wrote_title,
                        wrote_author,
                        wrote_subject,
                        wrote_keywords,
                    )
                    .ok()?;
                    writer.write_event(Event::End(e)).ok()?;
                    root_depth = 0;
                } else {
                    root_depth = root_depth.saturating_sub(1);
                    writer.write_event(Event::End(e)).ok()?;
                }
            }
            Ok(Event::Eof) => break,
            Ok(other) => {
                if skip_depth == 0 {
                    writer.write_event(other).ok()?;
                }
            }
            Err(_) => return None,
        }
    }

    if !saw_root {
        return None;
    }

    String::from_utf8(writer.into_inner()).ok()
}

/// Build standard OOXML `docProps/core.xml` content.
///
/// When `existing_core_xml` is `Some`, all existing elements (`dcterms:created`,
/// `dcterms:modified`, `cp:lastModifiedBy`, `cp:revision`, `dc:description`, etc.)
/// and non-overridden fields are preserved while only the overridden fields in
/// `metadata` are updated or inserted.
pub fn build_core_properties_xml(
    metadata: &DocumentMetadata,
    existing_core_xml: Option<&[u8]>,
) -> String {
    if let Some(existing_bytes) = existing_core_xml {
        if let Ok(existing_str) = std::str::from_utf8(existing_bytes) {
            if let Some(patched) = patch_existing_core_xml(existing_str, metadata) {
                return patched;
            }
            let merged =
                extract_core_metadata_from_xml(existing_str).merge_with_overrides(metadata);
            return build_fresh_core_properties_xml(&merged);
        }
    }
    build_fresh_core_properties_xml(metadata)
}

/// Minimal `_rels/.rels` XML referencing both `word/document.xml` and `docProps/core.xml`.
pub fn minimal_rels_with_core() -> &'static str {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
  <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\n\
  <Relationship Id=\"rIdCoreMeta\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\n\
</Relationships>\n"
}

fn append_core_manifest_entry(xml: &str, content_types: bool) -> Option<String> {
    let (namespace, root, child, target_attr) = if content_types {
        (
            b"http://schemas.openxmlformats.org/package/2006/content-types".as_slice(),
            b"Types".as_slice(),
            "Override",
            b"PartName".as_slice(),
        )
    } else {
        (
            b"http://schemas.openxmlformats.org/package/2006/relationships".as_slice(),
            b"Relationships".as_slice(),
            "Relationship",
            b"Target".as_slice(),
        )
    };
    let mut reader = NsReader::from_str(xml);
    let mut depth = 0usize;
    let mut root_name = String::new();
    let mut ids = HashSet::new();
    let (insert_at, tail_at, expand_root) = loop {
        let start = reader.buffer_position() as usize;
        let decoder = reader.decoder();
        let (resolved, event) = reader.read_resolved_event().ok()?;
        let namespace_matches = match resolved {
            ResolveResult::Bound(Namespace(actual)) => actual == namespace,
            ResolveResult::Unbound => true,
            ResolveResult::Unknown(_) => false,
        };
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                let opens = matches!(event, Event::Start(_));
                if depth == 0 {
                    if !namespace_matches || element.local_name().as_ref() != root {
                        return None;
                    }
                    root_name = std::str::from_utf8(element.name().as_ref())
                        .ok()?
                        .to_owned();
                    if !opens {
                        let end = reader.buffer_position() as usize;
                        break (end - 2, end, true);
                    }
                } else if depth == 1
                    && namespace_matches
                    && element.local_name().as_ref() == child.as_bytes()
                {
                    for attr in element.attributes() {
                        let attr = attr.ok()?;
                        if attr.key.as_ref() == target_attr || attr.key.as_ref() == b"Id" {
                            let decoded = decoder.decode(&attr.value).ok()?;
                            let value = quick_xml::escape::unescape(&decoded).ok()?;
                            if attr.key.as_ref() == target_attr
                                && value
                                    .trim_start_matches('/')
                                    .eq_ignore_ascii_case("docProps/core.xml")
                            {
                                return None;
                            }
                            if attr.key.as_ref() == b"Id" {
                                ids.insert(value.into_owned());
                            }
                        }
                    }
                }
                depth += usize::from(opens);
            }
            Event::End(_) => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    break (start, start, false);
                }
            }
            Event::Eof => return None,
            _ => {}
        }
    };
    let prefix = root_name.split_once(':').map_or("", |(prefix, _)| prefix);
    let qualified_child = if prefix.is_empty() {
        child.to_owned()
    } else {
        format!("{prefix}:{child}")
    };
    let entry = if content_types {
        format!(
            r#"<{qualified_child} PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>"#
        )
    } else {
        let base = "rIdCoreMeta";
        let id = std::iter::once(base.to_owned())
            .chain((1..).map(|n| format!("{base}{n}")))
            .find(|candidate| !ids.contains(candidate))?;
        format!(
            r#"<{qualified_child} Id="{id}" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#
        )
    };

    let mut out = String::with_capacity(xml.len() + entry.len() + root_name.len() + 6);
    out.push_str(&xml[..insert_at]);
    if expand_root {
        out.push('>');
    }
    out.push_str(&entry);
    out.push('\n');
    if expand_root {
        out.push_str(&format!("</{root_name}>"));
    }
    out.push_str(&xml[tail_at..]);
    Some(out)
}

/// Patch the package manifest or root relationships to register the core property part.
pub fn patch_core_manifest_entry(name: &str, data: Vec<u8>) -> (Vec<u8>, bool) {
    let content_types = name.eq_ignore_ascii_case("[Content_Types].xml");
    if content_types || name.eq_ignore_ascii_case("_rels/.rels") {
        if let Some(updated) = std::str::from_utf8(&data)
            .ok()
            .and_then(|xml| append_core_manifest_entry(xml, content_types))
        {
            return (updated.into_bytes(), true);
        }
    }
    (data, false)
}

#[cfg(test)]
#[test]
fn core_manifest_inserts_into_prefixed_root_and_ignores_comments() {
    let xml = br#"<p:Types xmlns:p="http://schemas.openxmlformats.org/package/2006/content-types"><!-- /docProps/core.xml </p:Types> --></p:Types>"#;
    let (patched, changed) = patch_core_manifest_entry("[CONTENT_TYPES].XML", xml.to_vec());
    assert!(changed);
    let output = std::str::from_utf8(&patched).unwrap();
    assert!(output.contains(r#"--><p:Override PartName="/docProps/core.xml""#));
    let (again, changed) = patch_core_manifest_entry("[Content_Types].xml", patched.clone());
    assert!(!changed);
    assert_eq!(again, patched);
}

/// Inject or update metadata in DOCX bytes in memory.
pub fn inject_docx_metadata(
    docx_bytes: &[u8],
    metadata: &DocumentMetadata,
) -> Result<Vec<u8>, ConversionError> {
    if metadata.is_empty() {
        return Ok(docx_bytes.to_vec());
    }

    let cursor = Cursor::new(docx_bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("Corrupted DOCX zip when injecting metadata: {}", e),
    })?;

    crate::format::docx::validate_zip_directory(&archive)?;
    let mut seen_names = HashSet::with_capacity(archive.len());

    let mut out_buf = Cursor::new(Vec::with_capacity(docx_bytes.len() + 1024));
    let mut zip_writer = ZipWriter::new(&mut out_buf);
    let opt = SimpleFileOptions::default();

    let mut replaced_core = false;
    let mut saw_rels = false;
    let mut total_read_bytes: u64 = 0;

    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Error reading zip entry {}: {}", i, e),
        })?;
        let name = crate::format::docx::zip_entry_name(&file)?;
        let lower_name = crate::format::docx::validate_zip_part_name(&name, &mut seen_names)?;

        if lower_name == "docprops/core.xml" {
            let existing = crate::docx_adapt::read_zip_entry_bounded(
                &mut file,
                &name,
                crate::format::docx::MAX_DOCX_AUX_XML_BYTES,
                &mut total_read_bytes,
            )?;
            let new_core_xml = build_core_properties_xml(metadata, Some(&existing));
            zip_writer
                .start_file(&name, opt)
                .map_err(|e| ConversionError {
                    kind: ConversionErrorKind::Internal,
                    message: format!("Error writing core.xml: {}", e),
                })?;
            zip_writer
                .write_all(new_core_xml.as_bytes())
                .map_err(|e| ConversionError {
                    kind: ConversionErrorKind::Internal,
                    message: format!("Error writing core.xml: {}", e),
                })?;
            replaced_core = true;
            continue;
        }

        if matches!(lower_name.as_str(), "[content_types].xml" | "_rels/.rels") {
            if lower_name == "_rels/.rels" {
                saw_rels = true;
            }
            let data = crate::docx_adapt::read_zip_entry_bounded(
                &mut file,
                &name,
                crate::format::docx::MAX_DOCX_AUX_XML_BYTES,
                &mut total_read_bytes,
            )?;

            let (patched, changed) = patch_core_manifest_entry(&name, data);
            if changed {
                zip_writer
                    .start_file(&name, opt)
                    .map_err(|e| ConversionError {
                        kind: ConversionErrorKind::Internal,
                        message: format!("Error writing entry {}: {}", name, e),
                    })?;
                zip_writer
                    .write_all(&patched)
                    .map_err(|e| ConversionError {
                        kind: ConversionErrorKind::Internal,
                        message: format!("Error writing data for {}: {}", name, e),
                    })?;
            } else {
                drop(file);
                let fresh = archive.by_index(i).map_err(|e| ConversionError {
                    kind: ConversionErrorKind::CorruptInput,
                    message: format!("Error reopening zip entry {}: {}", i, e),
                })?;
                zip_writer
                    .raw_copy_file(fresh)
                    .map_err(|e| ConversionError {
                        kind: ConversionErrorKind::Internal,
                        message: format!("Error raw-copying entry {}: {}", name, e),
                    })?;
            }
            continue;
        }

        zip_writer
            .raw_copy_file(file)
            .map_err(|e| ConversionError {
                kind: ConversionErrorKind::Internal,
                message: format!("Error raw-copying entry {}: {}", name, e),
            })?;
    }

    if !replaced_core {
        let new_core_xml = build_core_properties_xml(metadata, None);
        zip_writer
            .start_file("docProps/core.xml", opt)
            .map_err(|e| ConversionError {
                kind: ConversionErrorKind::Internal,
                message: format!("Error appending core.xml: {}", e),
            })?;
        zip_writer
            .write_all(new_core_xml.as_bytes())
            .map_err(|e| ConversionError {
                kind: ConversionErrorKind::Internal,
                message: format!("Error writing core.xml: {}", e),
            })?;

        if !saw_rels {
            zip_writer
                .start_file("_rels/.rels", opt)
                .map_err(|e| ConversionError {
                    kind: ConversionErrorKind::Internal,
                    message: format!("Error appending _rels/.rels: {}", e),
                })?;
            zip_writer
                .write_all(minimal_rels_with_core().as_bytes())
                .map_err(|e| ConversionError {
                    kind: ConversionErrorKind::Internal,
                    message: format!("Error writing _rels/.rels: {}", e),
                })?;
        }
    }

    zip_writer.finish().map_err(|e| ConversionError {
        kind: ConversionErrorKind::Internal,
        message: format!("Error finalizing zip: {}", e),
    })?;

    Ok(out_buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_docx_metadata_roundtrip() {
        let meta = DocumentMetadata {
            title: Some("Docx Title".to_string()),
            author: Some("Docx Author".to_string()),
            subject: Some("Docx Subject".to_string()),
            keywords: Some("k1, k2".to_string()),
        };
        let xml = build_core_properties_xml(&meta, None);
        assert!(xml.contains("<dc:title>Docx Title</dc:title>"));
        assert!(xml.contains("<dc:creator>Docx Author</dc:creator>"));

        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let opt = SimpleFileOptions::default();
            writer.start_file("docProps/core.xml", opt).unwrap();
            writer.write_all(xml.as_bytes()).unwrap();
            writer.finish().unwrap();
        }

        let extracted = extract_docx_metadata(&buf.into_inner());
        assert_eq!(extracted.title.as_deref(), Some("Docx Title"));
        assert_eq!(extracted.author.as_deref(), Some("Docx Author"));
        assert_eq!(extracted.subject.as_deref(), Some("Docx Subject"));
        assert_eq!(extracted.keywords.as_deref(), Some("k1, k2"));
    }

    #[test]
    fn test_extract_core_metadata_unescapes_and_skips_comments_and_self_closing() {
        let xml = r#"<cp:coreProperties>
            <!-- <dc:title>Comment Title</dc:title> -->
            <dc:title/>
            <dc:creator>Alice &amp; Bob &#x4E2D;</dc:creator>
        </cp:coreProperties>"#;
        let extracted = extract_core_metadata_from_xml(xml);
        assert_eq!(extracted.title, None);
        assert_eq!(extracted.author.as_deref(), Some("Alice & Bob 中"));
    }

    #[test]
    fn test_build_core_properties_preserves_existing_elements() {
        let existing = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>Old Title</dc:title>
  <dc:creator>Original Author</dc:creator>
  <dc:description>Important description</dc:description>
  <cp:lastModifiedBy>Editor</cp:lastModifiedBy>
  <cp:revision>7</cp:revision>
  <dcterms:created xsi:type="dcterms:W3CDTF">2025-01-01T00:00:00Z</dcterms:created>
  <dcterms:modified xsi:type="dcterms:W3CDTF">2025-06-01T12:00:00Z</dcterms:modified>
</cp:coreProperties>"#;

        let overrides = DocumentMetadata {
            title: Some("New Title".to_string()),
            subject: Some("New Subject".to_string()),
            ..Default::default()
        };

        let rebuilt = build_core_properties_xml(&overrides, Some(existing));
        let extracted = extract_core_metadata_from_xml(&rebuilt);
        assert_eq!(extracted.title.as_deref(), Some("New Title"));
        assert_eq!(extracted.author.as_deref(), Some("Original Author"));
        assert_eq!(extracted.subject.as_deref(), Some("New Subject"));
        assert!(rebuilt.contains("<dc:description>Important description</dc:description>"));
        assert!(rebuilt.contains("<cp:lastModifiedBy>Editor</cp:lastModifiedBy>"));
        assert!(rebuilt.contains("<cp:revision>7</cp:revision>"));
        assert!(rebuilt.contains("2025-01-01T00:00:00Z"));
        assert!(rebuilt.contains("2025-06-01T12:00:00Z"));
    }

    #[test]
    fn test_patch_core_manifest_self_closing_and_rid_collision() {
        let ct_self_closing =
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#
                .to_vec();
        let (patched_ct, changed_ct) =
            patch_core_manifest_entry("[Content_Types].xml", ct_self_closing);
        assert!(changed_ct);
        let ct_str = String::from_utf8(patched_ct).unwrap();
        assert!(ct_str.contains("docProps/core.xml"));
        assert!(ct_str.contains("</Types>"));

        let rels_collision = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdCoreMeta" Type="other" Target="other.xml"/></Relationships>"#.to_vec();
        let (patched_rels, changed_rels) = patch_core_manifest_entry("_rels/.rels", rels_collision);
        assert!(changed_rels);
        let rels_str = String::from_utf8(patched_rels).unwrap();
        assert!(rels_str.contains("Id=\"rIdCoreMeta1\""));
        assert!(rels_str.contains("Target=\"docProps/core.xml\""));

        // Second patch should be a no-op
        let (_, changed_again) = patch_core_manifest_entry("_rels/.rels", rels_str.into_bytes());
        assert!(!changed_again);
    }
}
