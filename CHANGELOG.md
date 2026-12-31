# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [2.1.1]

### Fixed
- DOCX text detection and font adaptation recognize alternate prefixes and default namespaces, preserve Strict WordprocessingML namespaces, and keep DrawingML text separate from Word runs.
- Custom fallback fonts in TrueType collections can supply glyphs from later faces. Independent conversions and batches use separate custom fallback font registrations.
- Word 97–2003 DOC metadata decodes ANSI fields using the document's SummaryInformation code page when supported.
- The CLI accepts existing inputs named `a`, `b`, or `c` and literal font paths containing commas. Analysis and single-file conversion both reject final input symlinks.

### Changed
- Font discovery deduplicates directory and file aliases, bounds directory traversal and index reads, and writes the font index through an exclusively created temporary file.
- DOCX adaptation skips style rewrites when no supported Word text part contains CJK text.
- The first `--resume` run after upgrading regenerates PDFs tracked by older versions because the conversion fingerprint includes the WorDF version.

### Tests
- Batch regression tests check PDF contents and report statuses when resuming and verify budget admission and multi-worker cancellation.

## [2.1.0]

### Changed
- Lite builds skip the Zstandard dependency used to compress the embedded CJK font.
- Verbose batch output reports planning, budget wait, preflight, conversion, and delivery timings.
- Batch memory estimates account for PNG resize buffers and 16-bit decoding. Small inline PNGs can share an estimate for resize scratch within a document.
- Batch conversions reuse parsed fallback fonts across workers. The renderer shares font bytes with the fallback chain and skips copying fonts it has already registered.
- Lanczos3 downscaling of integer raster images reuses one intermediate row while preserving the original sampling and rounding.
- Memory-budgeted batches can start a limited number of smaller jobs while the first queued job waits for memory.
- Batch memory estimates account for the smaller Lanczos workspace when a document contains one strongly downscaled inline PNG with a supported pixel format.
- Raster image embedding stops encoding a JPEG candidate once it reaches the size of the competing Flate stream.
- Raster image embedding reuses decoded pixel storage and allocates an alpha mask only when needed.
- Batch memory estimates account for sequential pixel-buffer reuse when a document contains multiple plain inline RGB PNGs that render without resizing.
- DOCX ZIP validation reuses one image probe buffer, reads dimensions from file contents, and retains more data only when needed to identify an image or its size.
- Legacy DOC conversion validates the DOCX produced by the bridge. DOC metadata comes from the bounded root SummaryInformation stream.
- Agile decryption reuses a single payload buffer and a stack-based IV digest while retaining the existing integrity checks.
- Custom fallback fonts without an explicit family name use a family name read from the font, when available. Font registration merges aliases for identical font bytes.

### Fixed
- DOCX font adaptation preserves revision properties and updates the intended run or style properties. Core properties manifest updates also handle prefixed XML.
- Batch memory estimates are more conservative for cropped or effected PNGs and for batches with unevenly sized images. The renderer bounds inner image decoding and effect calculations.
- Page selection failures keep their typed error category. Atomic output failures retain the underlying operating-system error.

### Security
- File inputs, password files, and custom fonts use bounded regular-file reads. CLI password buffers are cleared after use, and custom font discovery has a total read budget.
- Resume checks validate output markers and include configured font content in the fingerprint. Existing tracked PDFs are converted once on the next `--resume` run to refresh older fingerprints.

## [2.0.0] - 2026-12-27

See [Migrating from 1.1](README.md#migrating-from-11) for Rust API changes.

### Added
- `--max-memory <MiB>` optionally limits batch concurrency using estimated memory costs. Documents that exceed the budget or cannot be estimated run alone.
- Ctrl+C stops scheduling new batch tasks, lets active tasks finish their output transactions, and exits with code 7. Requested JSON reports include pending files as `cancelled`.

### Changed
- Characters the CJK fallback font lacks are now drawn with another installed font and reported as a `font.glyph_fallback` warning. Conversion fails with `MissingFont` only when no available font has the character.
- Characters missing from a run's font can now come from several fallback fonts instead of one, including SimSun-ExtB and MingLiU-ExtB for rare Han characters.
- Files from Word versions older than Word 97 are now reported as `UnsupportedVersion` with a hint to save as DOCX, instead of `CorruptInput` or `UnsupportedFormat`.
- DOCX adaptation returns the original package without rebuilding the ZIP when document parts and metadata need no changes.

### Dependencies
- Upgraded WorDF's direct `cfb` dependency to 0.17.0.
- Upgraded `zip` to 9.x in both `wordf` and the vendored `docxide-pdf`, and `rwml` to 0.1.5, leaving a single `zip` version in the lockfile.
- Removed the `cargo audit` ignore list; the `zip` advisories it covered no longer apply.

### Removed
- **Breaking:** Removed `compat::convert_route_a_doc_rwml` and `compat::convert_route_a_doc_rwml_with_fonts` because the legacy PDF renderer can abort the process on malformed DOC files. Use `wordf::convert` or the corresponding `compat::convert_route_b_doc_bridge*` function for DOC-to-PDF conversion.

### Security
- Image dimension checks now cover images stored under an `.xml` or `.rels` name and JPEGs whose size follows more than 64 KiB of metadata.
- DOCX packages with duplicate entry names, whether identical or differing only by ASCII case, are now rejected as `CorruptInput`.

### Security & Hardening (Round 3 Audit Phase 1)
- **Sidecar & `--resume` Safety**:
  - Isolated `<output.pdf>.wordf-fingerprint` sidecars in pre-flight target validation (single & batch), rejected symlinks, and switched sidecar writes to atomic exclusive temp files (`0600` on Unix / `share_mode(0)` on Windows).
  - Removed static-salt SHA-256 password hashing from sidecars (preventing offline password cracking); `--resume` now fingerprints post-decryption bytes with canonical length-prefixed encoding, input extension, and committed PDF SHA-256 verification.
  - Decoupled `--resume` from blind `--overwrite`: unmanaged existing PDFs and non-WorDF report files are no longer overwritten without `--overwrite`.
- **ZIP, CFB, Page-Filter & `docxide-pdf` DoS / Abort Defenses**:
  - Stream-counted actual decompressed bytes across all DOCX ZIP entries (rejecting spoofed header sizes and cumulative > 64 MiB bombs) and checked image dimensions/pixels on all non-XML entries regardless of ZIP path prefix.
  - Bounded `patches/docxide-pdf` ZIP reads, chart point indices (`<= 10,000`), `altChunk`/table column spans (`<= 1,024`), WMF blit dimensions, and shadow blur mask buffers (`<= 2048 px`).
  - Rejected empty, duplicate, and unsorted `ConversionOptions::pages` slices in Core API and `docxide-pdf`, preventing OOB panics/aborts and dangling `/StructParent` keys.
  - Enforced `MAX_DOC_STREAMS`, error propagation, and stream-size limits prior to decryption and across all CFB streams; guarded TrueType Format 12/4 CMap and DOC metadata offset arithmetic against overflow.
  - Hardened legacy `compat.rs` entrypoints with input size, encryption, and container validation.
- **Agile Encryption Hardening**:
  - Fixed `package_key` slicing to use `keyData/@keyBits`; migrated XML parsing to strict namespace-aware `NsReader` without silent defaults; enforced upfront padded ciphertext length, `flags == 0x40`, and full HMAC key/value length checks.
  - Replaced non-volatile wiping with `write_volatile` + `SeqCst` fence zeroization across KDF/HMAC buffers and switched HMAC to zero-copy streaming.
- **CLI, Filesystem Transactions & Font/XML Parity**:
  - Rejected `--password-stdin` with stdin `-`, batch `--report-json -`, repeated identical password flags, and non-regular FIFO/device inputs; added `sync_all()` + handle-close-before-rename on Windows and POSIX `hard_link` atomic no-clobber fallback.
  - Fixed false `input.extension_mismatch` and format misreporting on encrypted `.docx` across single, batch, and `--analyze` routes.
  - Switched XML text scanning, glyph pre-flight, metadata patching, and `--analyze` stats to `quick-xml` text nodes (with entity decoding, balanced nested `<w:r>`, mixed-script run splitting, `w:eastAsiaTheme` stripping, self-closing `<w:styles/>` & localized default style support, and `core.xml` preservation).
  - Added multi-font in-memory registration (`register_fallback_font_bytes`) and single-file `DOCXIDE_FONTS` + `env::split_paths` support in `patches/docxide-pdf`.
- **Compliance, CI & Release Packaging**:
  - Added Apache-2.0 §4(b) modification notices across modified `patches/docxide-pdf` files and bundled `THIRD_PARTY_LICENSES/` (Apache-2.0, OFL-1.1, NOTICE) in `scripts/release.sh` and `scripts/release.ps1`; fixed macOS BSD compatibility in `release.sh`, hardened `release.ps1`, added `.gitattributes`, and expanded CI with `--locked`, `--no-default-features`, `--release`, and `permissions: contents: read`.

## [1.1.0] - 2026-11-26

### Added
- **Agile Encryption & Integrity Verification**:
  - Structured streaming XML parser (`quick-xml`) for `<keyData>`, `<dataIntegrity>`, and `<encryptedKey>` supporting arbitrary formatting, namespaces, and strict rejection of unsupported ciphers/modes.
  - Full MS-OFFCRYPTO `dataIntegrity` HMAC-SHA1/SHA256/SHA512 verification in constant time, strict payload length checks, and `ZeroizeBuffer` RAII wiping for derived keys and password buffers.
  - Zero-heap-allocation fixed stack buffers inside the KDF spin loop (`derive_password_hash`).
- **Secure Password Carriers**:
  - Added `--password-prompt`, `--password-file <path>`, `--password-stdin`, and `--password-env <VAR>` with mutual-exclusion validation (exit code `2`) and `Debug` redaction on `CliArgs` and `ConversionOptions`.
- **Unified `FontResolver` & Cascading Fallback**:
  - Unified font glyph coverage and fallback decisions across `--analyze`, DOCX XML adaptation, and backend rendering, with `Cow<'static, [u8]>` zero-copy embedded font borrowing and multi-directory `DOCXIDE_FONTS` propagation.
- **Versioned `--resume` Fingerprinting**:
  - Replaced mtime-only checks with SHA-256 canonical conversion fingerprints (input hash, engine version, format, font policy, pages, metadata, strict flag, salted password hash) plus `%PDF-` / `%%EOF` output integrity validation.
  - Encrypted inputs never bypass password authentication under `--resume`; single-file skips emit `"conversion_status": "skipped"` JSON reports.

### Changed
- **Single-Pass DOCX Processing**: Merged CJK font adaptation and `docProps/core.xml` metadata injection into a single ZIP pass using `raw_copy_file` for unmodified entries.
- **DOC Analysis Parity**: `analyze_doc_package` now bridges via `rwml` to produce accurate structural statistics and `layout.approximate` diagnostics.
- **Batch Concurrency & Filesystem Safety**:
  - Capped `MAX_BATCH_WORKERS` to `16` to bound peak memory across concurrent 128 MiB tasks.
  - Unified `TaskExecutor::read_bounded_file` across single-file, batch, and `--analyze` routes; eliminated triple-read in batch `--resume` and double-decrypt in single-file mode.
  - Dynamic directory case-sensitivity probing (`is_dir_case_insensitive`), `OsStr`/`OsString` preservation for non-UTF-8 filenames, and empty-directory `--report-json` commit.
  - Hardened DOCX media dimension fallback read with `MAX_DOCX_MEDIA_BYTES`.

### Security & CI
- Added GitHub Actions CI (`ubuntu-latest`, `windows-latest`, `macos-latest`) running `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets`, and `cargo audit` (0 blocked vulnerabilities).

## [1.0.0] - 2026-11-21

### Added
- **Core Conversion Engine**:
  - Direct in-memory conversion of OOXML `.docx` documents to PDF (Route C).
  - Word 97–2003 binary `.doc` conversion via CFB parsing and internal DOCX bridge (Route B).
  - Pure-memory public API (`wordf::convert`) with zero filesystem side effects and zero background thread leaks.
- **CJK & Multilingual Typography**:
  - Embedded legally redistributable, SIL OFL-1.1 licensed default CJK TrueType font (`LXGW WenKai Lite` v1.530).
  - Pre-flight Unicode CMap (Format 4 and 12) coverage verification with fail-fast diagnostics on unsupported glyphs.
  - Three-tier offline font resolution: CLI `--font-path` > environment variable `DOCXIDE_FONTS` > built-in CJK font.
  - Full document styles inheritance: `<w:docDefaults>` and Normal style font adaptation with East Asian and Western font bifurcation.
- **Robustness & Two-Phase Filesystem Transactions**:
  - Unpredictable exclusive temporary files (`.wordf_tmp_*`) with restrictive file permissions.
  - Race-safe atomic commit via `MoveFileExW` on Windows and `renameat2(RENAME_NOREPLACE)` on POSIX.
  - Transient conflict retry with exponential backoff on Windows.
  - Strict input/output entity collision prevention.
- **CLI Productivity & Concurrency**:
  - Quiet mode (`-q, --quiet`) to suppress diagnostic warnings on stderr.
  - Verbose mode (`-v, --verbose`) for phase timings, memory statistics, and font policy inspection.
  - Directory batch conversion (`wordf <input_dir> -o <output_dir>`) with zero external concurrency dependencies using scoped `std::thread::scope`.
  - Configurable worker count (`-j, --jobs <N>`) with size-descending job scheduling to eliminate long-tail stalls.
  - Automated filtering of Microsoft Office temporary and lock files (`~$*`).
  - Machine-readable JSON execution reporting (`--report-json`) complying with Schema v1.0.
- **Footprint & Packaging**:
  - Automated multi-target release packager for Windows PowerShell and POSIX Bash.
  - Ultra-compact binary footprint: Full release (~12.8 MB) and Lite release (~4.9 MB binary / 2.29 MB ZIP).
