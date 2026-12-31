// Modified by WorDF: added in-memory fallback font registry, OsStr path splitting for DOCXIDE_FONTS, and direct font file scanning.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Instant;
use std::{env, fs};

use memmap2::Mmap;
use ttf_parser::Face;

use super::cache::{CachedFace, CachedFile, FontCache, dir_mtime, load_cache, save_cache};

/// (lowercase family name, bold, italic) -> (file path, face index within TTC)
type FontLookup = HashMap<(String, bool, bool), (PathBuf, u32)>;

static FONT_INDEX: OnceLock<FontLookup> = OnceLock::new();
/// Lowercase families that only Mac Roman–named macOS system faces provide.
static MAC_ONLY_FAMILIES: OnceLock<HashSet<String>> = OnceLock::new();

type DefaultEmbeddedFontRecord = (Vec<String>, &'static [u8]);
static DEFAULT_EMBEDDED_FONT: OnceLock<DefaultEmbeddedFontRecord> = OnceLock::new();

type ExtraEmbeddedFontRecord = (Vec<String>, Arc<Vec<u8>>);
type FallbackFontStore = RwLock<Vec<ExtraEmbeddedFontRecord>>;
static EXTRA_EMBEDDED_FONTS: OnceLock<FallbackFontStore> = OnceLock::new();

/// Registry for custom fallback fonts shared by one conversion or batch.
#[derive(Clone, Default)]
pub struct FallbackFontScope(Arc<FallbackFontStore>);

thread_local! {
    static ACTIVE_FONTS: RefCell<Option<FallbackFontScope>> = const { RefCell::new(None) };
}

/// Run synchronous registration or rendering with this registry on the current thread.
pub fn with_fallback_font_scope<T>(scope: &FallbackFontScope, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<FallbackFontScope>);

    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE_FONTS.with(|active| active.replace(self.0.take()));
        }
    }

    let _restore = Restore(ACTIVE_FONTS.with(|active| active.replace(Some(scope.clone()))));
    run()
}

fn with_font_store<T>(run: impl FnOnce(&FallbackFontStore) -> T) -> T {
    let active = ACTIVE_FONTS.with(|active| active.borrow().clone());
    match active {
        Some(scope) => run(&scope.0),
        None => run(EXTRA_EMBEDDED_FONTS.get_or_init(RwLock::default)),
    }
}

pub fn register_default_embedded_font(names: Vec<String>, data: &'static [u8]) {
    let _ = DEFAULT_EMBEDDED_FONT.set((names, data));
}

pub(super) fn get_default_embedded_font() -> Option<&'static (Vec<String>, &'static [u8])> {
    DEFAULT_EMBEDDED_FONT.get()
}

pub fn register_fallback_font_bytes(names: Vec<String>, bytes: Vec<u8>) {
    register_shared_fallback_font(names, &Arc::new(bytes));
}

/// Copies a borrowed fallback font only when the registry needs a new entry.
pub fn register_fallback_font_slice(names: Vec<String>, bytes: &[u8]) {
    with_font_store(|store| {
        register_fallback_font(store, names, bytes, || Arc::new(bytes.to_vec()))
    });
}

/// Shares the caller's fallback font allocation with the renderer.
pub fn register_shared_fallback_font(names: Vec<String>, bytes: &Arc<Vec<u8>>) {
    with_font_store(|store| register_fallback_font(store, names, bytes, || Arc::clone(bytes)));
}

fn register_fallback_font(
    store: &RwLock<Vec<ExtraEmbeddedFontRecord>>,
    names: Vec<String>,
    bytes: &[u8],
    load_bytes: impl FnOnce() -> Arc<Vec<u8>>,
) {
    if bytes.is_empty() {
        return;
    }

    let mut normalized = HashSet::new();
    let names: Vec<String> = names
        .into_iter()
        .filter(|name| !name.trim().is_empty() && normalized.insert(name.trim().to_lowercase()))
        .collect();
    if names.is_empty() {
        return;
    }
    let Ok(mut guard) = store.write() else {
        log::error!("Fallback font registry lock is poisoned");
        return;
    };
    if let Some((aliases, _)) = guard.iter_mut().find(|(_, data)| data.as_slice() == bytes) {
        let mut existing: HashSet<_> = aliases
            .iter()
            .map(|name| name.trim().to_lowercase())
            .collect();
        aliases.extend(
            names
                .into_iter()
                .filter(|name| existing.insert(name.trim().to_lowercase())),
        );
    } else {
        guard.push((names, load_bytes()));
    }
}

pub(super) fn find_extra_embedded_font(name: &str) -> Option<Arc<Vec<u8>>> {
    let target = name.trim().to_lowercase();
    if target.is_empty() {
        return None;
    }
    with_font_store(|store| {
        let Ok(guard) = store.read() else {
            log::error!("Fallback font registry lock is poisoned");
            return None;
        };
        guard.iter().find_map(|(names, data)| {
            names
                .iter()
                .any(|n| n.trim().to_lowercase() == target)
                .then(|| Arc::clone(data))
        })
    })
}

pub(super) fn extra_embedded_font_primary_names() -> Vec<String> {
    with_font_store(|store| {
        let Ok(guard) = store.read() else {
            log::error!("Fallback font registry lock is poisoned");
            return Vec::new();
        };
        guard
            .iter()
            .filter_map(|(names, _)| names.first().cloned())
            .collect()
    })
}

/// Return all localized family names for a font face (deduplicated by lowercase),
/// and whether they came only from Mac Roman records: macOS system faces such as
/// Helvetica, Times, Courier, Optima and Apple's Symbol carry no Unicode family
/// name. Those rank below every other face (see `scan_font_dirs`).
fn font_family_names(face: &Face) -> (Vec<String>, bool) {
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    let family = || {
        face.names()
            .into_iter()
            .filter(|n| n.name_id == ttf_parser::name_id::FAMILY)
    };
    for s in family()
        .filter(|n| n.is_unicode())
        .filter_map(|n| n.to_string())
    {
        if seen.insert(s.to_lowercase()) {
            names.push(s);
        }
    }
    if !names.is_empty() {
        return (names, false);
    }
    // ponytail: ASCII-only Mac Roman decode; every such family name seen is ASCII.
    for n in family().filter(|n| {
        n.platform_id == ttf_parser::PlatformId::Macintosh
            && n.encoding_id == 0
            && n.name.is_ascii()
    }) {
        let s = String::from_utf8_lossy(n.name).into_owned();
        if seen.insert(s.to_lowercase()) {
            names.push(s);
        }
    }
    (names, true)
}

/// Returns `(names, bold, italic, mac_roman_only, off_weight)` — one entry with
/// ALL localized family names.
fn read_font_style(data: &[u8], face_index: u32) -> Option<(Vec<String>, bool, bool, bool, bool)> {
    let face = Face::parse(data, face_index).ok()?;
    let (names, mac_roman_only) = font_family_names(&face);
    if names.is_empty() {
        return None;
    }
    // Thin, Light, Black… faces that share the family name of the regular
    // and bold ones (Apple's HelveticaNeue.ttc: only its Thin face carries a
    // Unicode family name, so it outranked the Mac-Roman-only Regular).
    let off_weight = !(350..=750).contains(&face.weight().to_number());
    Some((
        names,
        face.is_bold(),
        face.is_italic(),
        mac_roman_only,
        off_weight,
    ))
}

fn font_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    // The scan is a LIFO stack and the first-scanned face wins, so later entries
    // here outrank earlier ones. Platform-specific system font directories first.
    #[cfg(target_os = "macos")]
    {
        dirs.extend([
            "/Library/Fonts".into(),
            "/System/Library/Fonts".into(),
            "/System/Library/Fonts/Supplemental".into(),
        ]);
        if let Ok(home) = env::var("HOME") {
            dirs.push(PathBuf::from(&home).join("Library/Fonts"));
        }
    }

    #[cfg(target_os = "linux")]
    {
        dirs.extend(["/usr/share/fonts".into(), "/usr/local/share/fonts".into()]);
        if let Ok(home) = env::var("HOME") {
            dirs.push(PathBuf::from(home).join(".local/share/fonts"));
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(windir) = env::var("WINDIR") {
            dirs.push(PathBuf::from(windir).join("Fonts"));
        } else {
            dirs.push("C:\\Windows\\Fonts".into());
        }
    }

    // DOCXIDE_FONTS pushed last = HIGHEST priority. A directory supplied explicitly
    // pins the font build regardless of what the host has installed (#105); the
    // system directories still fill in the families and styles it lacks.
    if let Some(val) = env::var_os("DOCXIDE_FONTS") {
        dirs.extend(custom_font_dirs(&val));
    }

    dirs
}

/// `DOCXIDE_FONTS` entries in stack order: the first directory listed is pushed
/// last, so the scan pops it first and it wins over the ones after it (like PATH).
fn custom_font_dirs(val: &OsStr) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = env::split_paths(val)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    paths.reverse();
    paths
}

#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_and_nested_conversions_keep_fallback_aliases_local() {
        let first = FallbackFontScope::default();
        let second = FallbackFontScope::default();
        let barrier = std::sync::Barrier::new(2);
        let alias = "WorDF test scope";
        std::thread::scope(|threads| {
            for (scope, byte) in [(&first, 1), (&second, 2)] {
                let barrier = &barrier;
                threads.spawn(move || {
                    with_fallback_font_scope(scope, || {
                        register_fallback_font_slice(vec![alias.into()], &[byte]);
                        barrier.wait();
                        assert_eq!(find_extra_embedded_font(alias).unwrap().as_slice(), &[byte]);
                    })
                });
            }
        });
        with_fallback_font_scope(&first, || {
            with_fallback_font_scope(&second, || {
                assert_eq!(find_extra_embedded_font(alias).unwrap().as_slice(), &[2]);
            });
            assert_eq!(find_extra_embedded_font(alias).unwrap().as_slice(), &[1]);
        });
        assert!(find_extra_embedded_font(alias).is_none());
    }

    use super::*;

    #[test]
    fn duplicate_registration_does_not_load_font_bytes() {
        let store = RwLock::new(Vec::new());
        let bytes = Arc::new(vec![1, 2, 3]);
        let names = vec!["Family".to_string(), "Alias".to_string()];

        register_fallback_font(&store, names.clone(), &bytes, || Arc::clone(&bytes));
        register_fallback_font(
            &store,
            vec![" family ".into(), "New Alias".into()],
            &bytes,
            || panic!("duplicate registration should not load font bytes"),
        );

        let entries = store.read().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, ["Family", "Alias", "New Alias"]);
        assert!(Arc::ptr_eq(&entries[0].1, &bytes));
    }

    #[test]
    fn same_family_and_length_can_register_distinct_fonts() {
        let store = RwLock::new(Vec::new());
        for bytes in [[1, 2, 3], [1, 2, 4]] {
            register_fallback_font(&store, vec!["Family".into()], &bytes, || {
                Arc::new(bytes.to_vec())
            });
        }
        assert_eq!(store.read().unwrap().len(), 2);
    }

    #[test]
    fn first_listed_custom_dir_is_popped_first() {
        let joined = env::join_paths(["a", "", "b", "c"]).unwrap();
        let dirs = custom_font_dirs(&joined);
        assert_eq!(dirs, [PathBuf::from("c"), "b".into(), "a".into()]);
    }
}

fn font_ext(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

fn is_font_file(path: &Path) -> bool {
    matches!(font_ext(path).as_deref(), Some("ttf" | "otf" | "ttc"))
}

fn scan_single_font_file(
    file_path: &Path,
    index: &mut FontLookup,
    mac_roman_index: &mut FontLookup,
    off_weight_index: &mut FontLookup,
    new_cache: &mut FontCache,
) {
    let Ok(file) = fs::File::open(file_path) else {
        return;
    };
    let Ok(data) = (unsafe { Mmap::map(&file) }) else {
        return;
    };
    let face_count = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
    let mut faces = Vec::new();
    for face_idx in 0..face_count {
        if let Some((families, bold, italic, mac_roman_only, off_weight)) =
            read_font_style(&data, face_idx)
        {
            for family in families {
                let tier = if off_weight {
                    &mut *off_weight_index
                } else if mac_roman_only {
                    &mut *mac_roman_index
                } else {
                    &mut *index
                };
                tier.entry((family.to_lowercase(), bold, italic))
                    .or_insert((file_path.to_path_buf(), face_idx));
                faces.push(CachedFace {
                    family,
                    bold,
                    italic,
                    face_index: face_idx,
                    mac_roman_only,
                    off_weight,
                });
            }
        }
    }
    new_cache
        .files
        .insert(file_path.to_path_buf(), CachedFile { faces });
}

const MAX_FONT_DIRECTORIES: usize = 4_096;
const MAX_FONT_DIRECTORY_ENTRIES: usize = 50_000;

fn scan_font_dirs() -> FontLookup {
    let t0 = Instant::now();
    let mut index = FontLookup::new();
    // Mac-Roman-only faces fill in only the families nothing else provides, so
    // Apple's Symbol never shadows the vendored Microsoft Symbol (bullets).
    let mut mac_roman_index = FontLookup::new();
    // Off-weight faces fill in only the styles no regular-weight face provides.
    let mut off_weight_index = FontLookup::new();
    let dirs = font_directories();

    let no_cache = env::var("DOCXIDE_NO_FONT_CACHE").is_ok();

    let cache = if no_cache {
        FontCache::default()
    } else {
        load_cache()
    };
    let mut new_cache = FontCache::default();
    let mut files_scanned: u32 = 0;
    let mut dirs_cached: u32 = 0;
    let mut dirs_scanned: u32 = 0;
    let mut visited_dirs = HashSet::new();
    let mut visited_files = HashSet::new();
    let mut remaining_entries = MAX_FONT_DIRECTORY_ENTRIES;

    let mut stack: Vec<PathBuf> = dirs;
    while let Some(dir) = stack.pop() {
        let Ok(canonical) = fs::canonicalize(&dir) else {
            continue;
        };

        if canonical.is_file() {
            if is_font_file(&dir) && visited_files.insert(canonical.clone()) {
                files_scanned += 1;
                scan_single_font_file(
                    &canonical,
                    &mut index,
                    &mut mac_roman_index,
                    &mut off_weight_index,
                    &mut new_cache,
                );
            }
            continue;
        }

        let dir = canonical;
        if visited_dirs.len() >= MAX_FONT_DIRECTORIES
            || remaining_entries == 0
            || !visited_dirs.insert(dir.clone())
        {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        let mut subdirs = Vec::new();
        let mut font_files = Vec::new();
        for entry in entries.take(remaining_entries) {
            remaining_entries -= 1;
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.is_dir() {
                subdirs.push(path);
            } else if is_font_file(&path)
                && let Ok(canonical) = fs::canonicalize(&path)
                && canonical.is_file()
                && visited_files.insert(canonical.clone())
            {
                font_files.push(canonical);
            }
        }
        stack.extend(subdirs);

        if font_files.is_empty() {
            continue;
        }

        let current_mtime = dir_mtime(&dir);

        if let Some(&cached_mtime) = cache.dir_mtimes.get(&dir)
            && cached_mtime == current_mtime
        {
            dirs_cached += 1;
            new_cache.dir_mtimes.insert(dir.clone(), current_mtime);
            for file_path in &font_files {
                if let Some(cached_file) = cache.files.get(file_path) {
                    for face in &cached_file.faces {
                        let tier = if face.off_weight {
                            &mut off_weight_index
                        } else if face.mac_roman_only {
                            &mut mac_roman_index
                        } else {
                            &mut index
                        };
                        tier.entry((face.family.to_lowercase(), face.bold, face.italic))
                            .or_insert((file_path.clone(), face.face_index));
                    }
                    new_cache
                        .files
                        .insert(file_path.clone(), cached_file.clone());
                }
            }
            continue;
        }

        // Directory changed — scan all font files in it
        dirs_scanned += 1;
        new_cache.dir_mtimes.insert(dir, current_mtime);
        for file_path in font_files {
            files_scanned += 1;
            scan_single_font_file(
                &file_path,
                &mut index,
                &mut mac_roman_index,
                &mut off_weight_index,
                &mut new_cache,
            );
        }
    }

    let mut mac_only = HashSet::new();
    for (key, value) in mac_roman_index {
        if let std::collections::hash_map::Entry::Vacant(slot) = index.entry(key) {
            mac_only.insert(slot.key().0.clone());
            slot.insert(value);
        }
    }
    for (key, value) in off_weight_index {
        index.entry(key).or_insert(value);
    }
    let _ = MAC_ONLY_FAMILIES.set(mac_only);

    if !no_cache {
        save_cache(&new_cache);
    }

    log::info!(
        "Font scan: {:.1}ms, {} dirs cached / {} scanned, {} files parsed → {} entries",
        t0.elapsed().as_secs_f64() * 1000.0,
        dirs_cached,
        dirs_scanned,
        files_scanned,
        index.len(),
    );

    index
}

fn get_font_index() -> &'static FontLookup {
    FONT_INDEX.get_or_init(scan_font_dirs)
}

/// True if only a macOS system face provides this family (Helvetica, Optima…),
/// which Windows Word, including Mac Word's online PDF export, never has.
pub(super) fn is_mac_only_family(name: &str) -> bool {
    get_font_index();
    MAC_ONLY_FAMILIES
        .get()
        .is_some_and(|s| s.contains(&name.to_lowercase()))
}

/// Parse one face of a font file (memory-mapped, so only the tables touched are read).
pub(super) fn probe_face<T>(path: &Path, face_index: u32, f: impl FnOnce(&Face) -> T) -> Option<T> {
    let file = fs::File::open(path).ok()?;
    let data = unsafe { Mmap::map(&file) }.ok()?;
    Face::parse(&data, face_index).ok().map(|face| f(&face))
}

/// Look up a font file by family name and style using the OS/2 table metadata index.
/// Falls back to the regular variant if the requested bold/italic is not available.
/// Returns `(path, face_index, face_bold, face_italic)`.
pub(super) fn find_font_file(
    font_name: &str,
    bold: bool,
    italic: bool,
) -> Option<(PathBuf, u32, bool, bool)> {
    let index = get_font_index();
    let key = font_name.to_lowercase();
    if let Some((path, face_index)) = index.get(&(key.clone(), bold, italic)) {
        return Some((path.clone(), *face_index, bold, italic));
    }
    // A plain regular request that misses falls through to a generic family
    // fallback rather than borrowing this family's bold/italic face, which would
    // render unexpectedly heavy/slanted.
    if !bold && !italic {
        return None;
    }
    // A styled variant was requested but the exact (bold, italic) face is absent.
    // Relax the style axes and accept any same-family face: keeping the family's
    // real glyphs beats dropping to a different family, and synthetic bold/oblique
    // covers the style gap (we report exact_match=false). Some families ship only a
    // single styled face — e.g. Vivaldi is an italic-flagged script with no upright
    // or bold variant, so "Vivaldi bold" only resolves once we try (regular,italic).
    for (b, i) in [(bold, !italic), (!bold, italic), (!bold, !italic)] {
        if let Some((path, face_index)) = index.get(&(key.clone(), b, i)) {
            return Some((path.clone(), *face_index, b, i));
        }
    }
    None
}
