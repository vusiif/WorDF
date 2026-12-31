//! CMap table parsing and glyph coverage checking.
//! License: GPL-3.0-or-later

#[derive(Debug, Clone)]
pub struct Format4Subtable {
    pub seg_count: usize,
    pub end_codes: Vec<u16>,
    pub start_codes: Vec<u16>,
    pub id_deltas: Vec<i16>,
    pub id_range_offsets: Vec<u16>,
    pub subtable_offset: usize,
    pub subtable_len: usize,
}

#[derive(Debug, Clone)]
pub struct Format12Group {
    pub start_char_code: u32,
    pub end_char_code: u32,
    pub start_glyph_id: u32,
}

#[derive(Debug, Clone, Default)]
pub struct FontCmap {
    pub format4_subtables: Vec<Format4Subtable>,
    pub format12_groups: Vec<Vec<Format12Group>>,
}

impl FontCmap {
    /// Parse Unicode cmap subtables (Format 4 and Format 12) from raw font bytes.
    /// Supports TTF, OTF, and TTC fonts.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut seen_subtables = std::collections::HashSet::new();
        if !bytes.starts_with(b"ttcf") {
            return Self::from_face_offset(bytes, 0, &mut seen_subtables);
        }

        let count = usize::try_from(u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?)).ok()?;
        let directory_end = 12usize.checked_add(count.checked_mul(4)?)?;
        let mut result = Self::default();
        let mut seen_faces = std::collections::HashSet::new();
        for raw_offset in bytes.get(12..directory_end)?.chunks_exact(4) {
            let offset = usize::try_from(u32::from_be_bytes(raw_offset.try_into().ok()?)).ok()?;
            if offset < directory_end || !seen_faces.insert(offset) {
                continue;
            }
            if let Some(mut cmap) = Self::from_face_offset(bytes, offset, &mut seen_subtables) {
                result.format4_subtables.append(&mut cmap.format4_subtables);
                result.format12_groups.append(&mut cmap.format12_groups);
            }
        }
        (!result.format4_subtables.is_empty() || !result.format12_groups.is_empty())
            .then_some(result)
    }

    fn from_face_offset(
        bytes: &[u8],
        font_offset: usize,
        seen_subtables: &mut std::collections::HashSet<usize>,
    ) -> Option<Self> {
        let header_end = font_offset.checked_add(12)?;
        if header_end > bytes.len() {
            return None;
        }

        let num_tables =
            u16::from_be_bytes([bytes[font_offset + 4], bytes[font_offset + 5]]) as usize;
        let mut cmap_offset = None;
        for i in 0..num_tables {
            let Some(entry) = i
                .checked_mul(16)
                .and_then(|off| header_end.checked_add(off))
            else {
                break;
            };
            let Some(entry_end) = entry.checked_add(16) else {
                break;
            };
            if entry_end > bytes.len() {
                break;
            }
            if &bytes[entry..entry + 4] == b"cmap" {
                let off = usize::try_from(u32::from_be_bytes([
                    bytes[entry + 8],
                    bytes[entry + 9],
                    bytes[entry + 10],
                    bytes[entry + 11],
                ]))
                .ok()?;
                cmap_offset = Some(off);
                break;
            }
        }

        let cmap_offset = cmap_offset?;
        let cmap_header_end = cmap_offset.checked_add(4)?;
        if cmap_header_end > bytes.len() {
            return None;
        }

        let num_subtables =
            u16::from_be_bytes([bytes[cmap_offset + 2], bytes[cmap_offset + 3]]) as usize;
        let mut format4_subtables = Vec::new();
        let mut format12_groups = Vec::new();

        for i in 0..num_subtables {
            let Some(sub_entry) = i
                .checked_mul(8)
                .and_then(|off| cmap_header_end.checked_add(off))
            else {
                break;
            };
            let Some(sub_entry_end) = sub_entry.checked_add(8) else {
                break;
            };
            if sub_entry_end > bytes.len() {
                break;
            }
            let platform_id = u16::from_be_bytes([bytes[sub_entry], bytes[sub_entry + 1]]);
            let encoding_id = u16::from_be_bytes([bytes[sub_entry + 2], bytes[sub_entry + 3]]);
            let Ok(off) = usize::try_from(u32::from_be_bytes([
                bytes[sub_entry + 4],
                bytes[sub_entry + 5],
                bytes[sub_entry + 6],
                bytes[sub_entry + 7],
            ])) else {
                continue;
            };
            let Some(sub_offset) = cmap_offset.checked_add(off) else {
                continue;
            };

            let is_unicode =
                (platform_id == 0) || (platform_id == 3 && (encoding_id == 1 || encoding_id == 10));

            let Some(sub_format_end) = sub_offset.checked_add(2) else {
                continue;
            };
            if !is_unicode || sub_format_end > bytes.len() || !seen_subtables.insert(sub_offset) {
                continue;
            }

            let format = u16::from_be_bytes([bytes[sub_offset], bytes[sub_offset + 1]]);
            if format == 4 {
                if let Some(sub) = FontCmap::parse_format_4(bytes, sub_offset) {
                    format4_subtables.push(sub);
                }
            } else if format == 12 {
                if let Some(groups) = FontCmap::parse_format_12(bytes, sub_offset) {
                    format12_groups.push(groups);
                }
            }
        }

        if format4_subtables.is_empty() && format12_groups.is_empty() {
            None
        } else {
            Some(Self {
                format4_subtables,
                format12_groups,
            })
        }
    }

    fn parse_format_4(bytes: &[u8], offset: usize) -> Option<Format4Subtable> {
        let header_end = offset.checked_add(14)?;
        if header_end > bytes.len() {
            return None;
        }
        let length = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
        let subtable_end = offset.checked_add(length)?;
        if subtable_end > bytes.len() || length < 14 {
            return None;
        }

        let seg_count_x2 = u16::from_be_bytes([bytes[offset + 6], bytes[offset + 7]]) as usize;
        let seg_count = seg_count_x2 / 2;
        if seg_count == 0 {
            return None;
        }

        let seg_bytes = seg_count.checked_mul(2)?;
        let end_code_offset = header_end;
        let start_code_offset = end_code_offset.checked_add(seg_bytes)?.checked_add(2)?; // skip reservedPad
        let id_delta_offset = start_code_offset.checked_add(seg_bytes)?;
        let id_range_offset = id_delta_offset.checked_add(seg_bytes)?;
        let arrays_end = id_range_offset.checked_add(seg_bytes)?;

        if arrays_end > subtable_end {
            return None;
        }

        let mut end_codes = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let p = end_code_offset.checked_add(i.checked_mul(2)?)?;
            end_codes.push(u16::from_be_bytes([bytes[p], bytes[p + 1]]));
        }

        let mut start_codes = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let p = start_code_offset.checked_add(i.checked_mul(2)?)?;
            start_codes.push(u16::from_be_bytes([bytes[p], bytes[p + 1]]));
        }

        let mut id_deltas = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let p = id_delta_offset.checked_add(i.checked_mul(2)?)?;
            id_deltas.push(i16::from_be_bytes([bytes[p], bytes[p + 1]]));
        }

        let mut id_range_offsets = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let p = id_range_offset.checked_add(i.checked_mul(2)?)?;
            id_range_offsets.push(u16::from_be_bytes([bytes[p], bytes[p + 1]]));
        }

        Some(Format4Subtable {
            seg_count,
            end_codes,
            start_codes,
            id_deltas,
            id_range_offsets,
            subtable_offset: offset,
            subtable_len: length,
        })
    }

    fn parse_format_12(bytes: &[u8], offset: usize) -> Option<Vec<Format12Group>> {
        let header_end = offset.checked_add(16)?;
        if header_end > bytes.len() {
            return None;
        }
        let length = usize::try_from(u32::from_be_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]))
        .ok()?;
        let subtable_end = offset.checked_add(length)?;
        if subtable_end > bytes.len() || length < 16 {
            return None;
        }

        let num_groups = usize::try_from(u32::from_be_bytes([
            bytes[offset + 12],
            bytes[offset + 13],
            bytes[offset + 14],
            bytes[offset + 15],
        ]))
        .ok()?;

        let groups_bytes = num_groups.checked_mul(12)?;
        let groups_end = header_end.checked_add(groups_bytes)?;
        if groups_end > subtable_end {
            return None;
        }

        let mut groups = Vec::with_capacity(num_groups);
        for i in 0..num_groups {
            let p = header_end.checked_add(i.checked_mul(12)?)?;
            let start_char_code =
                u32::from_be_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]);
            let end_char_code =
                u32::from_be_bytes([bytes[p + 4], bytes[p + 5], bytes[p + 6], bytes[p + 7]]);
            let start_glyph_id =
                u32::from_be_bytes([bytes[p + 8], bytes[p + 9], bytes[p + 10], bytes[p + 11]]);
            groups.push(Format12Group {
                start_char_code,
                end_char_code,
                start_glyph_id,
            });
        }

        Some(groups)
    }

    /// Check if character has a non-zero glyph ID in this font's cmaps.
    pub fn has_glyph(&self, ch: char, font_bytes: &[u8]) -> bool {
        let code = ch as u32;

        // Try Format 12 first (covers full Unicode 32-bit, binary search over sorted groups)
        for groups in &self.format12_groups {
            let idx = groups.partition_point(|g| g.end_char_code < code);
            if idx < groups.len() {
                let g = &groups[idx];
                if code >= g.start_char_code && code <= g.end_char_code {
                    if let Some(gid) = g.start_glyph_id.checked_add(code - g.start_char_code) {
                        if gid > 0 {
                            return true;
                        }
                    }
                }
            }
        }

        // Try Format 4 for BMP (<= 0xFFFF)
        if code <= 0xFFFF {
            let c = code as u16;
            for sub in &self.format4_subtables {
                if let Some(gid) = FontCmap::lookup_format_4(sub, c, font_bytes) {
                    if gid > 0 {
                        return true;
                    }
                }
            }
        }

        false
    }

    fn lookup_format_4(sub: &Format4Subtable, c: u16, font_bytes: &[u8]) -> Option<u16> {
        let seg_idx = sub.end_codes.partition_point(|&end| end < c);
        if seg_idx >= sub.seg_count || sub.start_codes[seg_idx] > c {
            return None;
        }

        let id_range_offset = sub.id_range_offsets[seg_idx] as usize;
        if id_range_offset == 0 {
            Some(((c as i32 + sub.id_deltas[seg_idx] as i32) & 0xFFFF) as u16)
        } else {
            let offset_multiplier = sub.seg_count.checked_mul(6)?;
            let id_range_offset_addr = sub
                .subtable_offset
                .checked_add(16)?
                .checked_add(offset_multiplier)?
                .checked_add(seg_idx.checked_mul(2)?)?;
            let code_diff = (c.checked_sub(sub.start_codes[seg_idx])? as usize).checked_mul(2)?;
            let glyph_addr = id_range_offset_addr
                .checked_add(id_range_offset)?
                .checked_add(code_diff)?;
            let subtable_end = sub.subtable_offset.checked_add(sub.subtable_len)?;
            let limit = subtable_end.min(font_bytes.len());
            if glyph_addr.checked_add(2)? <= limit {
                let raw_id =
                    u16::from_be_bytes([font_bytes[glyph_addr], font_bytes[glyph_addr + 1]]);
                if raw_id == 0 {
                    Some(0)
                } else {
                    Some(((raw_id as i32 + sub.id_deltas[seg_idx] as i32) & 0xFFFF) as u16)
                }
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format12_start_glyph_id_overflow_safe() {
        let cmap = FontCmap {
            format4_subtables: Vec::new(),
            format12_groups: vec![vec![Format12Group {
                start_char_code: 0x4E00,
                end_char_code: 0x4E10,
                start_glyph_id: u32::MAX,
            }]],
        };
        // Exact start_char_code has offset 0 -> u32::MAX (valid non-zero gid)
        assert!(cmap.has_glyph('\u{4E00}', &[]));
        // Subsequent code point would overflow u32::MAX + 1 -> must not panic and must return false
        assert!(!cmap.has_glyph('\u{4E01}', &[]));
    }

    #[test]
    fn test_format4_glyph_addr_bounded_by_subtable_len() {
        // Construct a Format4Subtable whose id_range_offset points past subtable_len
        // even though font_bytes is larger.
        let sub = Format4Subtable {
            seg_count: 1,
            end_codes: vec![0x4E05],
            start_codes: vec![0x4E00],
            id_deltas: vec![0],
            id_range_offsets: vec![100],
            subtable_offset: 0,
            subtable_len: 32,
        };
        let cmap = FontCmap {
            format4_subtables: vec![sub],
            format12_groups: Vec::new(),
        };
        let font_bytes = vec![0x01u8; 256];
        assert!(
            !cmap.has_glyph('\u{4E00}', &font_bytes),
            "Must reject glyph lookup outside Format 4 subtable_len"
        );
    }
}
