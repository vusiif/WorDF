//! Versioned incremental conversion fingerprinting and PDF integrity verification.
//! License: GPL-3.0-or-later

use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use wordf::transaction::{atomic_commit_rename, create_exclusive_temp_file, resume_sidecar_path};
use wordf::ConversionOptions;

#[allow(unused_imports)]
pub use wordf::transaction::RESUME_SIDECAR_EXT;

const MAX_SIDECAR_BYTES: u64 = 256;

/// Returns the lowercase input file extension, if present and valid UTF-8.
pub fn normalized_input_ext(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_lowercase())
}

fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(hex, "{:02x}", b);
    }
    hex
}

fn sha256_hex(bytes: &[u8]) -> String {
    encode_hex(&Sha256::digest(bytes))
}

fn sha256_file_hex(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.is_symlink() || !meta.is_file() {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(encode_hex(&hasher.finalize()))
}

fn update_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn update_opt_str(hasher: &mut Sha256, opt: Option<&str>) {
    match opt {
        Some(s) => {
            hasher.update([1u8]);
            update_len_prefixed(hasher, s.as_bytes());
        }
        None => {
            hasher.update([0u8]);
        }
    }
}

/// Computes a canonical, length-prefixed SHA-256 fingerprint for a conversion task based on
/// post-decryption input content, input extension, engine version, font fallback policies,
/// page range, metadata, and strict mode.
///
/// Note: `options.password` is intentionally NOT hashed into the fingerprint (no offline
/// password cracking oracle in the sidecar). Password verification is enforced beforehand by
/// `decrypt_office_document`, and `effective_input_bytes` is the post-decryption payload.
pub fn compute_conversion_fingerprint(
    effective_input_bytes: &[u8],
    input_ext: Option<&str>,
    options: &ConversionOptions,
    strict: bool,
) -> String {
    let mut hasher = Sha256::new();

    // Domain separation tag for canonical length-prefixed v2 fingerprint
    hasher.update(b"WORDF_FP_V2");

    // 1. Tool version
    update_len_prefixed(&mut hasher, env!("CARGO_PKG_VERSION").as_bytes());

    // 2. Post-decryption input bytes SHA-256 (fixed 32 bytes)
    hasher.update(Sha256::digest(effective_input_bytes));

    // 3. Input file extension (lowercased; affects extension_mismatch diagnostics)
    let ext_lower = input_ext.map(|e| e.to_lowercase());
    update_opt_str(&mut hasher, ext_lower.as_deref());

    // 4. Format override (fixed 1 byte)
    let fmt_tag: u8 = match options.format {
        wordf::InputFormat::Auto => 0,
        wordf::InputFormat::Doc => 1,
        wordf::InputFormat::Docx => 2,
    };
    hasher.update([fmt_tag]);

    // 5. Primary fallback font name and bytes
    update_opt_str(&mut hasher, options.fallback_font_name.as_deref());
    match options.fallback_font_bytes {
        Some(ref bytes) => {
            hasher.update([1u8]);
            hasher.update(Sha256::digest(bytes));
        }
        None => {
            hasher.update([0u8]);
        }
    }

    // 6. Available font names (sorted, count-prefixed, each length-prefixed)
    let mut sorted_fonts = options.available_font_names.clone();
    sorted_fonts.sort();
    hasher.update((sorted_fonts.len() as u64).to_le_bytes());
    for f in &sorted_fonts {
        update_len_prefixed(&mut hasher, f.as_bytes());
    }

    // 7. Fallback chain
    match options.fallback_chain {
        Some(ref chain) => {
            hasher.update([1u8]);
            hasher.update((chain.items.len() as u64).to_le_bytes());
            for item in &chain.items {
                update_len_prefixed(&mut hasher, item.family_name.as_bytes());
                hasher.update(Sha256::digest(item.font_bytes.as_slice()));
            }
        }
        None => {
            hasher.update([0u8]);
        }
    }

    // 8. Pages range
    match options.pages {
        Some(ref pages) => {
            hasher.update([1u8]);
            hasher.update((pages.len() as u64).to_le_bytes());
            for &p in pages {
                hasher.update((p as u64).to_le_bytes());
            }
        }
        None => {
            hasher.update([0u8]);
        }
    }

    // 9. Document metadata
    match options.metadata {
        Some(ref meta) => {
            hasher.update([1u8]);
            update_opt_str(&mut hasher, meta.title.as_deref());
            update_opt_str(&mut hasher, meta.author.as_deref());
            update_opt_str(&mut hasher, meta.subject.as_deref());
            update_opt_str(&mut hasher, meta.keywords.as_deref());
        }
        None => {
            hasher.update([0u8]);
        }
    }

    // 10. Strict mode (fixed 1 byte)
    hasher.update([u8::from(strict)]);

    encode_hex(&hasher.finalize())
}

/// Computes the sidecar file path for an output PDF destination.
pub fn sidecar_path(pdf_path: &Path) -> std::path::PathBuf {
    resume_sidecar_path(pdf_path)
}

/// Returns true iff a non-symlink regular WorDF fingerprint sidecar already exists for `out_pdf`.
pub fn is_wor_df_managed_pdf(out_pdf: &Path) -> bool {
    let sidecar = sidecar_path(out_pdf);
    match fs::symlink_metadata(&sidecar) {
        Ok(meta) => !meta.is_symlink() && meta.is_file(),
        Err(_) => false,
    }
}

/// Returns true iff `rep_path` is an existing regular non-symlink file whose first 1024 bytes
/// start with `{` and contain `"schema_version"` (a WorDF JSON execution report).
pub fn is_wor_df_managed_report(rep_path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(rep_path) else {
        return false;
    };
    if meta.is_symlink() || !meta.is_file() {
        return false;
    }
    let Ok(file) = fs::File::open(rep_path) else {
        return false;
    };
    let mut buf = Vec::with_capacity(1024);
    if file.take(1024).read_to_end(&mut buf).is_err() {
        return false;
    }
    if !buf.starts_with(b"{") {
        return false;
    }
    let prefix = String::from_utf8_lossy(&buf);
    prefix.contains("\"schema_version\"")
}

/// Verifies that `path` is an existing, non-symlink, non-corrupt PDF file.
/// Validates:
/// 1. File exists, is not a symlink, and is a regular file.
/// 2. Size >= 32 bytes.
/// 3. Starts with b"%PDF-".
/// 4. Within the last 1024 bytes (or whole file), contains b"%%EOF".
pub fn verify_output_pdf_integrity(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_symlink() || !meta.is_file() || meta.len() < 32 {
        return false;
    }

    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };

    // Check header
    let mut header = [0u8; 5];
    if file.read_exact(&mut header).is_err() || &header != b"%PDF-" {
        return false;
    }

    // Check trailer: last 1024 bytes
    let total_len = meta.len();
    let tail_read_len = (1024u64).min(total_len) as usize;
    let seek_pos = total_len.saturating_sub(tail_read_len as u64);

    if file.seek(SeekFrom::Start(seek_pos)).is_err() {
        return false;
    }

    let mut tail_buf = vec![0u8; tail_read_len];
    if file.read_exact(&mut tail_buf).is_err() {
        return false;
    }

    tail_buf.windows(5).any(|w| w == b"%%EOF")
}

/// Checks whether an existing output PDF qualifies for skipping under `--resume`.
/// Validates physical PDF structure, conversion fingerprint equality, and output PDF SHA-256.
pub fn check_resume_match(
    effective_input_bytes: &[u8],
    input_ext: Option<&str>,
    out_pdf: &Path,
    options: &ConversionOptions,
    strict: bool,
) -> bool {
    if !verify_output_pdf_integrity(out_pdf) {
        return false;
    }

    let sidecar = sidecar_path(out_pdf);
    let Ok(sc_meta) = fs::symlink_metadata(&sidecar) else {
        return false;
    };
    if sc_meta.is_symlink() || !sc_meta.is_file() || sc_meta.len() > MAX_SIDECAR_BYTES {
        return false;
    }

    let Ok(file) = fs::File::open(&sidecar) else {
        return false;
    };
    let mut buf = Vec::new();
    if file
        .take(MAX_SIDECAR_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() as u64 > MAX_SIDECAR_BYTES
    {
        return false;
    }
    let Ok(recorded) = String::from_utf8(buf) else {
        return false;
    };

    let Some((recorded_conv_fp, recorded_pdf_sha)) = recorded.trim().split_once(':') else {
        return false;
    };
    if recorded_conv_fp.len() != 64 || recorded_pdf_sha.len() != 64 {
        return false;
    }

    let expected_fp =
        compute_conversion_fingerprint(effective_input_bytes, input_ext, options, strict);
    if recorded_conv_fp != expected_fp {
        return false;
    }

    let Some(actual_pdf_sha) = sha256_file_hex(out_pdf) else {
        return false;
    };
    actual_pdf_sha == recorded_pdf_sha
}

/// Atomically writes a `<conv_fp>:<output_pdf_sha256>` sidecar adjacent to `out_pdf`.
/// Refuses to follow pre-existing symlinks or write to directories, and commits via an
/// exclusive temporary file (`0600` on Unix / `share_mode(0)` on Windows) + `sync_all()` +
/// handle close + atomic rename.
pub fn write_resume_fingerprint(
    out_pdf: &Path,
    conv_fingerprint: &str,
    pdf_bytes: &[u8],
) -> io::Result<()> {
    let sidecar = sidecar_path(out_pdf);
    if let Ok(meta) = fs::symlink_metadata(&sidecar) {
        if meta.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing to write resume sidecar to symlink {:?}", sidecar),
            ));
        }
        if meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Resume sidecar path {:?} is a directory", sidecar),
            ));
        }
    }

    let pdf_sha = sha256_hex(pdf_bytes);
    let payload = format!("{}:{}", conv_fingerprint, pdf_sha);

    let mut guard = create_exclusive_temp_file(&sidecar, "fp").map_err(|code| {
        io::Error::other(format!(
            "Failed to create exclusive temporary file for resume sidecar {:?} (exit code {})",
            sidecar, code
        ))
    })?;

    if let Err(e) = guard.write_all_and_sync(payload.as_bytes()) {
        guard.cleanup();
        return Err(e);
    }

    if let Err(e) = atomic_commit_rename(&guard.path, &sidecar, true) {
        guard.cleanup();
        return Err(e);
    }

    guard.committed = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordf::DocumentMetadata;

    #[test]
    fn test_compute_fingerprint_deterministic_and_sensitive() {
        let input = b"Hello WorDF Test";
        let opts1 = ConversionOptions::default();
        let fp1 = compute_conversion_fingerprint(input, Some("docx"), &opts1, false);
        let fp2 = compute_conversion_fingerprint(input, Some("docx"), &opts1, false);
        assert_eq!(fp1, fp2);

        // Extension change affects fingerprint
        let fp_ext = compute_conversion_fingerprint(input, Some("doc"), &opts1, false);
        assert_ne!(fp1, fp_ext);

        // Strict change affects fingerprint
        let fp_strict = compute_conversion_fingerprint(input, Some("docx"), &opts1, true);
        assert_ne!(fp1, fp_strict);

        // Page change affects fingerprint
        let mut opts_pages = opts1.clone();
        opts_pages.pages = Some(vec![0, 1]);
        let fp_pages = compute_conversion_fingerprint(input, Some("docx"), &opts_pages, false);
        assert_ne!(fp1, fp_pages);

        // Font change affects fingerprint
        let mut opts_font = opts1.clone();
        opts_font.fallback_font_name = Some("CustomFont".to_string());
        let fp_font = compute_conversion_fingerprint(input, Some("docx"), &opts_font, false);
        assert_ne!(fp1, fp_font);

        // Password is NOT hashed into the fingerprint (no offline oracle)
        let mut opts_pwd = opts1.clone();
        opts_pwd.password = Some("SecretPassword!".to_string());
        let fp_pwd = compute_conversion_fingerprint(input, Some("docx"), &opts_pwd, false);
        assert_eq!(fp1, fp_pwd);
    }

    #[test]
    fn test_fingerprint_no_metadata_delimiter_collision() {
        let input = b"Same input";
        let opts_a = ConversionOptions {
            metadata: Some(DocumentMetadata {
                title: Some("fooA:bar".to_string()),
                author: None,
                subject: None,
                keywords: None,
            }),
            ..Default::default()
        };
        let opts_b = ConversionOptions {
            metadata: Some(DocumentMetadata {
                title: Some("foo".to_string()),
                author: Some("bar".to_string()),
                subject: None,
                keywords: None,
            }),
            ..Default::default()
        };
        let fp_a = compute_conversion_fingerprint(input, Some("docx"), &opts_a, false);
        let fp_b = compute_conversion_fingerprint(input, Some("docx"), &opts_b, false);
        assert_ne!(fp_a, fp_b);
    }

    #[test]
    fn test_resume_match_detects_pdf_tampering_even_with_valid_header_and_eof() {
        let dir = std::env::temp_dir().join(format!(
            "wordf_resume_sha_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("out.pdf");
        let input = b"decrypted payload";
        let opts = ConversionOptions::default();
        let valid_pdf = b"%PDF-1.4 original body payload trailer %%EOF";
        fs::write(&pdf_path, valid_pdf).unwrap();

        let fp = compute_conversion_fingerprint(input, Some("docx"), &opts, false);
        write_resume_fingerprint(&pdf_path, &fp, valid_pdf).unwrap();
        assert!(is_wor_df_managed_pdf(&pdf_path));
        assert!(check_resume_match(
            input,
            Some("docx"),
            &pdf_path,
            &opts,
            false
        ));

        // Tamper with middle bytes while preserving %PDF- and %%EOF
        let tampered_pdf = b"%PDF-1.4 TAMPERED body payload trailer %%EOF";
        fs::write(&pdf_path, tampered_pdf).unwrap();
        assert!(!check_resume_match(
            input,
            Some("docx"),
            &pdf_path,
            &opts,
            false
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
