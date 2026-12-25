//! System CJK fallback font discovery (lazy, cached, bounded).
//! License: GPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::font::cmap::FontCmap;
use crate::font::family::extract_font_family_names;

const DISABLE_DISCOVERY_ENV: &str = "WORDF_DISABLE_SYSTEM_FONT_DISCOVERY";
const REQUIRED_CJK_CHARS: [char; 3] = ['中', '文', '的'];

const MAX_SCAN_DEPTH: usize = 4;
const MAX_DIRS_VISITED: usize = 256;
const MAX_FILES_VISITED: usize = 2000;
const MAX_FONT_LOADS: usize = 16;

static SYSTEM_CJK_FALLBACK: OnceLock<Option<(String, Vec<u8>)>> = OnceLock::new();

fn is_discovery_disabled() -> bool {
    std::env::var_os(DISABLE_DISCOVERY_ENV).is_some_and(|v| v == "1")
}

/// Lazily discovers a system CJK fallback font, returning its primary family name and raw bytes.
///
/// Results are cached process-wide via `OnceLock`. If `WORDF_DISABLE_SYSTEM_FONT_DISCOVERY=1`
/// is set, discovery is bypassed and `None` is returned immediately without poisoning the cache.
pub fn discover_system_cjk_fallback() -> Option<(String, Vec<u8>)> {
    if is_discovery_disabled() {
        return None;
    }
    SYSTEM_CJK_FALLBACK
        .get_or_init(probe_system_cjk_fallback)
        .clone()
}

/// Borrowed `'static` view of the cached system CJK fallback font for zero-copy registration.
pub(crate) fn discover_system_cjk_fallback_cached() -> Option<(&'static str, &'static [u8])> {
    if is_discovery_disabled() {
        return None;
    }
    SYSTEM_CJK_FALLBACK
        .get_or_init(probe_system_cjk_fallback)
        .as_ref()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
}

fn probe_system_cjk_fallback() -> Option<(String, Vec<u8>)> {
    // 1. Highest priority: explicit DOCXIDE_FONTS directory/paths.
    if let Some(env_paths) = std::env::var_os("DOCXIDE_FONTS") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&env_paths)
            .filter(|p| p.is_dir())
            .collect();
        if let Some(found) = scan_dirs_for_cjk_font(&dirs, false) {
            return Some(found);
        }
    }

    // 2. OS standard font directories.
    probe_os_standard_fonts()
}

#[cfg(target_os = "windows")]
fn probe_os_standard_fonts() -> Option<(String, Vec<u8>)> {
    let mut dirs = Vec::new();
    let win_fonts = std::env::var_os("WINDIR")
        .map(|w| PathBuf::from(w).join("Fonts"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
    dirs.push(win_fonts);

    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(local_app_data)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }

    const WINDOWS_PREFERRED: &[&str] = &[
        "msyh.ttc",
        "simsun.ttc",
        "simhei.ttf",
        "Deng.ttf",
        "simkai.ttf",
        "simfang.ttf",
        "mingliu.ttc",
        "YuGothR.ttc",
        "malgun.ttf",
    ];

    for dir in &dirs {
        if !dir.is_dir() {
            continue;
        }
        for filename in WINDOWS_PREFERRED {
            let candidate = dir.join(filename);
            if candidate.is_file() {
                if let Some(found) = try_load_cjk_font(&candidate) {
                    return Some(found);
                }
            }
        }
    }

    // Bounded fallback scan of user-installed Windows fonts if preferred names were absent.
    if dirs.len() > 1 && dirs[1].is_dir() {
        return scan_dirs_for_cjk_font(&dirs[1..2], true);
    }

    None
}

#[cfg(not(target_os = "windows"))]
fn probe_os_standard_fonts() -> Option<(String, Vec<u8>)> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
        #[cfg(target_os = "macos")]
        dirs.push(PathBuf::from(&home).join("Library/Fonts"));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
    }

    scan_dirs_for_cjk_font(&dirs, true)
}

fn scan_dirs_for_cjk_font(
    dirs: &[PathBuf],
    require_cjk_filename: bool,
) -> Option<(String, Vec<u8>)> {
    let mut stack: Vec<(PathBuf, usize)> = dirs
        .iter()
        .filter(|d| d.is_dir())
        .rev()
        .map(|d| (d.clone(), 0))
        .collect();
    let mut dirs_visited = 0usize;
    let mut files_visited = 0usize;
    let mut font_loads = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if dirs_visited >= MAX_DIRS_VISITED {
            break;
        }
        dirs_visited += 1;

        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .collect();
        entries.sort();

        let mut subdirs = Vec::new();
        for path in entries {
            if files_visited >= MAX_FILES_VISITED || font_loads >= MAX_FONT_LOADS {
                return None;
            }
            if path.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    let is_hidden = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with('.'));
                    if !is_hidden {
                        subdirs.push((path, depth + 1));
                    }
                }
                continue;
            }

            files_visited += 1;
            if !is_supported_font_extension(&path) {
                continue;
            }
            if require_cjk_filename && !has_cjk_font_keyword(&path) {
                continue;
            }

            font_loads += 1;
            if let Some(found) = try_load_cjk_font(&path) {
                return Some(found);
            }
        }

        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }

    None
}

fn is_supported_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("ttf")
                || ext.eq_ignore_ascii_case("otf")
                || ext.eq_ignore_ascii_case("ttc")
        })
}

fn has_cjk_font_keyword(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "notosanscjk",
        "notoserifcjk",
        "noto_sans_cjk",
        "noto_serif_cjk",
        "wqy",
        "wenquanyi",
        "sourcehan",
        "droidsansfallback",
        "lxgw",
        "arphic",
        "ukai",
        "uming",
        "simsun",
        "simhei",
        "msyh",
        "fangsong",
        "kaiti",
        "songti",
        "heiti",
        "pingfang",
        "hiragino",
        "cjk",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn try_load_cjk_font(path: &Path) -> Option<(String, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    validate_cjk_font_bytes(bytes)
}

fn validate_cjk_font_bytes(bytes: Vec<u8>) -> Option<(String, Vec<u8>)> {
    let cmap = FontCmap::from_bytes(&bytes)?;
    if !REQUIRED_CJK_CHARS
        .iter()
        .all(|&ch| cmap.has_glyph(ch, &bytes))
    {
        return None;
    }
    let primary_name = extract_font_family_names(&bytes).into_iter().next()?;
    Some((primary_name, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid SFNT font containing only a Format 4 cmap for ASCII 'A'..='Z'
    /// and a minimal `name` table, to verify Latin-only fonts are rejected.
    fn make_latin_only_sfnt() -> Vec<u8> {
        let mut buf = Vec::new();
        // Offset table: sfntVersion=0x00010000, numTables=2
        buf.extend_from_slice(&0x00010000u32.to_be_bytes());
        buf.extend_from_slice(&2u16.to_be_bytes());
        buf.extend_from_slice(&[0u8; 6]); // searchRange, entrySelector, rangeShift

        let cmap_offset = 12 + 2 * 16; // 44
                                       // Minimal Format 4 cmap:
                                       // header (4) + encoding record (8) + format 4 subtable (32) = 44 bytes
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes()); // version
        cmap.extend_from_slice(&1u16.to_be_bytes()); // numTables
        cmap.extend_from_slice(&3u16.to_be_bytes()); // platformID = Windows
        cmap.extend_from_slice(&1u16.to_be_bytes()); // encodingID = Unicode BMP
        cmap.extend_from_slice(&12u32.to_be_bytes()); // offset

        // Format 4: 2 segments ('A'..='Z', 0xFFFF..=0xFFFF)
        let seg_count_x2: u16 = 4;
        let length: u16 = 14 + 4 + 2 + 4 + 4 + 4; // 32
        cmap.extend_from_slice(&4u16.to_be_bytes()); // format
        cmap.extend_from_slice(&length.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes()); // language
        cmap.extend_from_slice(&seg_count_x2.to_be_bytes());
        cmap.extend_from_slice(&4u16.to_be_bytes()); // searchRange
        cmap.extend_from_slice(&1u16.to_be_bytes()); // entrySelector
        cmap.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
                                                     // endCodes
        cmap.extend_from_slice(&0x005Au16.to_be_bytes()); // 'Z'
        cmap.extend_from_slice(&0xFFFFu16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
                                                     // startCodes
        cmap.extend_from_slice(&0x0041u16.to_be_bytes()); // 'A'
        cmap.extend_from_slice(&0xFFFFu16.to_be_bytes());
        // idDelta: 'A' (65) -> gid 1 => delta = -64
        cmap.extend_from_slice(&(-64i16).to_be_bytes());
        cmap.extend_from_slice(&1i16.to_be_bytes());
        // idRangeOffset
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());

        let name_offset = cmap_offset + cmap.len();
        let family_utf16: Vec<u8> = "TestLatin"
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect();
        let mut name_tbl = Vec::new();
        name_tbl.extend_from_slice(&0u16.to_be_bytes()); // format
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // count
        name_tbl.extend_from_slice(&18u16.to_be_bytes()); // stringOffset (6 + 12)
        name_tbl.extend_from_slice(&3u16.to_be_bytes()); // platformID = 3
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // encodingID = 1
        name_tbl.extend_from_slice(&0x0409u16.to_be_bytes()); // languageID
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // nameID = 1 (Family)
        name_tbl.extend_from_slice(&(family_utf16.len() as u16).to_be_bytes());
        name_tbl.extend_from_slice(&0u16.to_be_bytes()); // offset
        name_tbl.extend_from_slice(&family_utf16);

        // Table records: cmap, name
        buf.extend_from_slice(b"cmap");
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&(cmap_offset as u32).to_be_bytes());
        buf.extend_from_slice(&(cmap.len() as u32).to_be_bytes());

        buf.extend_from_slice(b"name");
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&(name_offset as u32).to_be_bytes());
        buf.extend_from_slice(&(name_tbl.len() as u32).to_be_bytes());

        buf.extend_from_slice(&cmap);
        buf.extend_from_slice(&name_tbl);
        buf
    }

    #[test]
    fn test_validate_rejects_latin_only_font() {
        let latin_bytes = make_latin_only_sfnt();
        let cmap = FontCmap::from_bytes(&latin_bytes).expect("valid latin cmap");
        assert!(cmap.has_glyph('A', &latin_bytes));
        assert!(!cmap.has_glyph('中', &latin_bytes));
        assert!(validate_cjk_font_bytes(latin_bytes).is_none());
    }

    #[test]
    fn test_cjk_keyword_filter() {
        assert!(has_cjk_font_keyword(Path::new(
            "/usr/share/fonts/NotoSansCJK-Regular.ttc"
        )));
        assert!(has_cjk_font_keyword(Path::new(
            "/usr/share/fonts/wqy-zenhei.ttc"
        )));
        assert!(has_cjk_font_keyword(Path::new(
            "/usr/share/fonts/LXGWWenKai-Regular.ttf"
        )));
        assert!(!has_cjk_font_keyword(Path::new(
            "/usr/share/fonts/Lato-Regular.ttf"
        )));
    }
}
