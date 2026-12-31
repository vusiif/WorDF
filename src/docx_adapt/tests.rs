use super::*;

fn build_test_ttf_format12(start_char: u32, end_char: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
    buf.extend_from_slice(&1u16.to_be_bytes()); // 1 table
    buf.extend_from_slice(&[0, 0, 0, 0, 0, 0]);

    let cmap_tag_offset = buf.len();
    buf.extend_from_slice(b"cmap");
    buf.extend_from_slice(&[0, 0, 0, 0]);
    let table_offset = (buf.len() + 8) as u32;
    buf.extend_from_slice(&table_offset.to_be_bytes());
    buf.extend_from_slice(&[0, 0, 0, 0]);

    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());

    buf.extend_from_slice(&3u16.to_be_bytes()); // Windows
    buf.extend_from_slice(&10u16.to_be_bytes()); // UCS-4
    let sub_offset = 4u32 + 8u32;
    buf.extend_from_slice(&sub_offset.to_be_bytes());

    buf.extend_from_slice(&12u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    let f12_len = 16u32 + 12u32;
    buf.extend_from_slice(&f12_len.to_be_bytes());
    buf.extend_from_slice(&0u32.to_be_bytes());
    buf.extend_from_slice(&1u32.to_be_bytes());

    buf.extend_from_slice(&start_char.to_be_bytes());
    buf.extend_from_slice(&end_char.to_be_bytes());
    buf.extend_from_slice(&1u32.to_be_bytes());

    let total_table_len = (buf.len() - table_offset as usize) as u32;
    buf[cmap_tag_offset + 12..cmap_tag_offset + 16].copy_from_slice(&total_table_len.to_be_bytes());
    buf
}

#[test]
fn ttc_coverage_includes_later_faces() {
    let mut collection = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x02".to_vec();
    collection.resize(20, 0);
    for (index, ch) in ['甲', '乙'].into_iter().enumerate() {
        let font_offset = collection.len() as u32;
        collection[12 + index * 4..16 + index * 4].copy_from_slice(&font_offset.to_be_bytes());
        let mut font = build_test_ttf_format12(ch as u32, ch as u32);
        font[20..24].copy_from_slice(&(font_offset + 28).to_be_bytes());
        collection.extend_from_slice(&font);
    }
    let cmap = crate::font::FontCmap::from_bytes(&collection).unwrap();
    assert!(cmap.has_glyph('甲', &collection));
    assert!(cmap.has_glyph('乙', &collection));
    assert!(!cmap.has_glyph('丙', &collection));
    assert!(crate::font::FontCmap::from_bytes(&collection[..19]).is_none());
}

fn build_zip_from_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();
        for &(name, content) in entries {
            writer.start_file(name, opt).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn test_raw_copy_unmodified_binary_entry() {
    let test_payload = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfake_image_bytes_here";
    let input_zip = build_zip_from_entries(&[
        ("word/media/image1.png", test_payload),
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>中文</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),
        ),
        ("word/media/image2.bin", b"trailing media"),
    ]);

    let (adapted_zip, count) =
        adapt_docx_cjk_in_memory_with_bytes(&input_zip, Some("SimSun"), None, &[])
            .expect("Adaptation must succeed");

    assert_eq!(count, 2);
    assert!(matches!(adapted_zip, Cow::Owned(_)));

    let mut archive = ZipArchive::new(Cursor::new(adapted_zip.as_ref())).unwrap();
    assert_eq!(
        archive.file_names().map(Result::unwrap).collect::<Vec<_>>(),
        [
            "word/media/image1.png",
            "word/document.xml",
            "word/media/image2.bin"
        ]
    );
    for (path, expected) in [
        ("word/media/image1.png", test_payload.as_slice()),
        ("word/media/image2.bin", b"trailing media".as_slice()),
    ] {
        let mut media_file = archive.by_name(path).unwrap();
        let mut extracted = Vec::new();
        media_file.read_to_end(&mut extracted).unwrap();
        assert_eq!(extracted, expected);
    }
}

#[test]
fn test_unchanged_docx_borrows_input() {
    let input_zip = build_zip_from_entries(&[
        (
            "word/document.xml",
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>"#,
        ),
        ("word/media/image.bin", b"unchanged media"),
    ]);
    let (adapted_zip, count) = adapt_docx_cjk_in_memory(&input_zip, Some("SimSun"), &[]).unwrap();
    assert!(
        matches!(adapted_zip, Cow::Borrowed(bytes) if std::ptr::eq(bytes, input_zip.as_slice()))
    );
    assert_eq!(count, 0);
}

#[test]
fn latin_only_document_keeps_styles_even_when_metadata_changes() {
    let styles = b"<w:styles/>";
    let document =
        b"<w:document><w:body><w:p><w:r><w:t>Latin</w:t></w:r></w:p></w:body></w:document>";
    let docx =
        build_zip_from_entries(&[("word/styles.xml", styles), ("word/document.xml", document)]);
    let resolver = crate::font::FontResolver::new(
        crate::font::FontFallbackChain::new(),
        Vec::new(),
        Some("Fallback".into()),
        None,
    );
    let (unchanged, cjk) = adapt_docx_with_resolver_and_metadata(&docx, &resolver, None).unwrap();
    assert_eq!(cjk, 0);
    assert!(matches!(unchanged, Cow::Borrowed(_)));

    let metadata = crate::DocumentMetadata {
        title: Some("Changed".into()),
        ..Default::default()
    };
    let (adapted, _) =
        adapt_docx_with_resolver_and_metadata(&docx, &resolver, Some(&metadata)).unwrap();
    let mut archive = ZipArchive::new(Cursor::new(adapted)).unwrap();
    let mut actual_styles = Vec::new();
    archive
        .by_name("word/styles.xml")
        .unwrap()
        .read_to_end(&mut actual_styles)
        .unwrap();
    assert_eq!(actual_styles, styles);
}

#[test]
fn cjk_in_any_late_text_part_triggers_styles_adaptation() {
    let styles = b"<w:styles/>";
    let text = "<w:p><w:r><w:t>中</w:t></w:r></w:p>";
    for name in [
        "word/document.xml",
        "word/header1.xml",
        "word/footer1.xml",
        "word/footnotes.xml",
        "word/endnotes.xml",
        "word/comments.xml",
    ] {
        let package =
            build_zip_from_entries(&[("word/styles.xml", styles), (name, text.as_bytes())]);
        let (adapted, cjk) = adapt_docx_cjk_in_memory(&package, Some("Fallback"), &[]).unwrap();
        assert_eq!(cjk, 1, "{name}");
        let mut archive = ZipArchive::new(Cursor::new(adapted)).unwrap();
        let mut adapted_styles = String::new();
        archive
            .by_name("word/styles.xml")
            .unwrap()
            .read_to_string(&mut adapted_styles)
            .unwrap();
        assert!(adapted_styles.contains("Fallback"), "{name}");
    }
}

#[test]
fn test_adapt_docx_styles_xml_injection() {
    let input_zip = build_zip_from_entries(&[
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>正文</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),
        ),
        (
            "word/styles.xml",
            r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#.as_bytes(),
        ),
    ]);

    let (adapted_zip, count) =
        adapt_docx_cjk_in_memory_with_bytes(&input_zip, Some("LXGW WenKai Lite"), None, &[])
            .expect("Adaptation must succeed");

    assert_eq!(count, 2);

    let mut archive = ZipArchive::new(Cursor::new(adapted_zip.as_ref())).unwrap();
    let mut styles_file = archive
        .by_name("word/styles.xml")
        .expect("styles.xml must exist");
    let mut styles_xml = String::new();
    styles_file.read_to_string(&mut styles_xml).unwrap();

    assert!(
        styles_xml.contains(r#"w:ascii="Calibri""#),
        "West-European font must be preserved"
    );
    assert!(
        styles_xml.contains(r#"w:eastAsia="LXGW WenKai Lite""#),
        "East Asian fallback font must be injected into docDefaults"
    );
}

#[test]
fn test_single_pass_cjk_and_metadata_injection() {
    let input_zip = build_zip_from_entries(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#,
        ),
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>测试</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),
        ),
    ]);

    let resolver = crate::font::FontResolver::new(
        crate::font::FontFallbackChain::new(),
        Vec::new(),
        Some("SimSun".to_string()),
        None,
    );
    let meta = crate::DocumentMetadata {
        title: Some("Single Pass".to_string()),
        ..Default::default()
    };

    let (adapted_zip, count) =
        adapt_docx_with_resolver_and_metadata(&input_zip, &resolver, Some(&meta))
            .expect("Single-pass adapt+metadata must succeed");
    assert_eq!(count, 2);
    let extracted = crate::metadata::docx::extract_docx_metadata(adapted_zip.as_ref());
    assert_eq!(extracted.title.as_deref(), Some("Single Pass"));
}

#[test]
fn test_xml_attribute_korean_font_name_does_not_trigger_missing_font() {
    // Font only covers '中' (U+4E2D), NOT Korean Hangul like '맑은 고딕'.
    let font_bytes = build_test_ttf_format12(0x4E2D, 0x4E2D);
    let input_zip = build_zip_from_entries(&[(
        "word/document.xml",
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:rPr><w:rFonts w:eastAsia="맑은 고딕"/></w:rPr><w:t>Hello ASCII &#x4E2D;</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),
    )]);

    let res =
        adapt_docx_cjk_in_memory_with_bytes(&input_zip, Some("TestFont"), Some(&font_bytes), &[]);
    assert!(
        res.is_ok(),
        "Korean font name in XML attribute must NOT trigger MissingFont: {:?}",
        res.err()
    );
    let (_, count) = res.unwrap();
    assert_eq!(
        count, 1,
        "Only the decoded &#x4E2D; text character should be counted"
    );
}

#[test]
fn test_mixed_script_run_splitting_across_fallback_chain() {
    // '甲' = U+7532 -> FontA, '乙' = U+4E59 -> FontB
    let font_a = build_test_ttf_format12(0x7532, 0x7532);
    let font_b = build_test_ttf_format12(0x4E59, 0x4E59);

    let mut chain = crate::font::FontFallbackChain::new();
    assert!(chain.push("FontA".to_string(), font_a));
    assert!(chain.push("FontB".to_string(), font_b));

    let resolver = crate::font::FontResolver::new(chain, Vec::new(), None, None);

    let xml = r#"<w:p><w:r w:rsidR="01"><w:rPr><w:b/><w:rFonts w:ascii="Arial" w:eastAsiaTheme="minorEastAsia"/></w:rPr><w:t>甲乙</w:t></w:r></w:p>"#;
    let (adapted, total_cjk, remapped_cjk) = adapt_xml_text_with_resolver_detailed(xml, &resolver);

    assert_eq!(total_cjk, 2);
    assert_eq!(remapped_cjk, 2);
    assert!(
        !adapted.contains("w:eastAsiaTheme"),
        "w:eastAsiaTheme must be stripped in split runs: {}",
        adapted
    );
    assert!(
        adapted.contains(r#"<w:r w:rsidR="01"><w:rPr><w:b/><w:rFonts w:ascii="Arial" w:eastAsia="FontA"/></w:rPr><w:t xml:space="preserve">甲</w:t></w:r>"#),
        "First segment must use FontA with preserved rPr and xml:space: {}",
        adapted
    );
    assert!(
        adapted.contains(r#"<w:r w:rsidR="01"><w:rPr><w:b/><w:rFonts w:ascii="Arial" w:eastAsia="FontB"/></w:rPr><w:t xml:space="preserve">乙</w:t></w:r>"#),
        "Second segment must use FontB with preserved rPr and xml:space: {}",
        adapted
    );
}

#[test]
fn test_run_font_adaptation_preserves_revision_properties() {
    let revision =
        r#"<w:rPrChange w:id="1"><w:rPr><w:rFonts w:eastAsia="Previous"/></w:rPr></w:rPrChange>"#;
    let xml = format!("<w:r><w:rPr>{revision}</w:rPr><w:t>中文</w:t></w:r>");

    let adapted = adapt_run_xml(&xml, "Current", &["Previous".into()]);
    assert_eq!(
        adapted,
        format!(
            r#"<w:r><w:rPr><w:rFonts w:eastAsia="Current"/>{revision}</w:rPr><w:t>中文</w:t></w:r>"#
        )
    );
}

#[test]
fn test_style_font_adaptation_targets_only_direct_run_properties() {
    let nested = r#"<w:pPr><w:rPr><w:rFonts w:eastAsia="Nested"/></w:rPr></w:pPr>"#;
    let xml = format!(
        r#"<w:styles><w:style w:type="paragraph" w:styleId="Normal">{nested}<w:rPr><w:b/></w:rPr></w:style></w:styles>"#
    );

    let adapted = adapt_styles_xml(&xml, "Current", &["Nested".into()]);
    assert!(adapted.contains(&format!(
        r#"{nested}<w:rPr><w:rFonts w:eastAsia="Current"/><w:b/></w:rPr>"#
    )));
}

#[test]
fn test_east_asia_theme_stripped_on_run_injection() {
    let run = r#"<w:r><w:rPr><w:rFonts w:ascii="Calibri" w:eastAsiaTheme="minorEastAsia"/></w:rPr><w:t>中文</w:t></w:r>"#;
    let adapted = adapt_run_xml(run, "SimSun", &[]);
    assert!(!adapted.contains("w:eastAsiaTheme"), "Adapted: {}", adapted);
    assert!(
        adapted.contains(r#"w:eastAsia="SimSun""#),
        "Adapted: {}",
        adapted
    );
    assert!(
        adapted.contains(r#"w:ascii="Calibri""#),
        "Adapted: {}",
        adapted
    );
}

#[test]
fn test_nested_run_inside_drawing_txbx_content() {
    let xml = r#"<w:p><w:r><w:drawing><wp:inline><a:graphic><wps:txbx><w:txbxContent><w:p><w:r><w:t>文本框中文</w:t></w:r></w:p></w:txbxContent></wps:txbx></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let resolver = crate::font::FontResolver::new(
        crate::font::FontFallbackChain::new(),
        Vec::new(),
        Some("SimSun".to_string()),
        None,
    );
    let (adapted, total_cjk, remapped_cjk) = adapt_xml_text_with_resolver_detailed(xml, &resolver);
    assert_eq!(total_cjk, 5);
    assert_eq!(remapped_cjk, 5);
    assert!(
        adapted.contains(
            r#"<w:r><w:rPr><w:rFonts w:eastAsia="SimSun"/></w:rPr><w:t>文本框中文</w:t></w:r>"#
        ),
        "Inner run inside drawing must be adapted cleanly: {}",
        adapted
    );
    // Outer <w:r> has no direct text, so it should not receive spurious <w:rPr>
    assert!(
        adapted.starts_with("<w:p><w:r><w:drawing>"),
        "Outer drawing run should remain intact: {}",
        adapted
    );
}

#[test]
fn test_self_closing_styles_and_localized_default_style() {
    let self_closing = r#"<?xml version="1.0"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#;
    let adapted_sc = adapt_styles_xml(self_closing, "SimSun", &[]);
    assert!(adapted_sc.contains(r#"w:eastAsia="SimSun""#));
    assert!(adapted_sc.ends_with("</w:styles>"));
    assert!(!adapted_sc.contains("/></w:styles>"));

    let localized = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:default="1" w:styleId="a"><w:name w:val="Normal"/><w:rPr><w:rFonts w:ascii="Calibri" w:eastAsiaTheme="minorEastAsia"/></w:rPr></w:style></w:styles>"#;
    let adapted_loc = adapt_styles_xml(localized, "SimSun", &[]);
    assert!(!adapted_loc.contains("w:eastAsiaTheme"));
    assert!(adapted_loc.contains(r#"<w:style w:type="paragraph" w:default="1" w:styleId="a">"#));
    assert!(adapted_loc.contains(r#"w:eastAsia="SimSun""#));
}

#[test]
fn test_xml_numeric_entity_cjk_detection_and_adaptation() {
    // &#x4E2D; = '中', &#25991; = '文'
    let xml = r#"<w:p><w:r><w:t>&#x4E2D;&#25991; &amp; ASCII</w:t></w:r></w:p>"#;
    assert_eq!(count_cjk_in_xml_text_nodes(xml), 2);

    let (adapted, count) = adapt_xml_text(xml, "SimSun", &[]);
    assert_eq!(count, 2);
    assert!(
        adapted.contains(r#"<w:rPr><w:rFonts w:eastAsia="SimSun"/></w:rPr>"#),
        "Numeric CJK entity must trigger run font adaptation: {}",
        adapted
    );
}

#[test]
fn test_core_xml_metadata_preservation_and_rels_synthesis() {
    let existing_core = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>Original Title</dc:title>
  <dc:creator>Keep Author</dc:creator>
  <dc:description>Keep Description</dc:description>
  <cp:revision>42</cp:revision>
  <dcterms:created xsi:type="dcterms:W3CDTF">2024-05-01T10:00:00Z</dcterms:created>
</cp:coreProperties>"#;

    let input_zip = build_zip_from_entries(&[
        (
            "[Content_Types].xml",
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        ),
        (
            "_rels/.rels",
            br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#,
        ),
        ("docProps/core.xml", existing_core),
        (
            "word/document.xml",
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>"#,
        ),
    ]);

    let resolver = crate::font::FontResolver::new(
        crate::font::FontFallbackChain::new(),
        Vec::new(),
        None,
        None,
    );
    let override_meta = crate::DocumentMetadata {
        title: Some("Updated Title".to_string()),
        ..Default::default()
    };

    let (adapted, _) =
        adapt_docx_with_resolver_and_metadata(&input_zip, &resolver, Some(&override_meta))
            .expect("Metadata update must succeed");

    let mut archive = ZipArchive::new(Cursor::new(adapted.as_ref())).unwrap();
    let mut core_file = archive.by_name("docProps/core.xml").unwrap();
    let mut core_str = String::new();
    core_file.read_to_string(&mut core_str).unwrap();

    assert!(core_str.contains("Updated Title"));
    assert!(core_str.contains("Keep Author"));
    assert!(core_str.contains("<dc:description>Keep Description</dc:description>"));
    assert!(core_str.contains("<cp:revision>42</cp:revision>"));
    assert!(core_str.contains("2024-05-01T10:00:00Z"));

    // Also test _rels/.rels synthesis when absent and core.xml is newly created
    let zip_no_rels = build_zip_from_entries(&[
        (
            "[Content_Types].xml",
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#,
        ),
        (
            "word/document.xml",
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hi</w:t></w:r></w:p></w:body></w:document>"#,
        ),
    ]);
    let (adapted_no_rels, _) =
        adapt_docx_with_resolver_and_metadata(&zip_no_rels, &resolver, Some(&override_meta))
            .expect("Synthesizing core.xml + _rels/.rels must succeed");
    let mut archive2 = ZipArchive::new(Cursor::new(adapted_no_rels.as_ref())).unwrap();
    let mut rels_file = archive2
        .by_name("_rels/.rels")
        .expect("_rels/.rels must be synthesized when absent");
    let mut rels_str = String::new();
    rels_file.read_to_string(&mut rels_str).unwrap();
    assert!(rels_str.contains("docProps/core.xml"));
}

#[test]
fn test_analyze_non_w_prefix_and_comment_exclusion() {
    let docx = build_zip_from_entries(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            br#"<?xml version="1.0"?><ns0:document xmlns:ns0="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><ns0:body><!-- <ns0:p><ns0:r><ns0:t>Comment</ns0:t></ns0:r></ns0:p> <ns0:tbl/> --><ns0:p><ns0:r><ns0:t>Hello</ns0:t></ns0:r></ns0:p><ns0:tbl><ns0:tr><ns0:tc><ns0:p><ns0:r><ns0:t>Cell</ns0:t></ns0:r></ns0:p></ns0:tc></ns0:tr></ns0:tbl></ns0:body></ns0:document>"#,
        ),
    ]);

    let opts = crate::ConversionOptions::default();
    let analysis = crate::analyze_document(&docx, &opts).expect("Analyze must succeed");
    assert_eq!(analysis.paragraph_count, 2);
    assert_eq!(analysis.table_count, 1);
    assert_eq!(analysis.run_count, 2);
}

#[test]
fn strict_word_namespace_is_preserved_when_editing_runs() {
    let uri = "http://purl.oclc.org/ooxml/wordprocessingml/main";
    let xml = format!(r#"<wp:p xmlns:wp="{uri}"><wp:r><wp:t>中</wp:t></wp:r></wp:p>"#);
    let package = build_zip_from_entries(&[("word/document.xml", xml.as_bytes())]);
    let (adapted, count) = adapt_docx_cjk_in_memory(&package, Some("Fallback"), &[]).unwrap();
    assert_eq!(count, 1);
    let mut archive = ZipArchive::new(Cursor::new(adapted)).unwrap();
    let mut document = String::new();
    archive
        .by_name("word/document.xml")
        .unwrap()
        .read_to_string(&mut document)
        .unwrap();
    assert!(document.contains(&format!(r#"xmlns:w="{uri}""#)));
    assert!(document.contains(r#"w:eastAsia="Fallback""#));
}

#[test]
fn test_word_namespaces_and_drawing_text_are_distinct() {
    let word = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let resolver = crate::font::FontResolver::new(
        Default::default(),
        Vec::new(),
        Some("Fallback".into()),
        None,
    );
    let xml = format!(
        r#"<x:document xmlns:x="{word}" xmlns:w="urn:drawing"><x:r><x:t>中</x:t><w:t>绘</w:t></x:r></x:document>"#
    );
    let (adapted, total, remapped) = adapt_xml_text_with_resolver_detailed(&xml, &resolver);
    assert_eq!((total, remapped), (1, 1));
    assert_eq!(count_cjk_in_xml_text_nodes(&xml), 1);
    assert_eq!(count_cjk_in_xml_text_nodes(&adapted), 1);
    assert!(adapted.contains(r#"xmlns:w="urn:drawing""#));
    assert!(adapted.contains("<w:t>绘</w:t>"));
    assert!(adapted.contains(r#"eastAsia="Fallback""#));

    let xml = format!(r#"<document xmlns="{word}"><r><t>中</t></r></document>"#);
    let (adapted, total, remapped) = adapt_xml_text_with_resolver_detailed(&xml, &resolver);
    assert_eq!((total, remapped), (1, 1));
    assert!(adapted.contains(r#"w:eastAsia="Fallback""#));
}

#[test]
fn test_is_text_part_requires_xml_suffix_for_headers_footers() {
    assert!(is_text_part("word/header1.xml"));
    assert!(is_text_part("word/footer2.xml"));
    assert!(!is_text_part("word/header1.xml.rels"));
    assert!(!is_text_part("word/footer_bg.png"));
}
