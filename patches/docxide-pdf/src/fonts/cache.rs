// Modified by WorDF: persisted font faces with per-file cache stamps and atomic writes.

use std::collections::HashMap;
use std::fmt::Write;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs};

#[derive(Clone)]
pub(super) struct CachedFace {
    pub(super) family: String,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) face_index: u32,
    pub(super) mac_roman_only: bool,
    pub(super) off_weight: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FileStamp {
    len: u64,
    modified_ns: u128,
}

impl FileStamp {
    pub(super) fn from_metadata(metadata: &fs::Metadata) -> Option<Self> {
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            len: metadata.len(),
            modified_ns: modified.as_nanos(),
        })
    }
}

#[derive(Clone)]
pub(super) struct CachedFile {
    pub(super) stamp: FileStamp,
    pub(super) faces: Vec<CachedFace>,
}

pub(super) type FontCache = HashMap<PathBuf, CachedFile>;

// v4 entries describe the directory timestamp only and cannot validate individual files.
const CACHE_VERSION: &str = "v5";
const MAX_CACHE_BYTES: u64 = 8 * 1024 * 1024;

fn read_cache_text(reader: impl Read) -> Option<String> {
    let mut content = String::new();
    reader
        .take(MAX_CACHE_BYTES + 1)
        .read_to_string(&mut content)
        .ok()?;
    (content.len() as u64 <= MAX_CACHE_BYTES).then_some(content)
}

pub(super) fn cache_path() -> Option<PathBuf> {
    let dir = if cfg!(target_os = "macos") {
        env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join("Library/Caches/docxide-pdf"))
    } else if cfg!(target_os = "windows") {
        env::var("LOCALAPPDATA")
            .ok()
            .map(|d| PathBuf::from(d).join("docxide-pdf/cache"))
    } else {
        env::var("XDG_CACHE_HOME")
            .ok()
            .map(PathBuf::from)
            .or_else(|| {
                env::var("HOME")
                    .ok()
                    .map(|h| PathBuf::from(h).join(".cache"))
            })
            .map(|d| d.join("docxide-pdf"))
    };
    dir.map(|d| d.join("font-index.tsv"))
}

pub(super) fn load_cache(path: &Path) -> FontCache {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return FontCache::default();
    }
    let Some(content) = fs::File::open(path).ok().and_then(read_cache_text) else {
        return FontCache::default();
    };
    parse_cache(&content)
}

fn parse_cache(content: &str) -> FontCache {
    let mut cache = FontCache::default();
    let mut lines = content.lines();
    if lines.next() != Some(CACHE_VERSION) {
        return cache;
    }
    for line in lines {
        let parts: Vec<_> = line.splitn(11, '\t').collect();
        let ["F", path, len, modified_ns, face_fields @ ..] = parts.as_slice() else {
            continue;
        };
        let (Ok(len), Ok(modified_ns)) = (len.parse(), modified_ns.parse()) else {
            continue;
        };
        let face = match face_fields {
            [] => None,
            [family, bold, italic, index, mac_roman, off_weight] => {
                let Ok(face_index) = index.parse() else {
                    continue;
                };
                Some(CachedFace {
                    family: family.to_string(),
                    bold: *bold == "1",
                    italic: *italic == "1",
                    face_index,
                    mac_roman_only: *mac_roman == "1",
                    off_weight: *off_weight == "1",
                })
            }
            _ => continue,
        };
        let stamp = FileStamp { len, modified_ns };
        let entry = cache
            .entry(PathBuf::from(path))
            .or_insert_with(|| CachedFile {
                stamp,
                faces: Vec::new(),
            });
        if entry.stamp == stamp {
            entry.faces.extend(face);
        }
    }
    cache
}

fn has_tsv_control_chars(s: &str) -> bool {
    s.contains(['\t', '\n', '\r'])
}

pub(super) fn save_cache(path: &Path, cache: &FontCache) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let mut out = String::from(CACHE_VERSION);
    out.push('\n');
    for (file_path, cached) in cache {
        let Some(path_str) = file_path.to_str() else {
            continue;
        };
        if has_tsv_control_chars(path_str) {
            continue;
        }
        let FileStamp { len, modified_ns } = cached.stamp;
        if cached.faces.is_empty() {
            let _ = writeln!(out, "F\t{path_str}\t{len}\t{modified_ns}");
        } else if cached
            .faces
            .iter()
            .all(|face| !has_tsv_control_chars(&face.family))
        {
            for face in &cached.faces {
                let _ = writeln!(
                    out,
                    "F\t{path_str}\t{len}\t{modified_ns}\t{}\t{}\t{}\t{}\t{}\t{}",
                    face.family,
                    u8::from(face.bold),
                    u8::from(face.italic),
                    face.face_index,
                    u8::from(face.mac_roman_only),
                    u8::from(face.off_weight),
                );
            }
        }
    }
    if out.len() as u64 > MAX_CACHE_BYTES {
        return;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_name = format!(".font-index.{}.{timestamp}.tmp", std::process::id());
    let tmp_path = match path.parent() {
        Some(dir) => dir.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };
    let Ok(mut file) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
    else {
        return;
    };
    let result = file.write_all(out.as_bytes());
    drop(file);
    if result.and_then(|()| fs::rename(&tmp_path, path)).is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_timestamp_cache_is_ignored() {
        let legacy = "v4\nD\tfonts\t123\nF\tfonts/font.ttf\tLegacy\t0\t0\t0\t0\t0\n";
        assert!(parse_cache(legacy).is_empty());
    }

    #[test]
    fn cache_input_is_bounded_and_valid_utf8() {
        assert_eq!(read_cache_text(&b"v5\n"[..]).as_deref(), Some("v5\n"));
        assert!(read_cache_text(&[0xff][..]).is_none());
        assert!(read_cache_text(std::io::repeat(b'x')).is_none());
    }
}
