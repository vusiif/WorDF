//! Single-file conversion orchestrator with atomic transactions and reporting.
//! License: GPL-3.0-or-later

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use wordf::format::MAX_INPUT_BYTES;
use wordf::transaction::{
    commit_two_phase_split, create_exclusive_temp_file, TaskExecutor, ValidatedTargets,
};
use wordf::{convert, ConversionOptions};

use crate::cli::args::map_conversion_error_to_exit_code;
use crate::cli::discovery::DiscoveredFonts;

mod report;
use self::report::{build_report_json, write_report_file, ReportMeta};

pub struct SingleConfig<'a> {
    pub validated: &'a ValidatedTargets,
    pub options: &'a ConversionOptions,
    pub discovered_fonts: &'a DiscoveredFonts,
    pub font_policy: &'static str,
    pub strict: bool,
    pub resume: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub t_start: Instant,
}

pub fn run_single_conversion(config: &SingleConfig<'_>) -> i32 {
    let input_bytes = match read_input_bytes(&config.validated.input_canonical) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };

    // Validate encryption and password fail-fast before attempting resume or conversion
    let decrypted_holder = match wordf::crypto::decrypt_office_document(
        &input_bytes,
        config.options.password.as_deref(),
    ) {
        Ok(holder) => holder,
        Err(e) => {
            eprintln!("Error during conversion: {}", e);
            return map_conversion_error_to_exit_code(&e.kind);
        }
    };
    let effective_bytes = decrypted_holder.as_deref().unwrap_or(&input_bytes);
    let input_ext = crate::cli::resume::normalized_input_ext(&config.validated.input_canonical);

    let is_streaming = config.validated.input_canonical.as_os_str() == "-"
        || config.validated.output_pdf_path.as_os_str() == "-";

    if config.resume
        && !is_streaming
        && config.validated.output_pdf_path.exists()
        && crate::cli::resume::check_resume_match(
            effective_bytes,
            input_ext.as_deref(),
            &config.validated.output_pdf_path,
            config.options,
            config.strict,
        )
    {
        if let Some(ref rep_path) = config.validated.report_json_path {
            let meta = ReportMeta {
                effective_bytes,
                raw_input_len: input_bytes.len(),
                warnings: &[],
                pdf_bytes_len: fs::metadata(&config.validated.output_pdf_path)
                    .map(|m| m.len() as usize)
                    .unwrap_or(0),
                page_count: 0,
                conversion_status: "skipped",
                delivery_status: "skipped",
                conv_ms: 0.0,
            };
            if let Err(e) = write_report_file(rep_path, config, &meta) {
                eprintln!("Error writing JSON report {:?}: {}", rep_path, e);
                return 4;
            }
        }
        if !config.quiet {
            eprintln!(
                "WorDF: Output {:?} is up-to-date with input {:?}. Skipping conversion (--resume).",
                config.validated.output_pdf_path, config.validated.input_canonical
            );
        }
        return 0;
    }

    if config.verbose {
        eprintln!(
            "[verbose] Reading input file: {:?} ({} bytes)",
            config.validated.input_canonical,
            input_bytes.len()
        );
        eprintln!(
            "[verbose] Font discovery policy: {}, fallback: {:?}, available font families: {}",
            config.font_policy,
            config.options.fallback_font_name,
            config.options.available_font_names.len()
        );
    }

    let t_conv = Instant::now();
    let mut output = match convert(effective_bytes, config.options) {
        Ok(out) => out,
        Err(e) => {
            eprintln!("Error during conversion: {}", e);
            return map_conversion_error_to_exit_code(&e.kind);
        }
    };
    let conv_ms = t_conv.elapsed().as_secs_f64() * 1000.0;

    if config.verbose {
        eprintln!(
            "[verbose] Converted document in {:.2}ms ({} pages, {} bytes PDF)",
            conv_ms,
            output.page_count,
            output.pdf.len()
        );
    }

    TaskExecutor::append_extension_diagnostics(
        &config.validated.input_canonical,
        effective_bytes,
        &mut output.warnings,
    );

    if !config.quiet && !output.warnings.is_empty() {
        eprintln!(
            "Diagnostics & warnings encountered ({}):",
            output.warnings.len()
        );
        for w in &output.warnings {
            eprintln!("  [{}] {}", w.code, w.message);
        }
    }

    let status = if output.warnings.is_empty() {
        "success"
    } else {
        "success_with_warnings"
    };

    // Strict quality gate: abort delivery if any warning occurs
    if config.strict && !output.warnings.is_empty() {
        eprintln!(
            "Strict mode failure: {} warning(s) encountered. PDF delivery aborted.",
            output.warnings.len()
        );
        if let Some(ref rep_path) = config.validated.report_json_path {
            let meta = ReportMeta {
                effective_bytes,
                raw_input_len: input_bytes.len(),
                warnings: &output.warnings,
                pdf_bytes_len: 0,
                page_count: 0,
                conversion_status: "failure_strict",
                delivery_status: "aborted",
                conv_ms,
            };
            if let Err(e) = write_report_file(rep_path, config, &meta) {
                eprintln!("Error writing JSON report {:?}: {}", rep_path, e);
            }
        }
        return 3;
    }

    // Stream output route: stdout
    if config.validated.output_pdf_path.as_os_str() == "-" {
        let meta = ReportMeta {
            effective_bytes,
            raw_input_len: input_bytes.len(),
            warnings: &output.warnings,
            pdf_bytes_len: output.pdf.len(),
            page_count: output.page_count,
            conversion_status: status,
            delivery_status: "committed",
            conv_ms,
        };
        return deliver_stdout(config, &output.pdf, &meta);
    }

    // Two-phase commit: PDF temp + optional Report temp
    let mut pdf_guard = match create_exclusive_temp_file(&config.validated.output_pdf_path, "pdf") {
        Ok(g) => g,
        Err(code) => return code,
    };

    if let Err(e) = pdf_guard.write_all_and_sync(&output.pdf) {
        eprintln!(
            "Error writing temporary PDF file {:?}: {}",
            pdf_guard.path, e
        );
        pdf_guard.cleanup();
        return 4;
    }

    let mut report_guard = if let Some(rep_path) = &config.validated.report_json_path {
        let mut r_guard = match create_exclusive_temp_file(rep_path, "rep") {
            Ok(guard) => guard,
            Err(code) => {
                pdf_guard.cleanup();
                return code;
            }
        };
        let meta = ReportMeta {
            effective_bytes,
            raw_input_len: input_bytes.len(),
            warnings: &output.warnings,
            pdf_bytes_len: output.pdf.len(),
            page_count: output.page_count,
            conversion_status: status,
            delivery_status: "committed",
            conv_ms,
        };
        let json = build_report_json(config, &meta);
        if let Err(e) = r_guard.write_all_and_sync(json.as_bytes()) {
            eprintln!(
                "Error writing temporary JSON report file {:?}: {}",
                r_guard.path, e
            );
            pdf_guard.cleanup();
            r_guard.cleanup();
            return 4;
        }
        Some(r_guard)
    } else {
        None
    };

    if let Err(code) = commit_two_phase_split(
        &mut pdf_guard,
        &config.validated.output_pdf_path,
        report_guard.as_mut(),
        config.validated.report_json_path.as_deref(),
        config.validated.overwrite,
        config.validated.report_overwrite,
    ) {
        return code;
    }

    let fp = crate::cli::resume::compute_conversion_fingerprint(
        effective_bytes,
        input_ext.as_deref(),
        config.options,
        config.strict,
    );
    let _ = crate::cli::resume::write_resume_fingerprint(
        &config.validated.output_pdf_path,
        &fp,
        &output.pdf,
    );
    report_committed(config);
    0
}

fn report_committed(config: &SingleConfig<'_>) {
    if config.verbose {
        eprintln!(
            "[verbose] Committed PDF to {:?} (total elapsed: {:.2}ms)",
            config.validated.output_pdf_path,
            config.t_start.elapsed().as_secs_f64() * 1000.0
        );
    }
}

fn read_input_bytes(path: &Path) -> Result<Vec<u8>, i32> {
    if path.as_os_str() != "-" {
        return TaskExecutor::read_bounded_file(path).map_err(|err| {
            eprintln!("Error reading input file {:?}: {}", path, err);
            match err {
                wordf::transaction::TaskError::SizeLimitExceeded(_) => 6,
                _ => 4,
            }
        });
    }
    let mut buf = Vec::new();
    if std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .is_err()
    {
        eprintln!("Error reading input from stdin");
        return Err(4);
    }
    if buf.len() > MAX_INPUT_BYTES {
        eprintln!(
            "Error: Input size exceeds {} bytes (128 MiB)",
            MAX_INPUT_BYTES
        );
        return Err(6);
    }
    Ok(buf)
}

fn deliver_stdout(config: &SingleConfig<'_>, pdf_bytes: &[u8], meta: &ReportMeta<'_>) -> i32 {
    let mut stdout = std::io::stdout().lock();
    if let Err(e) = stdout.write_all(pdf_bytes).and_then(|_| stdout.flush()) {
        eprintln!("Error writing PDF output to stdout: {}", e);
        return 4;
    }
    if let Some(ref rep_path) = config.validated.report_json_path {
        if let Err(e) = write_report_file(rep_path, config, meta) {
            eprintln!(
                "output.report_commit_failed: Failed to write JSON report {:?}: {}. PDF was already delivered to stdout.",
                rep_path, e
            );
            return 9;
        }
    }
    report_committed(config);
    0
}
