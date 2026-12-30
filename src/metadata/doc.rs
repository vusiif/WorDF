//! Microsoft Word 97-2003 binary DOC (CFB) OLEPS SummaryInformation metadata extraction.
//! License: GPL-3.0-or-later

use std::io::{Cursor, Read};

use super::DocumentMetadata;

pub const PID_TITLE: u32 = 2;
pub const PID_SUBJECT: u32 = 3;
pub const PID_AUTHOR: u32 = 4;
pub const PID_KEYWORDS: u32 = 5;

pub const VT_LPSTR: u32 = 30;
pub const VT_LPWSTR: u32 = 31;

fn parse_property_string(data: &[u8], prop_offset: usize) -> Option<String> {
    let hdr_end = prop_offset.checked_add(8)?;
    if hdr_end > data.len() {
        return None;
    }
    let vt = u32::from_le_bytes(data[prop_offset..prop_offset + 4].try_into().ok()?);
    let str_offset = prop_offset.checked_add(4)?;
    let val_start = str_offset.checked_add(4)?;

    if vt == VT_LPSTR {
        let len = usize::try_from(u32::from_le_bytes(
            data[str_offset..val_start].try_into().ok()?,
        ))
        .ok()?;
        let val_end = val_start.checked_add(len)?.min(data.len());
        if val_start < val_end {
            let slice = &data[val_start..val_end];
            let decoded = String::from_utf8(slice.to_vec())
                .unwrap_or_else(|_| String::from_utf8_lossy(slice).into_owned());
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
    let Ok(prop_count) = usize::try_from(u32::from_le_bytes(
        sec_data[4..8].try_into().unwrap_or([0; 4]),
    )) else {
        return DocumentMetadata::default();
    };

    let mut metadata = DocumentMetadata::default();
    for i in 0..prop_count {
        let Some(entry_offset) = i.checked_mul(8).and_then(|o| o.checked_add(8)) else {
            break;
        };
        let Some(entry_end) = entry_offset.checked_add(8) else {
            break;
        };
        if entry_end > sec_data.len() {
            break;
        }
        let prop_id = u32::from_le_bytes(
            sec_data[entry_offset..entry_offset + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        let Ok(prop_rel_offset) = usize::try_from(u32::from_le_bytes(
            sec_data[entry_offset + 4..entry_offset + 8]
                .try_into()
                .unwrap_or([0; 4]),
        )) else {
            continue;
        };

        let val_opt = parse_property_string(sec_data, prop_rel_offset);
        match prop_id {
            PID_TITLE => metadata.title = val_opt,
            PID_SUBJECT => metadata.subject = val_opt,
            PID_AUTHOR => metadata.author = val_opt,
            PID_KEYWORDS => metadata.keywords = val_opt,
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
