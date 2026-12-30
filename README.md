# WorDF

WorDF is an independent, offline-first DOC / DOCX to PDF converter written in Rust.

## License

WorDF is licensed under the GNU General Public License v3.0 or later (GPL-3.0-or-later). See [LICENSE](LICENSE) for the full text.

---

## Architecture & Core Conversion Routes

WorDF performs conversion without depending on LibreOffice, Microsoft Office, or external cloud services:
- **Binary DOC (Word 97–2003)**: Parsed via `rwml` 0.1.5, bridged into OOXML DOCX, and rendered to PDF via `docxide-pdf` (Route B, preview-grade layout).
- **OOXML DOCX**: Rendered directly to PDF via vendor-patched `docxide-pdf` 0.19.0 (Route C).

---

## Rust Core Library Public API

The core library provides a pure-memory byte-level API: input bytes are read and output bytes are produced entirely in memory, it does not spawn background processes, and it produces no standard I/O side effects. Font resolution may read system font directories and maintain an on-disk font cache (see Font Architecture below).

```rust
use wordf::{convert, ConversionOptions, InputFormat, ConversionErrorKind};

let input_docx_bytes: &[u8] = ...;
let options = ConversionOptions {
    format: InputFormat::Auto,
    fallback_font_name: Some("SimSun".to_string()),
    ..Default::default()
};

match convert(input_docx_bytes, &options) {
    Ok(output) => {
        println!("Generated PDF bytes: {}", output.pdf.len());
        println!("Real positive page count: {}", output.page_count);
        for warning in output.warnings {
            eprintln!("Warning [{}]: {}", warning.code, warning.message);
        }
    }
    Err(e) => {
        eprintln!("Conversion error [{}]: {}", e.kind, e.message);
    }
}
```

### Migrating from 1.1

WorDF 2.0 removes `wordf::compat::convert_route_a_doc_rwml` and `wordf::compat::convert_route_a_doc_rwml_with_fonts`. Use the DOC-to-DOCX bridge through `wordf::convert` for Word 97–2003 documents. The result exposes the PDF in `output.pdf` and structured diagnostics in `output.warnings`.

```rust
use wordf::{convert, ConversionError, ConversionOptions, ConversionOutput, InputFormat};

fn convert_doc(bytes: &[u8]) -> Result<ConversionOutput, ConversionError> {
    let options = ConversionOptions {
        format: InputFormat::Doc,
        ..Default::default()
    };
    convert(bytes, &options)
}
```

To carry over explicit font settings, use `ConversionOptions::available_font_names`, `fallback_font_name`, or `fallback_font_bytes` as appropriate. The `wordf::compat::convert_route_b_doc_bridge*` functions also return the PDF and string warnings as a tuple.

Update exhaustive matches on `ConversionErrorKind` to handle `UnsupportedVersion`. It identifies documents older than Word 97. Save those documents as DOCX in a compatible editor before conversion.

### Typed Error Classifications (`ConversionErrorKind`)
- `UnsupportedFormat`: Non-Word inputs (RTF, HTML, plain text, spreadsheets).
- `UnsupportedVersion`: Files saved by Word versions older than Word 97 (e.g. Word 6/95).
- `Encrypted`: Password-protected or encrypted documents.
- `CorruptInput`: Damaged ZIP/CFB containers or invalid FIB blocks.
- `ResourceLimit`: Defensible resource limits exceeded (size, entries, decompression ratio, image resolution).
- `MissingFont`: No available font has a required CJK glyph (fail-fast diagnostic).
- `UnsupportedCapability`: Requested capability is not supported.
- `PageOutOfRange`: Requested page selection is empty, invalid, duplicated, or out of range.
- `BackendFailure`: Low-level rendering failure or 0-page PDF output.
- `Internal`: Unrecoverable internal error.

---

## Command Line Interface (CLI)

### Usage

```bash
# Single document conversion
wordf <input.docx> -o <output.pdf> [OPTIONS]

# Parallel batch directory conversion (auto-detected when input is a directory)
wordf <input_dir> -o <output_dir> [-j 4] [OPTIONS]

wordf --help
wordf --version
```

### Options
- `-o, --output <path>`: Required output PDF file path, or output directory when input is a directory. `-` streams the PDF to stdout (single-file mode only; rejected for directory batch input and for JSON reports). Input `-` reads a single document from stdin (incompatible with `--password-stdin`).
- `--format <auto|doc|docx>`: Explicit format declaration (default: `auto`).
- `--overwrite`: Allow replacing existing regular destination files. Default is race-safe no-clobber.
- `--strict`: Fail with a non-zero exit code if any diagnostic warning is present (no PDF is delivered).
- `--analyze`: Inspect document compatibility without generating a PDF (no `-o` required). Font coverage warnings describe preflight results. Conversion can use other renderer fonts for glyphs missing from the configured fallback, and fails if required glyphs remain unavailable.
- `--pages <RANGE>`: Export only the specified pages (e.g. `1-3`, `2`, `1-3,5,8-10`).
- `--password <string>`: Decryption password for password-protected documents.
- `--password-prompt`: Read decryption password interactively from terminal without echoing.
- `--password-file <path>`: Read decryption password from a file.
- `--password-stdin`: Read decryption password from standard input.
- `--password-env <VAR>`: Read decryption password from the specified environment variable.
- `--title|--author|--subject|--keywords <string>`: Inject PDF metadata overrides.
- `--resume`: Skip conversion only when the target PDF passes integrity checks and matches the versioned conversion fingerprint (input hash, options, fonts, metadata, strict mode, engine version).
- `-r, --recursive`: Recursively scan subdirectories in batch directory conversion.
- `--report-json <path>`: Optional path to write a machine-readable JSON execution report (`-` rejected).
- `--font-path <path>`: Optional local font file or directory for offline font injection (repeatable or comma-separated).
- `-j, --jobs <N>`: Worker thread count for batch directory conversion (default: logical CPU count, capped at `16`, zero external dependencies).
- `--max-memory <MiB>`: Optional batch scheduling budget in MiB. WorDF estimates DOCX memory from package size, uncompressed parts, and image dimensions. The estimate includes PNG decoding and resize buffers when it can read display sizes. A document that exceeds the budget or cannot be estimated, such as a legacy DOC or encrypted DOCX, runs alone. Actual process memory can exceed the estimate.
- `-q, --quiet`: Suppress all diagnostic warnings on stderr.
- `-v, --verbose`: Print detailed phase timings, font policy, and progress diagnostics to stderr.
- `-h, --help`: Display help and exit (written to `stdout`).
- `-V, --version`: Display version information and exit (written to `stdout`).

For batch conversions, verbose timings show wall time for planning and budget estimation, budget wait time per worker, task start and end times, and input preparation, core preflight, conversion backend, and output time for each successful document. Worker and document timings can overlap. Use `worker_wall_ms` for the wall time spent executing the batch plan.

### Standard Streams Contract
- During normal file conversion, **`stdout` remains completely empty (0 bytes written)**.
- All diagnostics, errors, and warning logs are written strictly to **`stderr`**.

Press Ctrl+C to stop a batch from starting more documents. Active conversions finish their output transactions before WorDF exits. A requested JSON report includes unstarted files with `status: "cancelled"` and a `cancelled` summary count. Run the same batch with `--resume` to reuse valid completed PDFs.

### Stable Exit Codes
| Exit Code | Meaning | Destination PDF State |
|:---:|---|:---:|
| **0** | Conversion and all requested outputs committed successfully | Committed |
| **1** | Batch directory conversion finished with at least one failed document (per-file results are in the batch summary / JSON report) | Mixed (per-file) |
| **2** | CLI argument errors, alias conflicts, `-` used for a JSON report or for batch-mode output, deprecated P0 syntax | Not committed |
| **3** | Unsupported format, explicit format mismatch, encrypted file, missing font glyph, `--strict` warning rejection, `PageOutOfRange` / `UnsupportedCapability` | Not committed |
| **4** | File I/O, parent directory missing, existing file without `--overwrite`, symlink target | Not committed |
| **5** | Corrupt or invalid Word container / stream | Not committed |
| **6** | Defensible resource budget exceeded (size, entries, ratio, pixels) | Not committed |
| **7** | Batch cancelled by the user | Completed PDFs are preserved |
| **8** | Internal backend failure, zero-page PDF output | Not committed |
| **9** | PDF(s) committed successfully, but the requested JSON report commit failed (single-file and batch routes) | **Committed** |

---

## Path Isolation & Two-Phase Output Transactions

WorDF enforces filesystem boundaries to prevent accidental data loss:
1. **Physical Entity Isolation**: Input file, output PDF, and JSON report must be distinct file entities. Hard links, symlinks, and aliases pointing to the same file entity are rejected before conversion.
2. **Non-existent Target Collision**: Distinct non-existent output paths resolving to the same parent directory and filename are rejected with exit code 2.
3. **Symlink Rejection**: Destination PDF and report paths must not be symlinks; symlinks are rejected with exit code 4.
4. **Parent Directory Existence**: Single-file mode requires output parent directories to exist and never creates them implicitly. Batch mode creates the output directory (and recursive subdirectories) when it is absent.
5. **Two-Phase Commit**:
   - *Phase 1*: Outputs are staged into unpredictable, exclusive temporary files (`.wordf_tmp_*`) in the target's parent directory with `0600` permissions (or Windows secure exclusive handles).
   - *Phase 2 (Atomic Commit)*:
     - PDF is committed first. Without `--overwrite`, atomic non-clobber commit ensures no existing file is clobbered (using `renameat2(..., RENAME_NOREPLACE)` on Linux and `MoveFileExW` on Windows).
     - JSON report is committed second. If report commit fails, **the successfully committed PDF is preserved**, and WorDF exits with exit code 9 (`output.report_commit_failed`).

---

## Defensible Resource Limits & Defenses

WorDF enforces defensive bounds against denial-of-service and malicious inputs:
- **Maximum Input Size**: 128 MiB (`134,217,728` bytes).
- **DOCX ZIP Entries**: Maximum 1,000 entries.
- **DOCX Cumulative Decompression**: Maximum 64 MiB (`67,108,864` bytes).
- **DOCX Main Document XML**: Maximum 16 MiB (`16,777,216` bytes).
- **DOCX Auxiliary XML / Relations**: Maximum 8 MiB per part.
- **DOCX Media Items**: Maximum 20 MiB per item.
- **Compression Ratio**: Capped at 100 : 1 for parts expanding beyond 1 MiB (ZIP bomb defense).
- **Image Resolution**: Maximum 8,192 px per side, maximum 67,108,864 total pixels (64 Mpx).
- **DOC CFB Streams**: Maximum 1,000 streams.
- **DOC WordDocument Stream**: Maximum 64 MiB.
- **CLI Custom Font Discovery**: Up to 64 MiB per font and 256 MiB across configured font files.

---

## Font Architecture & Fallback Disclosure

### Distributable Offline Embedded CJK Font Scheme
WorDF embeds a legally redistributable, offline-first default CJK TrueType font:
- **Font Name**: LXGW WenKai Lite (霞鹜文楷 轻便版) Regular
- **Version**: v1.530 (Release 2026-10-18)
- **Source**: [lxgw/LxgwWenKai-Lite](https://github.com/lxgw/LxgwWenKai-Lite/releases/tag/v1.530)
- **SHA256**: `f799a538a3355877e597a0ae04050e897932c9ae7689eb9227c2953c5dd549ea`
- **License**: SIL Open Font License 1.1 (OFL-1.1). See [assets/fonts/OFL.txt](assets/fonts/OFL.txt) and [assets/fonts/NOTICE.txt](assets/fonts/NOTICE.txt).
- **Redistribution**: Freely redistributable, commercially usable, and bundled directly within the binary. No user font installation, system font configuration, or network access is required.

### Resolution & Fallback Priority
When converting documents with East Asian / CJK text, font resolution follows a strict three-tier hierarchy:
1. **Explicit Parameter (Highest Priority)**:
   - CLI: `--font-path <path>` (file or directory).
   - Core API: `ConversionOptions::fallback_font_name` and `fallback_font_bytes`.
   - Explicit CLI font paths take precedence over `DOCXIDE_FONTS`. The API can infer a custom font's family name from its bytes.
2. **Environment Variable**:
   - `DOCXIDE_FONTS`: Process-level path pointing to directories or font files.
   - Used when no explicit CLI `--font-path` is provided.
3. **Embedded Default Font (Fallback)**:
   - Built-in `LXGW WenKai Lite` in memory.
   - Full builds use this fallback when no usable custom fallback is discovered, including when `DOCXIDE_FONTS` is set but supplies no usable fallback. Lite builds omit it.

The renderer shares registered custom fonts within a process. If distinct fonts register the same family alias, the first registered font keeps that alias. Use distinct aliases or separate processes when conversions require different fonts with the same family name.

### Character Coverage & Fail-Fast Guarantee
- **Covered Range**: China National Standard GB 2312-80 (6,763 simplified Chinese characters), General Standard Chinese Characters List (通用规范汉字表 8,105 characters), ASCII, standard punctuation, and Latin symbols.
- **Fail-Fast Diagnostic**: WorDF pre-flights every text run against the font's Unicode CMap (Format 4 and Format 12). Characters the active font lacks are drawn with another installed font and reported as a `font.glyph_fallback` warning. If no available font has a character, WorDF halts before layout with a typed `MissingFont` error (CLI exit code 3) listing the missing characters, ensuring no characters are silently dropped.

---

## Cargo Feature Flags & Binary Footprint

WorDF is engineered for ultra-lightweight deployments:

| Cargo Feature Flag | Default | Release Size | Description |
|---|:---:|:---:|---|
| `embedded-cjk-font` | **Yes** | **~10.7–12.8 MB** | Bundles Zstandard (level 22) compressed CJK font in binary with lazy runtime decompression. Zero external setup needed. |
| `--no-default-features` | No | **~4.9 MB** | Skips font bundling and its Zstandard build dependency. Use this build with system fonts or for non-CJK workloads. |

---

## Release Packaging & Automation

WorDF provides zero-external-dependency automated packaging scripts for cross-platform releases:

- **Windows PowerShell**:
  ```powershell
  # Package both full and lite zip distributions with SHA256 checksums
  powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Flavor all
  ```
- **POSIX Bash (Linux / macOS)**:
  ```bash
  ./scripts/release.sh all
  ```

Distribution artifacts, bundled documentation, and cryptographic `SHA256SUMS.txt` are placed in the `dist/` directory.

Run the [Release packages](https://github.com/vusiif/WorDF/actions/workflows/release-packages.yml) workflow on GitHub to build and verify both flavors on hosted Windows, Linux, and macOS runners. The workflow publishes downloadable Actions artifacts for each platform.

