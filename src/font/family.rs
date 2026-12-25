//! Font family name extraction from OpenType / TrueType / TTC tables.
//! License: GPL-3.0-or-later

/// Extract font family names from raw font bytes (TTF / OTF / TTC).
/// Extracts both Font Family Name (nameID 1) and Typographic/Preferred Family Name (nameID 16).
pub fn extract_font_family_names(bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    if bytes.len() < 12 {
        return names;
    }

    let font_offsets: Vec<usize> = if bytes.starts_with(b"ttcf") {
        let Ok(num_fonts) = usize::try_from(u32::from_be_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11],
        ])) else {
            return names;
        };
        let max_possible = bytes.len().saturating_sub(12) / 4;
        let count = num_fonts.min(max_possible);
        let mut offsets = Vec::with_capacity(count);
        for i in 0..count {
            let Some(entry) = i.checked_mul(4).and_then(|o| 12usize.checked_add(o)) else {
                break;
            };
            let Some(entry_end) = entry.checked_add(4) else {
                break;
            };
            if entry_end > bytes.len() {
                break;
            }
            if let Ok(off) = usize::try_from(u32::from_be_bytes([
                bytes[entry],
                bytes[entry + 1],
                bytes[entry + 2],
                bytes[entry + 3],
            ])) {
                offsets.push(off);
            }
        }
        offsets
    } else {
        vec![0]
    };

    for font_offset in font_offsets {
        let Some(header_end) = font_offset.checked_add(12) else {
            continue;
        };
        if header_end > bytes.len() {
            continue;
        }
        let num_tables =
            u16::from_be_bytes([bytes[font_offset + 4], bytes[font_offset + 5]]) as usize;
        let mut name_offset = None;
        for i in 0..num_tables {
            let Some(entry_start) = i.checked_mul(16).and_then(|o| header_end.checked_add(o))
            else {
                break;
            };
            let Some(entry_end) = entry_start.checked_add(16) else {
                break;
            };
            if entry_end > bytes.len() {
                break;
            }
            if &bytes[entry_start..entry_start + 4] == b"name" {
                if let Ok(off) = usize::try_from(u32::from_be_bytes([
                    bytes[entry_start + 8],
                    bytes[entry_start + 9],
                    bytes[entry_start + 10],
                    bytes[entry_start + 11],
                ])) {
                    name_offset = Some(off);
                }
                break;
            }
        }

        let Some(no) = name_offset else {
            continue;
        };
        let Some(name_hdr_end) = no.checked_add(6) else {
            continue;
        };
        if name_hdr_end > bytes.len() {
            continue;
        }

        let count = u16::from_be_bytes([bytes[no + 2], bytes[no + 3]]) as usize;
        let str_offset = u16::from_be_bytes([bytes[no + 4], bytes[no + 5]]) as usize;

        for i in 0..count {
            let Some(rec) = i.checked_mul(12).and_then(|o| name_hdr_end.checked_add(o)) else {
                break;
            };
            let Some(rec_end) = rec.checked_add(12) else {
                break;
            };
            if rec_end > bytes.len() {
                break;
            }
            let pid = u16::from_be_bytes([bytes[rec], bytes[rec + 1]]);
            let eid = u16::from_be_bytes([bytes[rec + 2], bytes[rec + 3]]);
            let nid = u16::from_be_bytes([bytes[rec + 6], bytes[rec + 7]]);
            let length = u16::from_be_bytes([bytes[rec + 8], bytes[rec + 9]]) as usize;
            let offset = u16::from_be_bytes([bytes[rec + 10], bytes[rec + 11]]) as usize;

            if nid == 1 || nid == 16 {
                let Some(str_pos) = no
                    .checked_add(str_offset)
                    .and_then(|p| p.checked_add(offset))
                else {
                    continue;
                };
                let Some(str_end) = str_pos.checked_add(length) else {
                    continue;
                };
                if str_end <= bytes.len() {
                    let str_bytes = &bytes[str_pos..str_end];
                    if pid == 0 || (pid == 3 && (eid == 1 || eid == 10)) {
                        // UTF-16BE (Unicode or Windows Unicode BMP / full repertoire)
                        let (chunks, _) = str_bytes.as_chunks::<2>();
                        let utf16: Vec<u16> = chunks
                            .iter()
                            .map(|&[b0, b1]| u16::from_be_bytes([b0, b1]))
                            .collect();
                        if let Ok(s) = String::from_utf16(&utf16) {
                            if !s.trim().is_empty() && !names.contains(&s) {
                                names.push(s);
                            }
                        }
                    } else if pid == 1 {
                        // Mac Roman / ASCII
                        if let Ok(s) = std::str::from_utf8(str_bytes) {
                            let s = s.to_string();
                            if !s.trim().is_empty() && !names.contains(&s) {
                                names.push(s);
                            }
                        }
                    }
                }
            }
        }
    }

    names
}
