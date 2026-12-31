//! Microsoft Word 97-2003 binary DOC (CFB) OLEPS SummaryInformation metadata extraction.
//! License: GPL-3.0-or-later

use std::io::{Cursor, Read};

use encoding_rs::Encoding;

use super::DocumentMetadata;

const PID_CODEPAGE: u32 = 1;
const VT_I2: u32 = 2;

pub const PID_TITLE: u32 = 2;
pub const PID_SUBJECT: u32 = 3;
pub const PID_AUTHOR: u32 = 4;
pub const PID_KEYWORDS: u32 = 5;

pub const VT_LPSTR: u32 = 30;
pub const VT_LPWSTR: u32 = 31;

fn codepage_encoding(codepage: u16) -> Option<&'static Encoding> {
    match codepage {
        874 | 1250..=1258 => Encoding::for_label(format!("windows-{codepage}").as_bytes()),
        932 => Some(encoding_rs::SHIFT_JIS),
        936 => Some(encoding_rs::GBK),
        949 => Some(encoding_rs::EUC_KR),
        950 => Some(encoding_rs::BIG5),
        1200 => Some(encoding_rs::UTF_16LE),
        1201 => Some(encoding_rs::UTF_16BE),
        65001 => Some(encoding_rs::UTF_8),
        _ => None,
    }
}

fn parse_property_string(data: &[u8], encoding: Option<&'static Encoding>) -> Option<String> {
    let vt = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    let str_offset = 4;
    let val_start: usize = 8;

    if vt == VT_LPSTR {
        let len = usize::try_from(u32::from_le_bytes(
            data[str_offset..val_start].try_into().ok()?,
        ))
        .ok()?;
        let val_end = val_start.checked_add(len)?.min(data.len());
        if val_start < val_end {
            let slice = &data[val_start..val_end];
            let decoded = match encoding {
                Some(encoding) => encoding.decode_without_bom_handling(slice).0,
                None => String::from_utf8_lossy(slice),
            };
            let trimmed = decoded.trim_end_matches('\0');
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    } else if vt == VT_LPWSTR {
        let cch = usize::try_from(u32::from_le_bytes(
            data[str_offset..val_start].try_into().ok()?,
        ))
        .ok()?;
        let byte_len = cch.checked_mul(2)?;
        let val_end = val_start.checked_add(byte_len)?.min(data.len());
        if val_start < val_end {
            let u16_slice: Vec<u16> = data[val_start..val_end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let decoded = String::from_utf16_lossy(&u16_slice);
            let trimmed = decoded.trim_end_matches('\0');
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    None
}

/// Extract metadata from CFB SummaryInformation stream.
pub fn extract_doc_metadata(bytes: &[u8]) -> DocumentMetadata {
    let cursor = Cursor::new(bytes);
    let mut comp = match cfb::CompoundFile::open(cursor) {
        Ok(c) => c,
        Err(_) => return DocumentMetadata::default(),
    };

    // CFB looks up stream names case-insensitively. Open the root stream directly
    // so embedded objects cannot supply the parent document's metadata.
    let Ok(stream) = comp.open_stream("/\u{0005}SummaryInformation") else {
        return DocumentMetadata::default();
    };
    const MAX_SUMMARY_BYTES: u64 = 2 * 1024 * 1024;
    if stream.len() > MAX_SUMMARY_BYTES {
        return DocumentMetadata::default();
    }
    let mut stream_data = Vec::new();
    if stream
        .take(MAX_SUMMARY_BYTES + 1)
        .read_to_end(&mut stream_data)
        .is_err()
        || stream_data.len() as u64 > MAX_SUMMARY_BYTES
        || stream_data.len() < 48
    {
        return DocumentMetadata::default();
    }

    let byte_order = u16::from_le_bytes([stream_data[0], stream_data[1]]);
    if byte_order != 0xFFFE {
        return DocumentMetadata::default();
    }

    let Ok(sec_offset) = usize::try_from(u32::from_le_bytes(
        stream_data[44..48].try_into().unwrap_or([0; 4]),
    )) else {
        return DocumentMetadata::default();
    };
    let Some(sec_hdr_end) = sec_offset.checked_add(8) else {
        return DocumentMetadata::default();
    };
    if sec_hdr_end > stream_data.len() {
        return DocumentMetadata::default();
    }

    let sec_data = &stream_data[sec_offset..];
    let section_size = u32::from_le_bytes(sec_data[..4].try_into().unwrap()) as usize;
    let prop_count = u32::from_le_bytes(sec_data[4..8].try_into().unwrap()) as usize;
    let Some(sec_data) = sec_data.get(..section_size) else {
        return DocumentMetadata::default();
    };
    let Some(directory_end) = prop_count
        .checked_mul(8)
        .and_then(|size| size.checked_add(8))
    else {
        return DocumentMetadata::default();
    };
    let Some(directory) = sec_data.get(8..directory_end) else {
        return DocumentMetadata::default();
    };

    let properties = directory.as_chunks::<8>().0.iter().filter_map(|entry| {
        let id = u32::from_le_bytes(entry[..4].try_into().unwrap());
        let offset = u32::from_le_bytes(entry[4..].try_into().unwrap()) as usize;
        let value = sec_data.get(offset..)?;
        (offset >= directory_end).then_some((id, value))
    });
    let encoding = properties.clone().find_map(|(id, value)| {
        if id != PID_CODEPAGE || value.get(..4)? != VT_I2.to_le_bytes() {
            return None;
        }
        codepage_encoding(u16::from_le_bytes(value.get(4..6)?.try_into().ok()?))
    });

    let mut metadata = DocumentMetadata::default();
    for (prop_id, value) in properties {
        let val_opt = || parse_property_string(value, encoding);
        match prop_id {
            PID_TITLE => metadata.title = val_opt(),
            PID_SUBJECT => metadata.subject = val_opt(),
            PID_AUTHOR => metadata.author = val_opt(),
            PID_KEYWORDS => metadata.keywords = val_opt(),
            _ => {}
        }
    }

    metadata
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn summary_codepage_decodes_ansi_fields_even_when_listed_last() {
        fn read(codepage: Option<u16>, title: &[u8]) -> DocumentMetadata {
            let mut bytes = vec![0u8; 48];
            bytes[..2].copy_from_slice(&0xfffeu16.to_le_bytes());
            bytes[44..48].copy_from_slice(&48u32.to_le_bytes());
            let count = if codepage.is_some() { 3 } else { 2 };
            let title_offset = 8 + count * 8;
            let author_offset = (title_offset + 8 + title.len() as u32).next_multiple_of(4);
            let codepage_offset = author_offset + 16;
            let size = if codepage.is_some() {
                codepage_offset + 8
            } else {
                codepage_offset
            };
            for value in [
                size,
                count,
                PID_TITLE,
                title_offset,
                PID_AUTHOR,
                author_offset,
            ] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            if codepage.is_some() {
                bytes.extend_from_slice(&PID_CODEPAGE.to_le_bytes());
                bytes.extend_from_slice(&codepage_offset.to_le_bytes());
            }
            bytes.extend_from_slice(&VT_LPSTR.to_le_bytes());
            bytes.extend_from_slice(&(title.len() as u32).to_le_bytes());
            bytes.extend_from_slice(title);
            bytes.resize(48 + author_offset as usize, 0);
            bytes.extend_from_slice(&VT_LPWSTR.to_le_bytes());
            bytes.extend_from_slice(&2u32.to_le_bytes());
            bytes.extend_from_slice(&0x4f5cu16.to_le_bytes());
            bytes.resize(48 + codepage_offset as usize, 0);
            if let Some(codepage) = codepage {
                bytes.extend_from_slice(&VT_I2.to_le_bytes());
                bytes.extend_from_slice(&codepage.to_le_bytes());
                bytes.resize(48 + size as usize, 0);
            }

            let mut container = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
            container
                .create_stream("/\u{0005}SummaryInformation")
                .unwrap()
                .write_all(&bytes)
                .unwrap();
            container.flush().unwrap();
            extract_doc_metadata(&container.into_inner().into_inner())
        }

        for (codepage, title, expected) in [
            (Some(1252), &b"caf\xe9\0"[..], "café"),
            (Some(936), &b"\xd6\xd0\xce\xc4\0"[..], "中文"),
            (Some(999), &b"caf\xc3\xa9\0"[..], "café"),
            (None, &b"caf\xc3\xa9\0"[..], "café"),
        ] {
            let metadata = read(codepage, title);
            assert_eq!(metadata.title.as_deref(), Some(expected));
            assert_eq!(metadata.author.as_deref(), Some("作"));
        }
    }

    #[test]
    fn summary_information_must_be_at_the_root() {
        let mut data = vec![0u8; 48];
        data[..2].copy_from_slice(&0xfffeu16.to_le_bytes());
        data[44..48].copy_from_slice(&48u32.to_le_bytes());
        for value in [29, 1, PID_TITLE, 16, VT_LPSTR, 5] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        data.extend_from_slice(b"Test\0");
        let read = |with_root| {
            let mut container = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
            container.create_storage("/ObjectPool").unwrap();
            container
                .create_stream("/ObjectPool/\u{0005}SummaryInformation")
                .unwrap()
                .write_all(&data)
                .unwrap();
            if with_root {
                container
                    .create_stream("/\u{0005}summaryinformation")
                    .unwrap()
                    .write_all(&data)
                    .unwrap();
            }
            container.flush().unwrap();
            extract_doc_metadata(&container.into_inner().into_inner())
        };
        assert!(read(false).is_empty());
        let metadata = read(true);
        assert_eq!(metadata.title.as_deref(), Some("Test"));
    }
}
