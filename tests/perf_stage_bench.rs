//! Phase 2 staged performance & peak-memory benchmark for WorDF / Toss preview integration.
//!
//! All tests are marked `#[ignore]` so default `cargo test` remains fast.
//! Run with:
//!   cargo test --release --no-default-features --features toss-preview --test perf_stage_bench -- --ignored --nocapture
//!
//! Optional environment variable:
//!   WORDF_BENCH_EXPORT_DIR=/path/to/dir   Export generated corpus files for external reuse (e.g. Windows toss.exe).

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use wordf::docx_adapt::adapt_docx_with_resolver_and_metadata;
use wordf::format::{detect_format_magic, verify_and_detect_format};
use wordf::{convert, ConversionErrorKind, ConversionOptions, InputFormat};

const CHILD_ENV_CASE: &str = "WORDF_BENCH_CHILD_CASE";
const CHILD_ENV_FILE: &str = "WORDF_BENCH_CHILD_FILE";
const EXPORT_ENV_DIR: &str = "WORDF_BENCH_EXPORT_DIR";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleKind {
    Docx,
    Doc,
    MissingFontDocx,
}

struct SampleSpec {
    name: &'static str,
    file_name: &'static str,
    kind: SampleKind,
    bytes: Vec<u8>,
}

struct StageMetrics {
    name: &'static str,
    input_bytes: usize,
    toss_validate: Option<Duration>,
    wordf_verify: Duration,
    rwml_bridge: Option<Duration>,
    docx_adapt: Option<Duration>,
    convert_no_cache: Duration,
    convert_default: Duration,
    convert_warm: Duration,
    pdf_bytes: usize,
    page_count: u32,
    vm_hwm_kib: u64,
    note: String,
}

// ---------------------------------------------------------------------------
// Deterministic CRC32 / Adler32 / Uncompressed-DEFLATE PNG generator (pure std)
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = (s1 + b as u32) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    // Zlib header: CMF=0x78 (DEFLATE, 32K window), FLG=0x01 (no dict, fastest)
    out.push(0x78);
    out.push(0x01);
    let mut offset = 0;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_final = if offset + chunk_len == raw.len() {
            1u8
        } else {
            0u8
        };
        out.push(is_final);
        let len_u16 = chunk_len as u16;
        let nlen_u16 = !len_u16;
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(&nlen_u16.to_le_bytes());
        out.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    if raw.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn make_deterministic_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let stride = 1 + (width as usize) * 3; // filter byte + RGB
    let mut raw = vec![0u8; stride * (height as usize)];
    for y in 0..height as usize {
        let row_start = y * stride;
        raw[row_start] = 0; // Filter type 0 (None)
        for x in 0..width as usize {
            let p = row_start + 1 + x * 3;
            raw[p] = ((x.wrapping_mul(3) + y + seed as usize * 37) & 0xFF) as u8;
            raw[p + 1] = ((y.wrapping_mul(5) + seed as usize * 73) & 0xFF) as u8;
            raw[p + 2] = (((x ^ y) + seed as usize * 19) & 0xFF) as u8;
        }
    }

    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // color type: RGB
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_png_chunk(&mut png, b"IHDR", &ihdr);

    let compressed = zlib_stored(&raw);
    push_png_chunk(&mut png, b"IDAT", &compressed);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

// ---------------------------------------------------------------------------
// Deterministic DOCX / DOC Corpus Builders
// ---------------------------------------------------------------------------

fn build_docx_from_parts(parts: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        for (name, data, method) in parts {
            let opt = SimpleFileOptions::default().compression_method(*method);
            writer.start_file(*name, opt).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

fn default_content_types(extra_overrides: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  {}
</Types>"#,
        extra_overrides
    )
}

fn default_root_rels() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#
}

fn make_simple_docx(paragraphs: &[&str]) -> Vec<u8> {
    let mut body = String::new();
    for p in paragraphs {
        body.push_str(&format!("<w:p><w:r><w:t>{}</w:t></w:r></w:p>\n", p));
    }
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    {}
  </w:body>
</w:document>"#,
        body
    );
    let ct = default_content_types("");
    build_docx_from_parts(&[
        (
            "[Content_Types].xml",
            ct.as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "_rels/.rels",
            default_root_rels().as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "word/document.xml",
            doc_xml.as_bytes(),
            CompressionMethod::Deflated,
        ),
    ])
}

fn make_tables_pages_cjk_docx() -> Vec<u8> {
    let mut body = String::with_capacity(256 * 1024);
    // ~20 pages: 20 sections separated by explicit page breaks, each with mixed CJK/EN
    // headings, paragraphs, and a multi-row table.
    for page_idx in 1..=20 {
        if page_idx > 1 {
            body.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
        }
        body.push_str(&format!(
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>第 {} 章：WorDF 性能与跨页表格基准测试 (Section {})</w:t></w:r></w:p>",
            page_idx, page_idx
        ));
        for p_idx in 1..=6 {
            body.push_str(&format!(
                "<w:p><w:r><w:t>段落 {}-{}: 本文档用于验证中英文混排、段落换行、字形映射以及跨页表格分页渲染性能。Benchmark payload iteration {} for latency and memory profiling.</w:t></w:r></w:p>",
                page_idx, p_idx, p_idx
            ));
        }
        body.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"9000\" w:type=\"dxa\"/></w:tblPr>");
        for row_idx in 1..=14 {
            body.push_str("<w:tr>");
            for col_idx in 1..=4 {
                body.push_str(&format!(
                    "<w:tc><w:p><w:r><w:t>P{}-R{}-C{} 数据单元 Data</w:t></w:r></w:p></w:tc>",
                    page_idx, row_idx, col_idx
                ));
            }
            body.push_str("</w:tr>");
        }
        body.push_str("</w:tbl>");
    }

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{}</w:body>
</w:document>"#,
        body
    );
    let ct = default_content_types("");
    build_docx_from_parts(&[
        (
            "[Content_Types].xml",
            ct.as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "_rels/.rels",
            default_root_rels().as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "word/document.xml",
            doc_xml.as_bytes(),
            CompressionMethod::Deflated,
        ),
    ])
}

fn make_multi_image_large_docx() -> Vec<u8> {
    // 4 high-resolution PNG images (1280x960 RGB, ~3.68 MB each uncompressed) + text
    let img1 = make_deterministic_png(1280, 960, 1);
    let img2 = make_deterministic_png(1280, 960, 2);
    let img3 = make_deterministic_png(1280, 960, 3);
    let img4 = make_deterministic_png(1280, 960, 4);

    let mut rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for idx in 1..=4 {
        rels.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image{}.png"/>"#,
            idx, idx
        ));
    }
    rels.push_str("</Relationships>");

    let mut body = String::new();
    for idx in 1..=4 {
        body.push_str(&format!(
            "<w:p><w:r><w:t>High-Resolution Embedded PNG Image #{} (1280x960)</w:t></w:r></w:p>",
            idx
        ));
        body.push_str(&format!(
            r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="4572000" cy="3429000"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:embed="rId{}"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
            idx
        ));
    }

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{}</w:body>
</w:document>"#,
        body
    );
    let ct = default_content_types("");
    build_docx_from_parts(&[
        (
            "[Content_Types].xml",
            ct.as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "_rels/.rels",
            default_root_rels().as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "word/_rels/document.xml.rels",
            rels.as_bytes(),
            CompressionMethod::Deflated,
        ),
        (
            "word/document.xml",
            doc_xml.as_bytes(),
            CompressionMethod::Deflated,
        ),
        ("word/media/image1.png", &img1, CompressionMethod::Deflated),
        ("word/media/image2.png", &img2, CompressionMethod::Deflated),
        ("word/media/image3.png", &img3, CompressionMethod::Deflated),
        ("word/media/image4.png", &img4, CompressionMethod::Deflated),
    ])
}

fn make_chart_aux_heavy_docx() -> Vec<u8> {
    const CHART_COUNT: usize = 12;
    let mut overrides = String::new();
    let mut doc_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    let mut body = String::from(
        "<w:p><w:r><w:t>Auxiliary Chart &amp; Relationship Heavy Document</w:t></w:r></w:p>",
    );

    let mut owned_parts: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 1..=CHART_COUNT {
        overrides.push_str(&format!(
            r#"<Override PartName="/word/charts/chart{}.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/>"#,
            i
        ));
        doc_rels.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart{}.xml"/>"#,
            i, i
        ));
        body.push_str(&format!(
            "<w:p><w:r><w:t>Chart section #{}: quarterly metrics summary.</w:t></w:r></w:p>",
            i
        ));

        // Build ~250 KB chart XML per chart (~3 MB total auxiliary XML across 12 charts)
        let mut chart_xml = String::with_capacity(260 * 1024);
        chart_xml.push_str(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><c:chart><c:plotArea><c:barChart><c:ser><c:val><c:numRef><c:numCache>"#,
        );
        for pt in 0..4500 {
            chart_xml.push_str(&format!(
                "<c:pt idx=\"{}\"><c:v>{}</c:v></c:pt>",
                pt,
                (pt * i) % 1000
            ));
        }
        chart_xml.push_str(
            "</c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>",
        );
        owned_parts.push((
            format!("word/charts/chart{}.xml", i),
            chart_xml.into_bytes(),
        ));

        let chart_rels = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartUserShapes" Target="../drawings/drawing{}.xml"/>
</Relationships>"#,
            i
        );
        owned_parts.push((
            format!("word/charts/_rels/chart{}.xml.rels", i),
            chart_rels.into_bytes(),
        ));
    }
    doc_rels.push_str("</Relationships>");

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{}</w:body>
</w:document>"#,
        body
    );
    let ct = default_content_types(&overrides);

    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in [
            ("[Content_Types].xml", ct.as_bytes()),
            ("_rels/.rels", default_root_rels().as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
        ] {
            writer.start_file(name, opt).unwrap();
            writer.write_all(data).unwrap();
        }
        for (name, data) in &owned_parts {
            writer.start_file(name, opt).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

fn make_long_binary_doc(paragraph_count: usize) -> Vec<u8> {
    // Construct a deterministic Word 97-2003 binary DOC (CFB with /WordDocument and /1Table).
    // Follows rwml's FIB + CLX piece-table layout.
    let mut text = String::with_capacity(paragraph_count * 120);
    for i in 1..=paragraph_count {
        text.push_str(&format!(
            "Paragraph {:04}: Route B binary DOC benchmark payload with multi-line wrapping and layout evaluation text.\r",
            i
        ));
    }
    let utf16: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let ccp_text = text.encode_utf16().count() as u32;

    let mut word = vec![0u8; 0x200];
    word[0] = 0xEC; // wIdent = 0xA5EC
    word[1] = 0xA5;
    word[2..4].copy_from_slice(&0x00C1u16.to_le_bytes()); // nFib = 0x00C1 (Word 97)
    word[0x0A..0x0C].copy_from_slice(&0x0200u16.to_le_bytes()); // fWhichTblStm = 1Table
    word[0x14..0x16].copy_from_slice(&0x0409u16.to_le_bytes()); // lid = en-US
    word[32] = 14; // csw
    word[34 + 28] = 22; // cslw
    let rglw = 34 + 28 + 2;
    let fclcb = rglw + 22 * 4 + 2;
    word.resize(fclcb + 75 * 8, 0);

    // ccpText at rglw + 3 * 4
    word[rglw + 3 * 4..rglw + 3 * 4 + 4].copy_from_slice(&ccp_text.to_le_bytes());

    let fc1 = word.len();
    word.extend_from_slice(&utf16);

    // 1Table: CLX = Pcdt(0x02) + lcb + PlcPcd (1 piece, UTF-16LE)
    let mut plc = Vec::new();
    plc.extend_from_slice(&0u32.to_le_bytes());
    plc.extend_from_slice(&ccp_text.to_le_bytes());
    plc.extend_from_slice(&0u16.to_le_bytes()); // PCD flags
    plc.extend_from_slice(&(fc1 as u32).to_le_bytes()); // uncompressed fc
    plc.extend_from_slice(&0u16.to_le_bytes()); // prm

    let mut clx = Vec::new();
    clx.push(0x02);
    clx.extend_from_slice(&(plc.len() as u32).to_le_bytes());
    clx.extend_from_slice(&plc);

    // fcClx / lcbClx at fclcb + 33 * 8
    word[fclcb + 33 * 8..fclcb + 33 * 8 + 4].copy_from_slice(&0u32.to_le_bytes());
    word[fclcb + 33 * 8 + 4..fclcb + 33 * 8 + 8].copy_from_slice(&(clx.len() as u32).to_le_bytes());

    let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    comp.create_stream("/WordDocument")
        .unwrap()
        .write_all(&word)
        .unwrap();
    comp.create_stream("/1Table")
        .unwrap()
        .write_all(&clx)
        .unwrap();
    comp.flush().unwrap();
    comp.into_inner().into_inner()
}

fn build_all_samples() -> Vec<SampleSpec> {
    let missing_font_text = if wordf::font::has_embedded_cjk_font() {
        "生僻字缺失字体测试：\u{2A6D0}"
    } else {
        "你好世界，无 CJK 字体报错路径基准测试。"
    };
    vec![
        SampleSpec {
            name: "small_en",
            file_name: "small_en.docx",
            kind: SampleKind::Docx,
            bytes: make_simple_docx(&[
                "WorDF Phase 2 Benchmark: Small English Document.",
                "Single-page baseline measurement for startup and layout overhead.",
            ]),
        },
        SampleSpec {
            name: "small_cjk",
            file_name: "small_cjk.docx",
            kind: SampleKind::Docx,
            bytes: make_simple_docx(&[
                "WorDF 第二阶段基准测试：小型中文文档。",
                "用于量化中文字体适配与基础排版开销。",
            ]),
        },
        SampleSpec {
            name: "tables_pages_cjk",
            file_name: "tables_pages_cjk.docx",
            kind: SampleKind::Docx,
            bytes: make_tables_pages_cjk_docx(),
        },
        SampleSpec {
            name: "multi_image_large",
            file_name: "multi_image_large.docx",
            kind: SampleKind::Docx,
            bytes: make_multi_image_large_docx(),
        },
        SampleSpec {
            name: "chart_aux_heavy",
            file_name: "chart_aux_heavy.docx",
            kind: SampleKind::Docx,
            bytes: make_chart_aux_heavy_docx(),
        },
        SampleSpec {
            name: "long_doc_route_b",
            file_name: "long_doc_route_b.doc",
            kind: SampleKind::Doc,
            bytes: make_long_binary_doc(400),
        },
        SampleSpec {
            name: "missing_font_cjk",
            file_name: "missing_font_cjk.docx",
            kind: SampleKind::MissingFontDocx,
            bytes: make_simple_docx(&[missing_font_text]),
        },
    ]
}

// ---------------------------------------------------------------------------
// Simulated Toss validate_package (mirrors .agents/toss-ref/src/backend/word_pdf.rs)
// ---------------------------------------------------------------------------

fn sanitize_zip_path_sim(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.contains('\\') || raw.starts_with('/') || raw.contains(':') {
        return Err(format!("Illegal zip path: {raw}"));
    }
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(format!("Path traversal in zip path: {raw}"));
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err(format!("Empty normalized zip path: {raw}"));
    }
    Ok(parts.join("/"))
}

fn toss_validate_package_sim(bytes: &[u8]) -> Result<(), String> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("Invalid DOCX package: {e}"))?;
    if archive.len() > 10_000 {
        return Err("DOCX conversion exceeds 10000 package parts".to_string());
    }
    let mut total = 0u64;
    let mut names = HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("Invalid DOCX entry: {e}"))?;
        let name = sanitize_zip_path_sim(&entry.name().map_err(|e| e.to_string())?)?;
        if !names.insert(name.to_ascii_lowercase()) {
            return Err("DOCX conversion package has duplicate part names".to_string());
        }
        let limit = if name.eq_ignore_ascii_case("word/document.xml") {
            16 * 1024 * 1024
        } else if name.ends_with(".xml") || name.ends_with(".rels") {
            2 * 1024 * 1024
        } else {
            20 * 1024 * 1024
        };
        let remaining = (64 * 1024 * 1024u64).saturating_sub(total);
        let count = std::io::copy(
            &mut Read::by_ref(&mut entry).take(limit.min(remaining) + 1),
            &mut std::io::sink(),
        )
        .map_err(|e| format!("DOCX part could not be read: {e}"))?;
        if count > limit || count > remaining {
            return Err("DOCX conversion package exceeds part/64 MiB budget".to_string());
        }
        total += count;
    }
    if !names.contains("word/document.xml") {
        return Err("DOCX conversion requires word/document.xml".to_string());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Options helper & Linux VmHWM reader
// ---------------------------------------------------------------------------

fn options_for_sample(sample_name: &str, kind: SampleKind) -> ConversionOptions {
    if kind == SampleKind::MissingFontDocx {
        return ConversionOptions::default();
    }
    if !wordf::font::has_embedded_cjk_font()
        && matches!(sample_name, "small_cjk" | "tables_pages_cjk")
    {
        // In toss-preview (no embedded-cjk-font) on Linux without system CJK fonts,
        // supply an available system font name without bytes so cmap preflight is bypassed
        // and full layout/PDF stages can still be benchmarked.
        return ConversionOptions {
            fallback_font_name: Some("DejaVu Sans".to_string()),
            available_font_names: vec!["DejaVu Sans".to_string()],
            ..Default::default()
        };
    }
    ConversionOptions::default()
}

fn read_linux_vm_hwm_kib() -> u64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            if let Some(num_str) = rest.split_whitespace().next() {
                if let Ok(kb) = num_str.parse::<u64>() {
                    return kb;
                }
            }
        }
    }
    0
}

fn run_child_case(case_name: &str) {
    let path_str = std::env::var(CHILD_ENV_FILE).expect("missing child file path");
    let bytes = fs::read(&path_str).expect("failed to read child sample file");
    let kind = if case_name == "missing_font_cjk" {
        SampleKind::MissingFontDocx
    } else if case_name.ends_with("_doc") || case_name == "long_doc_route_b" {
        SampleKind::Doc
    } else {
        SampleKind::Docx
    };
    let opts = options_for_sample(case_name, kind);
    let t0 = Instant::now();
    let res = convert(&bytes, &opts);
    let elapsed_us = t0.elapsed().as_micros();
    let vm_hwm_kib = read_linux_vm_hwm_kib();

    match res {
        Ok(out) => {
            println!(
                "BENCH_CHILD_RESULT|{}|{}|{}|{}|OK",
                elapsed_us,
                out.pdf.len(),
                out.page_count,
                vm_hwm_kib
            );
        }
        Err(err) => {
            println!(
                "BENCH_CHILD_RESULT|{}|0|0|{}|ERR:{:?}",
                elapsed_us, vm_hwm_kib, err.kind
            );
        }
    }
}

fn invoke_isolated_child(
    case_name: &str,
    file_path: &Path,
    no_font_cache: bool,
) -> (Duration, usize, u32, u64, String) {
    let exe = std::env::current_exe().expect("current_exe");
    let mut cmd = Command::new(exe);
    cmd.args([
        "--exact",
        "bench_phase2_stage_quantification",
        "--ignored",
        "--nocapture",
    ])
    .env(CHILD_ENV_CASE, case_name)
    .env(CHILD_ENV_FILE, file_path);

    if no_font_cache {
        cmd.env("DOCXIDE_NO_FONT_CACHE", "1");
    } else {
        cmd.env_remove("DOCXIDE_NO_FONT_CACHE");
    }

    if case_name == "missing_font_cjk" {
        cmd.env("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY", "1");
    } else {
        cmd.env_remove("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY");
    }

    let output = cmd.output().expect("failed to spawn child bench process");
    assert!(
        output.status.success(),
        "child bench process failed for {}: {}",
        case_name,
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|l| l.starts_with("BENCH_CHILD_RESULT|"))
        .unwrap_or_else(|| panic!("missing BENCH_CHILD_RESULT in child stdout:\n{stdout}"));
    let parts: Vec<&str> = line.split('|').collect();
    assert_eq!(parts.len(), 6, "unexpected child result line: {line}");

    let elapsed_us: u64 = parts[1].parse().unwrap();
    let pdf_bytes: usize = parts[2].parse().unwrap();
    let page_count: u32 = parts[3].parse().unwrap();
    let vm_hwm_kib: u64 = parts[4].parse().unwrap();
    let status = parts[5].to_string();

    (
        Duration::from_micros(elapsed_us),
        pdf_bytes,
        page_count,
        vm_hwm_kib,
        status,
    )
}

fn fmt_ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1000.0)
}

fn fmt_opt_ms(d: Option<Duration>) -> String {
    match d {
        Some(v) => fmt_ms(v),
        None => "N/A".to_string(),
    }
}

#[test]
#[ignore]
fn bench_phase2_stage_quantification() {
    if let Ok(case_name) = std::env::var(CHILD_ENV_CASE) {
        run_child_case(&case_name);
        return;
    }

    let samples = build_all_samples();

    // Determine corpus directory (export if WORDF_BENCH_EXPORT_DIR is set, else temp dir).
    let (work_dir, cleanup_temp): (PathBuf, bool) = match std::env::var_os(EXPORT_ENV_DIR) {
        Some(dir) if !dir.is_empty() => {
            let p = PathBuf::from(dir);
            fs::create_dir_all(&p).expect("create WORDF_BENCH_EXPORT_DIR");
            (p, false)
        }
        _ => {
            let p =
                std::env::temp_dir().join(format!("wordf_perf_stage_bench_{}", std::process::id()));
            fs::create_dir_all(&p).expect("create temp bench dir");
            (p, true)
        }
    };

    let mut results = Vec::with_capacity(samples.len());

    for sample in &samples {
        let sample_path = work_dir.join(sample.file_name);
        fs::write(&sample_path, &sample.bytes).expect("write bench sample file");

        // 1. Simulated Toss validate_package (for DOCX)
        let toss_validate = if detect_format_magic(&sample.bytes) == Some(InputFormat::Docx) {
            let t0 = Instant::now();
            toss_validate_package_sim(&sample.bytes).expect("toss validate_package_sim");
            Some(t0.elapsed())
        } else {
            None
        };

        // 2. wordf::format::verify_and_detect_format
        let t_verify = Instant::now();
        let (detected_fmt, _) =
            verify_and_detect_format(&sample.bytes, InputFormat::Auto).expect("verify_and_detect");
        let wordf_verify = t_verify.elapsed();

        // 3. DOC rwml bridge (if DOC) + 4. docx_adapt
        let opts = options_for_sample(sample.name, sample.kind);
        let resolver = opts.font_resolver();

        let (rwml_bridge, docx_adapt) = match detected_fmt {
            InputFormat::Doc => {
                let t_doc = Instant::now();
                let doc = rwml::Document::open(&sample.bytes).expect("rwml open doc");
                let bridged_docx = rwml::try_write_docx(&doc.model()).expect("rwml try_write_docx");
                let bridge_dur = t_doc.elapsed();

                let t_adapt = Instant::now();
                let _ = adapt_docx_with_resolver_and_metadata(&bridged_docx, &resolver, None)
                    .expect("docx_adapt on bridged doc");
                let adapt_dur = t_adapt.elapsed();
                (Some(bridge_dur), Some(adapt_dur))
            }
            InputFormat::Docx => {
                let t_adapt = Instant::now();
                let _ = adapt_docx_with_resolver_and_metadata(&sample.bytes, &resolver, None)
                    .expect("docx_adapt");
                (None, Some(t_adapt.elapsed()))
            }
            InputFormat::Auto => unreachable!(),
        };

        // 5. Cold child process wordf::convert with DOCXIDE_NO_FONT_CACHE=1
        let (convert_no_cache, pdf_bytes, page_count, vm_hwm_kib, status_nc) =
            invoke_isolated_child(sample.name, &sample_path, true);

        // 6. Cold child process wordf::convert with default mode (cache enabled)
        let (convert_default, _, _, _, status_def) =
            invoke_isolated_child(sample.name, &sample_path, false);

        // 7. Warm in-process wordf::convert
        let prev_disable_discovery = if sample.kind == SampleKind::MissingFontDocx {
            let prev = std::env::var_os("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY");
            std::env::set_var("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY", "1");
            Some(prev)
        } else {
            None
        };
        let t_warm = Instant::now();
        let warm_res = convert(&sample.bytes, &opts);
        let convert_warm = t_warm.elapsed();
        if let Some(prev) = prev_disable_discovery {
            match prev {
                Some(v) => std::env::set_var("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY", v),
                None => std::env::remove_var("WORDF_DISABLE_SYSTEM_FONT_DISCOVERY"),
            }
        }

        if sample.kind == SampleKind::MissingFontDocx {
            let err = warm_res.expect_err("missing_font_cjk must fail with MissingFont");
            assert_eq!(err.kind, ConversionErrorKind::MissingFont);
        } else {
            assert!(warm_res.is_ok(), "warm convert failed for {}", sample.name);
        }

        let note = if status_nc == status_def {
            status_nc
        } else {
            format!("{status_nc}/{status_def}")
        };

        results.push(StageMetrics {
            name: sample.name,
            input_bytes: sample.bytes.len(),
            toss_validate,
            wordf_verify,
            rwml_bridge,
            docx_adapt,
            convert_no_cache,
            convert_default,
            convert_warm,
            pdf_bytes,
            page_count,
            vm_hwm_kib,
            note,
        });
    }

    if cleanup_temp {
        let _ = fs::remove_dir_all(&work_dir);
    }

    println!();
    println!(
        "=== WorDF Phase 2 Staged Benchmark (embedded-cjk-font={}, export_dir={}) ===",
        wordf::font::has_embedded_cjk_font(),
        if cleanup_temp {
            "<temp>"
        } else {
            work_dir.to_str().unwrap_or("<non-utf8>")
        }
    );
    println!(
        "| {:<19} | {:>10} | {:>12} | {:>12} | {:>11} | {:>10} | {:>14} | {:>14} | {:>12} | {:>10} | {:>5} | {:>9} | {:<15} |",
        "Sample",
        "InBytes",
        "TossValidate",
        "WordfVerify",
        "RwmlBridge",
        "DocxAdapt",
        "Conv(NoCache)",
        "Conv(Default)",
        "Conv(Warm)",
        "PdfBytes",
        "Pages",
        "VmHWM",
        "Status"
    );
    println!(
        "|{:-<21}|{:-<12}|{:-<14}|{:-<14}|{:-<13}|{:-<12}|{:-<16}|{:-<16}|{:-<14}|{:-<12}|{:-<7}|{:-<11}|{:-<17}|",
        "", "", "", "", "", "", "", "", "", "", "", "", ""
    );
    for r in &results {
        println!(
            "| {:<19} | {:>10} | {:>12} | {:>12} | {:>11} | {:>10} | {:>14} | {:>14} | {:>12} | {:>10} | {:>5} | {:>6.1} MiB | {:<15} |",
            r.name,
            r.input_bytes,
            fmt_opt_ms(r.toss_validate),
            fmt_ms(r.wordf_verify),
            fmt_opt_ms(r.rwml_bridge),
            fmt_opt_ms(r.docx_adapt),
            fmt_ms(r.convert_no_cache),
            fmt_ms(r.convert_default),
            fmt_ms(r.convert_warm),
            r.pdf_bytes,
            r.page_count,
            r.vm_hwm_kib as f64 / 1024.0,
            r.note
        );
    }
    println!();
}
