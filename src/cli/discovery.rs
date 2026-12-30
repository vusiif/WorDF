//! Font path inspection and TTC/TTF font discovery.
//! License: GPL-3.0-or-later

use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static CONFIGURED_FONT_SOURCES: OnceLock<[u8; 32]> = OnceLock::new();

pub(crate) fn record_configured_font_sources(digest: Option<[u8; 32]>) {
    if let Some(digest) = digest {
        let _ = CONFIGURED_FONT_SOURCES.set(digest);
    }
}

pub(crate) fn configured_font_sources_digest() -> Option<&'static [u8; 32]> {
    CONFIGURED_FONT_SOURCES.get()
}

use wordf::font::{extract_font_family_names, is_cjk_char, FontFallbackChain};

/// Maximum size of a single font file read during discovery (64 MiB).
pub const MAX_FONT_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOTAL_FONT_BYTES: usize = 256 * 1024 * 1024;

pub struct DiscoveredFonts {
    pub(crate) sources_digest: Option<[u8; 32]>,
    pub font_dir: Option<PathBuf>,
    pub font_dirs: Vec<PathBuf>,
    pub family_names: Vec<String>,
    pub primary_cjk_fallback: Option<String>,
    pub primary_cjk_font_bytes: Option<Vec<u8>>,
    pub fallback_chain: FontFallbackChain,
}

pub fn normalize_parent_dir(parent: Option<&Path>) -> PathBuf {
    match parent {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}

fn read_bounded_font_file(path: &Path, remaining: &mut usize) -> io::Result<Vec<u8>> {
    let file = wordf::transaction::atomic::open_regular_file(path)?;
    let limit = MAX_FONT_FILE_BYTES.min(*remaining);
    if file.metadata()?.len() > limit as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Font exceeds the remaining discovery limit of {limit} bytes"),
        ));
    }
    let mut bytes = Vec::new();
    let read = file.take(limit as u64 + 1).read_to_end(&mut bytes);
    *remaining = remaining.saturating_sub(bytes.len());
    read?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Font exceeds the remaining discovery limit of {limit} bytes"),
        ));
    }
    Ok(bytes)
}

#[allow(dead_code)]
pub fn inspect_fonts<P: AsRef<Path>>(path: Option<P>) -> Result<DiscoveredFonts, i32> {
    let paths: Vec<PathBuf> = path
        .map(|p| vec![p.as_ref().to_path_buf()])
        .unwrap_or_default();
    inspect_font_chain(&paths)
}

pub fn inspect_font_chain(explicit_paths: &[PathBuf]) -> Result<DiscoveredFonts, i32> {
    let mut df = DiscoveredFonts {
        sources_digest: None,
        font_dir: None,
        font_dirs: Vec::new(),
        family_names: Vec::new(),
        primary_cjk_fallback: None,
        primary_cjk_font_bytes: None,
        fallback_chain: FontFallbackChain::new(),
    };

    // 1. Strict existence validation for all explicit font paths
    for p in explicit_paths {
        if !p.exists() {
            eprintln!("Error: Specified font path {:?} does not exist.", p);
            return Err(4);
        }
    }

    let mut candidate_paths: Vec<PathBuf> = explicit_paths.to_vec();
    if candidate_paths.is_empty() {
        if let Some(env_fp) = env::var_os("DOCXIDE_FONTS") {
            for p in env::split_paths(&env_fp) {
                if p.exists() {
                    candidate_paths.push(p);
                }
            }
        }
    }

    if candidate_paths.is_empty() {
        return Ok(df);
    }

    let mut font_files = Vec::new();
    for p in &candidate_paths {
        if p.is_file() {
            font_files.push(p.clone());
            let dir = normalize_parent_dir(p.parent());
            if df.font_dir.is_none() {
                df.font_dir = Some(dir.clone());
            }
            if !df.font_dirs.contains(&dir) {
                df.font_dirs.push(dir);
            }
        } else if p.is_dir() {
            let dir = if p.as_os_str().is_empty() {
                env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
            } else {
                p.clone()
            };
            if df.font_dir.is_none() {
                df.font_dir = Some(dir.clone());
            }
            if !df.font_dirs.contains(&dir) {
                df.font_dirs.push(dir);
            }
            if let Ok(entries) = fs::read_dir(p) {
                let mut dir_fonts = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
                        let ext_lower = ext.to_lowercase();
                        if ext_lower == "ttf" || ext_lower == "otf" || ext_lower == "ttc" {
                            dir_fonts.push(path);
                        }
                    }
                }
                dir_fonts.sort();
                font_files.extend(dir_fonts);
            }
        }
    }

    let mut sources = Sha256::new();
    let mut first_font_fallback: Option<(Option<String>, Vec<u8>)> = None;
    let mut remaining = MAX_TOTAL_FONT_BYTES;
    for ff in font_files {
        if remaining == 0 {
            eprintln!("Warning: Total custom font discovery limit reached (256 MiB).");
            break;
        }
        match read_bounded_font_file(&ff, &mut remaining) {
            Ok(bytes) => {
                let path = ff.as_os_str().as_encoded_bytes();
                sources.update((path.len() as u64).to_le_bytes());
                sources.update(path);
                sources.update(Sha256::digest(&bytes));
                let extracted = extract_font_family_names(&bytes);
                for name in &extracted {
                    if !df.family_names.contains(name) {
                        df.family_names.push(name.clone());
                    }
                }

                let maybe_cmap = wordf::font::FontCmap::from_bytes(&bytes);
                let should_retain = maybe_cmap.as_ref().is_some_and(|cmap| {
                    let is_explicit = !explicit_paths.is_empty();
                    // Broadened East Asian probe covering Simplified/Traditional Hanzi,
                    // Japanese Hiragana, and Korean Hangul.
                    let has_basic_cjk = [
                        '\u{4e2d}', // 中
                        '\u{4f53}', // 体
                        '\u{9ad4}', // 體
                        '\u{3042}', // あ
                        '\u{ac00}', // 가
                        '\u{4e00}', // 一
                    ]
                    .iter()
                    .any(|&c| is_cjk_char(c) && cmap.has_glyph(c, &bytes));
                    is_explicit || has_basic_cjk
                });

                if should_retain {
                    if let Some(cmap) = maybe_cmap {
                        let primary_name = extracted
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "DiscoveredFont".to_string());

                        if df.primary_cjk_fallback.is_none() {
                            df.primary_cjk_fallback = Some(primary_name.clone());
                            df.primary_cjk_font_bytes = Some(bytes.clone());
                        }
                        df.fallback_chain.push_with_cmap(primary_name, bytes, cmap);
                    }
                } else if df.primary_cjk_fallback.is_none() && first_font_fallback.is_none() {
                    first_font_fallback = Some((extracted.into_iter().next(), bytes));
                }
            }
            Err(e) => {
                eprintln!("Warning: Failed to read font file {:?}: {}", ff, e);
            }
        }
    }

    if df.primary_cjk_fallback.is_none() {
        if let Some((name, bytes)) = first_font_fallback {
            df.primary_cjk_fallback = name;
            df.primary_cjk_font_bytes = Some(bytes);
        }
    }

    df.sources_digest = Some(sources.finalize().into());
    Ok(df)
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
