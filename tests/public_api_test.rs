//! WorDF public byte-level API consumer test.
//! Demonstrates usage from an external Rust crate calling `wordf::convert`.
//! License: GPL-3.0-or-later

use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use wordf::{convert, ConversionErrorKind, ConversionOptions, InputFormat};

fn make_test_docx(text: &str) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();

        writer.start_file("[Content_Types].xml", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
            )
            .unwrap();

        writer.start_file("_rels/.rels", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
            )
            .unwrap();

        writer.start_file("word/document.xml", opt).unwrap();
        let doc_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>{}</w:t></w:r></w:p>
  </w:body>
</w:document>"#,
            text
        );
        writer.write_all(doc_xml.as_bytes()).unwrap();

        writer.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn test_consumer_convert_valid_docx_bytes() {
    let docx = make_test_docx("Hello WorDF Public API Consumer");
    let options = ConversionOptions::default();

    let result = convert(&docx, &options).expect("Conversion of valid DOCX should succeed");

    assert!(!result.pdf.is_empty(), "PDF bytes must not be empty");
    assert!(
        result.pdf.starts_with(b"%PDF-"),
        "PDF must start with %PDF- header"
    );
    assert!(
        result.page_count >= 1,
        "Real page count must be >= 1, got {}",
        result.page_count
    );
}

#[test]
fn test_consumer_reject_invalid_magic_bytes() {
    let invalid_bytes = b"This is a plain text file, not a Word document.";
    let options = ConversionOptions::default();

    let err = convert(invalid_bytes, &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedFormat);
}

#[test]
fn test_consumer_reject_rtf_format() {
    let rtf_bytes =
        b"{\\rtf1\\ansi\\deff0 {\\fonttbl {\\f0 Courier;}} \\f0\\fs20 Hello Word!\\par}";
    let options = ConversionOptions::default();

    let err = convert(rtf_bytes, &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedFormat);
}

#[test]
fn test_consumer_reject_html_format() {
    let html_bytes = b"<!DOCTYPE html><html><body><h1>Document</h1></body></html>";
    let options = ConversionOptions::default();

    let err = convert(html_bytes, &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedFormat);
}

#[test]
fn test_consumer_reject_encrypted_package() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();
        writer.start_file("[Content_Types].xml", opt).unwrap();
        writer.write_all(b"<Types/>").unwrap();
        writer.start_file("EncryptedPackage", opt).unwrap();
        writer.write_all(b"encrypted data stream").unwrap();
        writer.finish().unwrap();
    }
    let encrypted_docx = buf.into_inner();

    let options = ConversionOptions::default();
    let err = convert(&encrypted_docx, &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::Encrypted);
}

#[test]
fn test_consumer_reject_encrypted_cfb_package() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut comp = cfb::CompoundFile::create(&mut cursor).unwrap();
        let mut stream = comp.create_new_stream("/EncryptedPackage").unwrap();
        stream.write_all(b"encrypted office data stream").unwrap();
    }
    let encrypted_cfb = cursor.into_inner();

    let options = ConversionOptions::default();
    let err = convert(&encrypted_cfb, &options).unwrap_err();
    assert_eq!(
        err.kind,
        ConversionErrorKind::Encrypted,
        "CFB container with EncryptedPackage stream must be classified as Encrypted (exit code 3)"
    );
}

#[test]
fn test_consumer_reject_oversized_input() {
    // 129 MiB dummy input
    let fake_oversized = vec![0u8; 129 * 1024 * 1024];
    let options = ConversionOptions::default();

    let err = convert(&fake_oversized, &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::ResourceLimit);
}

#[test]
fn test_consumer_format_mismatch() {
    let docx = make_test_docx("Format mismatch test");
    let options = ConversionOptions {
        format: InputFormat::Doc, // Expect DOC but provide DOCX
        ..Default::default()
    };

    let err = convert(&docx, &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedFormat);
}

#[test]
fn test_consumer_reject_generic_zip_unsupported_format() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();
        writer.start_file("hello.txt", opt).unwrap();
        writer.write_all(b"Hello world from generic zip").unwrap();
        writer.finish().unwrap();
    }
    let generic_zip = buf.into_inner();
    let options = ConversionOptions::default();

    let err = convert(&generic_zip, &options).unwrap_err();
    assert_eq!(
        err.kind,
        ConversionErrorKind::UnsupportedFormat,
        "Structurally valid generic ZIP without Office features must return UnsupportedFormat (exit code 3)"
    );
}

#[test]
fn test_consumer_reject_xlsx_unsupported_format() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();
        writer.start_file("[Content_Types].xml", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
</Types>"#,
            )
            .unwrap();

        writer.start_file("_rels/.rels", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            )
            .unwrap();

        writer.start_file("xl/workbook.xml", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets/></workbook>"#,
            )
            .unwrap();

        writer.finish().unwrap();
    }
    let xlsx_bytes = buf.into_inner();
    let options = ConversionOptions::default();

    let err = convert(&xlsx_bytes, &options).unwrap_err();
    assert_eq!(
        err.kind,
        ConversionErrorKind::UnsupportedFormat,
        "Non-Word OOXML packages (XLSX) must return UnsupportedFormat (exit code 3)"
    );
}

#[test]
fn test_consumer_reject_garbage_zip_corrupt_input() {
    let garbage_zip = b"PK\x03\x04\x14\x00\x00\x00\x08\x00invalid_garbage_corrupt_data";
    let options = ConversionOptions::default();

    let err = convert(garbage_zip, &options).unwrap_err();
    assert_eq!(
        err.kind,
        ConversionErrorKind::CorruptInput,
        "Corrupted/unparseable ZIP archive must maintain CorruptInput (exit code 5)"
    );
}

#[test]
#[cfg(feature = "embedded-cjk-font")]
fn test_consumer_convert_chinese_docx_with_default_embedded_font() {
    let docx = make_test_docx("你好世界，独立离线中文字体方案测试。");
    // Completely default options: no fallback font name specified, no system font path.
    let options = ConversionOptions::default();

    let result = convert(&docx, &options)
        .expect("Conversion of CJK DOCX with default embedded font must succeed");

    assert!(!result.pdf.is_empty(), "PDF bytes must not be empty");
    assert!(
        result.pdf.starts_with(b"%PDF-"),
        "PDF must start with %PDF- header"
    );
    assert!(
        result.page_count >= 1,
        "Real page count must be >= 1, got {}",
        result.page_count
    );

    // Verify diagnostic warning was emitted for CJK fallback mapping to the embedded font
    let has_font_fallback = result
        .warnings
        .iter()
        .any(|w| w.code == "font.fallback" && w.message.contains(wordf::EMBEDDED_CJK_FONT_NAME));
    assert!(
        has_font_fallback,
        "Warnings must contain font.fallback diagnostic referencing '{}', got: {:?}",
        wordf::EMBEDDED_CJK_FONT_NAME,
        result.warnings
    );
}

#[test]
#[cfg(feature = "embedded-cjk-font")]
fn test_consumer_embedded_font_cmap_coverage_and_fail_fast() {
    let font_bytes = wordf::embedded_cjk_font_bytes();
    assert!(
        !font_bytes.is_empty(),
        "Embedded font bytes must not be empty"
    );

    let cmap =
        wordf::FontCmap::from_bytes(font_bytes).expect("Embedded font cmap parsing must succeed");

    // Standard characters must be covered
    let common_chars = [
        '你', '好', '世', '界', '中', '文', '测', '试', '牢', '一', '桥', '梁', '栏', '杆', '固',
    ];
    for &ch in &common_chars {
        assert!(
            cmap.has_glyph(ch, font_bytes),
            "Embedded font must have glyph for '{}' (U+{:04X})",
            ch,
            ch as u32
        );
    }

    // A character outside the font's coverage must fail fast during DOCX conversion
    let unmapped_char = '\u{323AF}';
    assert!(!cmap.has_glyph(unmapped_char, font_bytes));

    let docx_unmapped = make_test_docx(&format!("正常文本与生僻字{}", unmapped_char));
    let options = ConversionOptions::default();

    let err = convert(&docx_unmapped, &options)
        .expect_err("Unmapped CJK character must fail fast with MissingFont");
    assert_eq!(err.kind, ConversionErrorKind::MissingFont);
    assert!(
        err.message.contains("Font diagnostic failure"),
        "Message: {}",
        err.message
    );
}

#[test]
#[cfg(feature = "embedded-cjk-font")]
fn test_consumer_embedded_font_family_names() {
    let font_bytes = wordf::embedded_cjk_font_bytes();
    let names = wordf::font::extract_font_family_names(font_bytes);
    assert!(
        names.contains(&wordf::EMBEDDED_CJK_FONT_NAME.to_string()),
        "Extracted names {:?} must contain '{}'",
        names,
        wordf::EMBEDDED_CJK_FONT_NAME
    );
}

#[cfg(not(feature = "embedded-cjk-font"))]
static SYSTEM_FONT_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(not(feature = "embedded-cjk-font"))]
struct EnvVarGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

#[cfg(not(feature = "embedded-cjk-font"))]
impl EnvVarGuard {
    fn set(vars: &[(&'static str, Option<&std::ffi::OsStr>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, val) in vars {
            saved.push((key, std::env::var_os(key)));
            match val {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        Self { saved }
    }
}

#[cfg(not(feature = "embedded-cjk-font"))]
impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..).rev() {
            match prev {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[test]
#[cfg(not(feature = "embedded-cjk-font"))]
fn test_consumer_no_embedded_font_cjk_fails_with_missing_font() {
    let _lock = SYSTEM_FONT_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _env = EnvVarGuard::set(&[(
        "WORDF_DISABLE_SYSTEM_FONT_DISCOVERY",
        Some(std::ffi::OsStr::new("1")),
    )]);
    let docx = make_test_docx("你好世界，无内置字体测试。");
    let options = ConversionOptions::default();
    let err = convert(&docx, &options)
        .expect_err("Conversion of CJK DOCX without embedded font must fail with MissingFont");
    assert_eq!(err.kind, ConversionErrorKind::MissingFont);
}

#[test]
#[cfg(not(feature = "embedded-cjk-font"))]
fn test_consumer_no_embedded_font_cjk_discovers_docxide_fonts() {
    let _lock = SYSTEM_FONT_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fonts_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
    assert!(
        fonts_dir.is_dir(),
        "assets/fonts directory must exist at {}",
        fonts_dir.display()
    );
    let _env = EnvVarGuard::set(&[
        ("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY", None),
        ("DOCXIDE_FONTS", Some(fonts_dir.as_os_str())),
    ]);

    let docx = make_test_docx("你好世界，系统字体自动发现测试。");
    let options = ConversionOptions::default();
    let result = convert(&docx, &options)
        .expect("CJK DOCX conversion without embedded-cjk-font should succeed via DOCXIDE_FONTS");
    assert!(!result.pdf.is_empty(), "PDF bytes must not be empty");
    assert!(
        result.pdf.starts_with(b"%PDF-"),
        "PDF must start with %PDF- header"
    );
    assert!(result.page_count >= 1, "Page count must be >= 1");
    assert!(
        result.warnings.iter().any(|w| w.code == "font.fallback"),
        "Expected font.fallback diagnostic warning, got: {:?}",
        result.warnings
    );
}

#[test]
#[cfg(not(feature = "embedded-cjk-font"))]
fn test_consumer_no_embedded_font_ascii_succeeds_without_discovery() {
    let _lock = SYSTEM_FONT_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _env = EnvVarGuard::set(&[(
        "WORDF_DISABLE_SYSTEM_FONT_DISCOVERY",
        Some(std::ffi::OsStr::new("1")),
    )]);
    let docx = make_test_docx("Hello World ASCII only document.");
    let options = ConversionOptions::default();
    let result = convert(&docx, &options)
        .expect("Pure ASCII DOCX conversion must succeed even when system discovery is disabled");
    assert!(!result.pdf.is_empty(), "PDF bytes must not be empty");
    assert!(
        result.pdf.starts_with(b"%PDF-"),
        "PDF must start with %PDF- header"
    );
}

#[test]
fn test_consumer_convert_binary_doc_route_b_sample() {
    let sample_candidates = [
        ".sandbox-test/cargo-home/registry/src/index.crates.io-1949cf8c6b5b557f/rwml-0.1.4/corpus/public/benchmark/sample/floating_text_bearing.doc",
    ];

    let Some(doc_path) = sample_candidates
        .iter()
        .find(|p| std::path::Path::new(p).exists())
    else {
        return;
    };

    let doc_bytes = std::fs::read(doc_path).expect("Failed to read sample DOC file");
    let options = ConversionOptions::default();

    let result = convert(&doc_bytes, &options).expect("Conversion of binary DOC file must succeed");
    assert!(!result.pdf.is_empty(), "PDF bytes must not be empty");
    assert!(
        result.pdf.starts_with(b"%PDF-"),
        "PDF must start with %PDF- header"
    );
    assert!(result.page_count >= 1, "Page count must be >= 1");
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.code == "layout.approximate"),
        "Route B must produce layout.approximate warning diagnostic"
    );
}

#[cfg(feature = "pages")]
#[test]
fn test_consumer_pages_slice_export_api() {
    let docx = make_test_docx("Page 1 text");
    // 1. Valid page 0 (1-based page 1)
    let opts = ConversionOptions {
        pages: Some(vec![0]),
        ..Default::default()
    };
    let res = convert(&docx, &opts).expect("Slice export of page 0 must succeed");
    assert_eq!(res.page_count, 1);
    assert!(res.pdf.starts_with(b"%PDF-"));

    // 2. Out of bounds page index
    let opts_oob = ConversionOptions {
        pages: Some(vec![5]),
        ..Default::default()
    };
    let err = convert(&docx, &opts_oob).expect_err("Out of bounds page must return error");
    assert_eq!(err.kind, ConversionErrorKind::PageOutOfRange);
}

#[cfg(feature = "decrypt")]
#[test]
fn test_consumer_encrypted_docx_roundtrip_api() {
    let docx = make_test_docx("Secret Document Protected Content");
    let password = "TopSecretPassword2026!";
    let encrypted_cfb = wordf::crypto::agile::build_agile_encrypted_cfb_for_test(&docx, password);

    // 1. Missing password -> must return Encrypted error (exit code 3)
    let opts_no_pwd = ConversionOptions::default();
    let err_no_pwd = convert(&encrypted_cfb, &opts_no_pwd)
        .expect_err("Encrypted doc without password must fail");
    assert_eq!(err_no_pwd.kind, ConversionErrorKind::Encrypted);
    assert_eq!(err_no_pwd.kind.exit_code(), 3);
    assert!(err_no_pwd.message.contains("password-protected"));

    // 2. Wrong password -> must return Encrypted error with incorrect password message
    let opts_wrong = ConversionOptions {
        password: Some("WrongPassword999".to_string()),
        ..Default::default()
    };
    let err_wrong = convert(&encrypted_cfb, &opts_wrong)
        .expect_err("Encrypted doc with wrong password must fail");
    assert_eq!(err_wrong.kind, ConversionErrorKind::Encrypted);
    assert_eq!(err_wrong.kind.exit_code(), 3);
    assert!(err_wrong.message.contains("Incorrect password"));

    // 3. Correct password -> must succeed and yield valid PDF
    let opts_correct = ConversionOptions {
        password: Some(password.to_string()),
        ..Default::default()
    };
    let res = convert(&encrypted_cfb, &opts_correct)
        .expect("Decryption and conversion with correct password must succeed");
    assert!(!res.pdf.is_empty());
    assert!(res.pdf.starts_with(b"%PDF-"));
    assert!(res.page_count >= 1);

    // 4. Document analysis with password
    #[cfg(feature = "analyze")]
    {
        let analysis_res = wordf::analyze_document(&encrypted_cfb, &opts_correct)
            .expect("Analysis with correct password must succeed");
        assert_eq!(analysis_res.format_name, "OOXML DOCX");
        assert_eq!(analysis_res.paragraph_count, 1);
    }
}

#[cfg(feature = "metadata")]
#[test]
fn test_consumer_metadata_injection_and_pdf_info() {
    let docx = make_test_docx("Metadata Test Document Content");
    let opts = ConversionOptions {
        metadata: Some(wordf::DocumentMetadata {
            title: Some("Annual Financial Report 2026".to_string()),
            author: Some("Finance Department".to_string()),
            subject: Some("Q1 Earnings".to_string()),
            keywords: Some("finance,earnings".to_string()),
        }),
        ..Default::default()
    };

    let result = convert(&docx, &opts).expect("Conversion with metadata must succeed");
    assert!(!result.pdf.is_empty());
    assert!(result.pdf.starts_with(b"%PDF-"));

    let pdf_str = String::from_utf8_lossy(&result.pdf);
    // Info dictionary and XMP metadata checks
    assert!(
        pdf_str.contains("Annual Financial Report 2026"),
        "PDF must embed custom Title"
    );
    assert!(
        pdf_str.contains("Finance Department"),
        "PDF must embed custom Author/Creator"
    );
    assert!(
        pdf_str.contains("Q1 Earnings"),
        "PDF must embed custom Subject"
    );
    assert!(
        pdf_str.contains("finance,earnings"),
        "PDF must embed custom Keywords"
    );

    // Analysis mode check
    #[cfg(feature = "analyze")]
    {
        let analysis =
            wordf::analyze_document(&docx, &opts).expect("Analyze with metadata must succeed");
        assert_eq!(
            analysis.metadata.title.as_deref(),
            Some("Annual Financial Report 2026")
        );
        assert_eq!(
            analysis.metadata.author.as_deref(),
            Some("Finance Department")
        );
    }
}

#[test]
fn test_conversion_options_debug_redacts_password() {
    let opts = ConversionOptions {
        password: Some("SuperSecret123!".to_string()),
        ..Default::default()
    };
    let debug_str = format!("{:?}", opts);
    assert!(!debug_str.contains("SuperSecret123!"));
    assert!(debug_str.contains("<redacted>"));
}

fn make_encrypted_binary_doc_cfb(fib_flags: u16) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut comp = cfb::CompoundFile::create(&mut cursor).unwrap();
        let mut stream = comp.create_new_stream("/WordDocument").unwrap();
        let mut fib_header = [0u8; 32];
        // wIdent for Word 97-2003 binary DOC (0xA5EC)
        fib_header[0..2].copy_from_slice(&0xA5ECu16.to_le_bytes());
        // nFib
        fib_header[2..4].copy_from_slice(&0x00C1u16.to_le_bytes());
        // FIB flags at offset 10..12 (0x0100 = fEncrypted, 0x8000 = fObfuscated)
        fib_header[10..12].copy_from_slice(&fib_flags.to_le_bytes());
        stream.write_all(&fib_header).unwrap();
    }
    cursor.into_inner()
}

#[test]
fn test_consumer_reject_encrypted_binary_doc_fib_flags() {
    for flag in [0x0100u16, 0x8000u16] {
        let encrypted_doc = make_encrypted_binary_doc_cfb(flag);
        let options = ConversionOptions::default();
        let err = convert(&encrypted_doc, &options).unwrap_err();
        assert_eq!(
            err.kind,
            ConversionErrorKind::Encrypted,
            "Binary DOC with FIB flag 0x{:04X} must return Encrypted in all builds",
            flag
        );
    }
}

#[cfg(not(feature = "decrypt"))]
#[test]
fn test_consumer_password_without_decrypt_feature_returns_unsupported_capability() {
    let docx = make_test_docx("Password capability check");
    let secret = "SuperSecretLeakCheck2026!";
    let opts = ConversionOptions {
        password: Some(secret.to_string()),
        ..Default::default()
    };

    let err = convert(&docx, &opts)
        .expect_err("Explicit password without decrypt feature must return UnsupportedCapability");
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedCapability);
    assert!(
        !err.message.contains(secret),
        "Error message must not leak plaintext password: {}",
        err.message
    );
}

#[cfg(not(feature = "pages"))]
#[test]
fn test_consumer_pages_without_pages_feature_returns_unsupported_capability() {
    let docx = make_test_docx("Pages capability check");
    let opts = ConversionOptions {
        pages: Some(vec![0]),
        ..Default::default()
    };

    let err = convert(&docx, &opts)
        .expect_err("Explicit pages without pages feature must return UnsupportedCapability");
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedCapability);
}

#[cfg(not(feature = "metadata"))]
#[test]
fn test_consumer_metadata_without_metadata_feature_returns_unsupported_capability() {
    let docx = make_test_docx("Metadata capability check");
    let opts = ConversionOptions {
        metadata: Some(wordf::DocumentMetadata {
            title: Some("Restricted Metadata Title".to_string()),
            author: None,
            subject: None,
            keywords: None,
        }),
        ..Default::default()
    };

    let err = convert(&docx, &opts)
        .expect_err("Explicit metadata without metadata feature must return UnsupportedCapability");
    assert_eq!(err.kind, ConversionErrorKind::UnsupportedCapability);
}

#[test]
fn test_consumer_reject_docx_drive_letter_colon_path() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();

        writer.start_file("[Content_Types].xml", opt).unwrap();
        writer.write_all(b"<Types/>").unwrap();

        writer.start_file("_rels/.rels", opt).unwrap();
        writer.write_all(b"<Relationships/>").unwrap();

        writer.start_file("word/document.xml", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();

        writer.start_file("C:word/evil.xml", opt).unwrap();
        writer.write_all(b"<evil/>").unwrap();

        writer.finish().unwrap();
    }
    let docx = buf.into_inner();
    let err = convert(&docx, &ConversionOptions::default())
        .expect_err("DOCX containing ':' drive-letter path must be rejected");
    assert_eq!(err.kind, ConversionErrorKind::CorruptInput);
}

#[test]
fn test_consumer_reject_docx_case_insensitive_duplicate_entry() {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();

        writer.start_file("[Content_Types].xml", opt).unwrap();
        writer.write_all(b"<Types/>").unwrap();

        writer.start_file("_rels/.rels", opt).unwrap();
        writer.write_all(b"<Relationships/>").unwrap();

        writer.start_file("word/document.xml", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>First</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();

        writer.start_file("word/DOCUMENT.xml", opt).unwrap();
        writer
            .write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Second</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();

        writer.finish().unwrap();
    }
    let docx = buf.into_inner();
    let err = convert(&docx, &ConversionOptions::default())
        .expect_err("DOCX with ASCII case-insensitive duplicate entry must be rejected");
    assert_eq!(err.kind, ConversionErrorKind::CorruptInput);
}

/// Build a DOCX with one extra entry whose stored name is `raw_name`, byte for byte.
fn make_docx_with_raw_entry_name(raw_name: &[u8]) -> Vec<u8> {
    // Written as ASCII first, then patched in the local and central headers (names carry no CRC).
    let placeholder = "@".repeat(raw_name.len());
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default();
        for (name, body) in [
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            ),
            (
                "word/document.xml",
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>"#,
            ),
            (placeholder.as_str(), "extra"),
        ] {
            writer.start_file(name, opt).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    let mut docx = buf.into_inner();
    let positions: Vec<usize> = docx
        .windows(raw_name.len())
        .enumerate()
        .filter(|(_, window)| *window == placeholder.as_bytes())
        .map(|(pos, _)| pos)
        .collect();
    assert_eq!(
        positions.len(),
        2,
        "expected local and central header names"
    );
    for pos in positions {
        docx[pos..pos + raw_name.len()].copy_from_slice(raw_name);
    }
    docx
}

#[test]
fn test_consumer_non_utf8_entry_names_still_checked() {
    // Names that are not UTF-8 must not slip past the path and duplicate checks.
    for raw_name in [
        b"../evil\xff.xml".as_slice(),
        b"/evil\xff.xml".as_slice(),
        b"C:evil\xff.xml".as_slice(),
    ] {
        let docx = make_docx_with_raw_entry_name(raw_name);
        let err = convert(&docx, &ConversionOptions::default())
            .expect_err("unsafe non-UTF-8 entry name must be rejected");
        assert_eq!(err.kind, ConversionErrorKind::CorruptInput);
        assert!(
            err.message.contains("Illegal path traversal"),
            "unexpected message: {}",
            err.message
        );
    }
}

#[test]
fn test_consumer_harmless_non_utf8_entry_name_converts() {
    let docx = make_docx_with_raw_entry_name(b"word/extra\xff.bin");
    let output = convert(&docx, &ConversionOptions::default())
        .expect("harmless non-UTF-8 entry name must not block conversion");
    assert!(output.pdf.starts_with(b"%PDF-"));
}

#[test]
fn test_consumer_reject_docx_duplicate_entry_names() {
    // Readers disagree on which copy wins, so the same file could show different text.
    for raw_name in [
        b"word/DOCUMENT.xml".as_slice(), // differs from the main part only by ASCII case
        b"word/document.xml".as_slice(), // exact duplicate, which `ZipArchive` collapses to one
    ] {
        let docx = make_docx_with_raw_entry_name(raw_name);
        let err = convert(&docx, &ConversionOptions::default())
            .expect_err("DOCX with duplicate entry names must be rejected");
        assert_eq!(err.kind, ConversionErrorKind::CorruptInput);
        assert!(
            err.message.contains("Duplicate ZIP entry"),
            "unexpected message for {:?}: {}",
            String::from_utf8_lossy(raw_name),
            err.message
        );
    }
}

/// Build a DOCX around `body`, plus extra parts given as (relationship type, target, content).
fn make_docx_with_related_parts(body: &str, parts: &[(&str, &str, &str)]) -> Vec<u8> {
    let mut rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (i, (rel_type, target, _)) in parts.iter().enumerate() {
        rels.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{}" Target="{}"/>"#,
            i + 1,
            rel_type,
            target
        ));
    }
    rels.push_str("</Relationships>");
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><w:body><w:p><w:r><w:t>Before</w:t></w:r></w:p>{body}<w:p><w:r><w:t>After</w:t></w:r></w:p></w:body></w:document>"#
    );

    let mut entries = vec![
        (
            "[Content_Types].xml".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="html" ContentType="text/html"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        ("word/document.xml".to_string(), document.as_str()),
        ("word/_rels/document.xml.rels".to_string(), rels.as_str()),
    ];
    for (_, target, content) in parts {
        // Absolute targets name the part from the package root.
        let name = match target.strip_prefix('/') {
            Some(absolute) => absolute.to_string(),
            None => format!("word/{target}"),
        };
        entries.push((name, content));
    }

    let mut buf = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(&mut buf);
    for (name, content) in entries {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
    buf.into_inner()
}

#[test]
fn test_consumer_huge_chart_point_index_is_bounded() {
    // The point index sizes an allocation, so an absurd one used to crash the process.
    let chart = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:plotArea><c:barChart><c:barDir val="col"/><c:ser><c:idx val="0"/><c:order val="0"/><c:val><c:numRef><c:numCache><c:pt idx="0"><c:v>3</c:v></c:pt><c:pt idx="{}"><c:v>5</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>"#,
        usize::MAX - 1
    );
    let docx = make_docx_with_related_parts(
        r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="3600000" cy="1800000"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart r:id="rId1"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        &[("chart", "charts/chart1.xml", &chart)],
    );
    let output = convert(&docx, &ConversionOptions::default())
        .expect("chart with an absurd point index must still convert");
    assert!(output.pdf.starts_with(b"%PDF-"));
}

#[test]
fn test_consumer_huge_html_colspan_is_bounded() {
    let html = format!(
        r#"<html><body><table><tr><td>A</td><td colspan="{}">B</td></tr></table></body></html>"#,
        usize::MAX - 1
    );
    let docx = make_docx_with_related_parts(
        r#"<w:altChunk r:id="rId1"/>"#,
        &[("aFChunk", "/word/chunk.html", &html)],
    );
    let output = convert(&docx, &ConversionOptions::default())
        .expect("HTML table with an absurd colspan must still convert");
    assert!(output.pdf.starts_with(b"%PDF-"));
}

#[test]
fn test_consumer_huge_table_grid_span_is_bounded() {
    let docx = make_docx_with_related_parts(
        r#"<w:tbl><w:tr><w:trPr><w:gridBefore w:val="65535"/></w:trPr><w:tc><w:tcPr><w:gridSpan w:val="65535"/></w:tcPr><w:p><w:r><w:t>Safe</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        &[],
    );
    let output = convert(&docx, &ConversionOptions::default())
        .expect("table with an absurd gridSpan must still convert");
    assert!(output.pdf.starts_with(b"%PDF-"));
}

/// Characters the embedded font lacks are drawn with other installed fonts, one per
/// character if need be; a character nobody has still fails the conversion.
#[test]
#[cfg(all(windows, feature = "embedded-cjk-font"))]
fn test_missing_glyphs_drawn_with_other_installed_fonts() {
    // U+7A82 is in SimSun, U+2A6D0 only in SimSun-ExtB.
    let fonts = std::path::Path::new(r"C:\Windows\Fonts");
    if !fonts.join("simsun.ttc").exists() || !fonts.join("simsunb.ttf").exists() {
        eprintln!("skipped: SimSun or SimSun-ExtB is not installed");
        return;
    }
    let options = ConversionOptions::default();
    let out = convert(&make_test_docx("护栏\u{7A82}固\u{2A6D0}"), &options).unwrap();
    let warning = out
        .warnings
        .iter()
        .find(|w| w.code == "font.glyph_fallback")
        .expect("must warn about substituted glyphs");
    assert!(warning.message.contains("U+7A82"), "{}", warning.message);
    assert!(warning.message.contains("U+2A6D0"), "{}", warning.message);

    let err = convert(&make_test_docx("护栏\u{7A82}固\u{323AF}"), &options).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::MissingFont);
    assert!(err.message.contains("U+323AF"), "{}", err.message);
    assert!(!err.message.contains("U+7A82"), "{}", err.message);
}
