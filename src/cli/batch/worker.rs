//! Worker execution logic for individual batch conversion tasks.
//! License: GPL-3.0-or-later

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::BatchConfig;
use wordf::report::BatchItemReport;
use wordf::transaction::{
    is_same_file, validate_output_target, TaskError, TaskExecutor, TaskFileConfig,
};

/// Build a failed batch item and surface the reason on stderr.
fn failed_item(in_path: &Path, out_pdf: &Path, msg: String) -> BatchTaskResult {
    eprintln!("Error: {}", msg);
    BatchTaskResult::Failed {
        item: BatchItemReport {
            input_path: in_path.to_string_lossy().to_string(),
            output_path: out_pdf.to_string_lossy().to_string(),
            status: "failed".to_string(),
            page_count: 0,
            elapsed_ms: 0.0,
            error: Some(msg),
        },
    }
}

pub enum BatchTaskResult {
    Succeeded {
        item: BatchItemReport,
        total_ms: f64,
        pages: u32,
        out_pdf: PathBuf,
    },
    Skipped {
        item: BatchItemReport,
    },
    Failed {
        item: BatchItemReport,
    },
}

pub fn execute_batch_item(
    in_path: &Path,
    out_pdf: PathBuf,
    config: &BatchConfig,
) -> BatchTaskResult {
    let started = config.verbose.then(Instant::now);
    if let Some(parent) = out_pdf.parent() {
        if !parent.exists() {
            let _ = fs::create_dir_all(parent);
        }
    }

    // Destination safety aligned with single-file mode: reject symlink and
    // directory destinations as well as output/input entity aliases before any
    // conversion work happens.
    if let Err(msg) = validate_output_target(&out_pdf, true, "PDF output") {
        return failed_item(in_path, &out_pdf, msg);
    }
    if is_same_file(&out_pdf, in_path) {
        return failed_item(
            in_path,
            &out_pdf,
            format!(
                "Output PDF {:?} points to the same file entity as input {:?}",
                out_pdf, in_path
            ),
        );
    }

    let sidecar = crate::cli::resume::sidecar_path(&out_pdf);
    if let Ok(m) = fs::symlink_metadata(&sidecar) {
        if m.is_symlink() {
            return failed_item(
                in_path,
                &out_pdf,
                format!("Refusing to use symlink {:?} for resume sidecar.", sidecar),
            );
        }
        if m.is_dir() {
            return failed_item(
                in_path,
                &out_pdf,
                format!(
                    "Resume sidecar path {:?} is an existing directory, not a file.",
                    sidecar
                ),
            );
        }
    }

    if !config.resume && !config.overwrite && out_pdf.exists() {
        return BatchTaskResult::Skipped {
            item: BatchItemReport {
                input_path: in_path.to_string_lossy().to_string(),
                output_path: out_pdf.to_string_lossy().to_string(),
                status: "skipped".to_string(),
                page_count: 0,
                elapsed_ms: 0.0,
                error: None,
            },
        };
    }

    let managed_pdf = out_pdf.exists() && crate::cli::resume::is_wor_df_managed_pdf(&out_pdf);
    if config.resume && !config.overwrite && out_pdf.exists() && !managed_pdf {
        return failed_item(
            in_path,
            &out_pdf,
            format!(
                "Destination file {:?} already exists without a WorDF fingerprint sidecar and --overwrite was not specified.",
                out_pdf
            ),
        );
    }

    let in_bytes = match TaskExecutor::read_bounded_file(in_path) {
        Ok(b) => b,
        Err(err) => {
            return failed_item(in_path, &out_pdf, err.to_string());
        }
    };

    // Decrypt once upfront and reuse the post-decryption bytes for both resume checking
    // and conversion (eliminating redundant decryption and false extension_mismatch).
    let decrypted_holder =
        match wordf::crypto::decrypt_office_document(&in_bytes, config.options.password.as_deref())
        {
            Ok(holder) => holder,
            Err(err) => {
                return failed_item(in_path, &out_pdf, format!("Conversion error: {}", err));
            }
        };
    let effective_bytes = decrypted_holder.as_deref().unwrap_or(&in_bytes);
    let input_ext = crate::cli::resume::normalized_input_ext(in_path);

    if config.resume
        && out_pdf.exists()
        && crate::cli::resume::check_resume_match(
            effective_bytes,
            input_ext.as_deref(),
            &out_pdf,
            &config.options,
            config.strict,
        )
    {
        return BatchTaskResult::Skipped {
            item: BatchItemReport {
                input_path: in_path.to_string_lossy().to_string(),
                output_path: out_pdf.to_string_lossy().to_string(),
                status: "skipped".to_string(),
                page_count: 0,
                elapsed_ms: 0.0,
                error: None,
            },
        };
    }

    let allow_pdf_overwrite = config.overwrite || (config.resume && managed_pdf);
    let task_cfg = TaskFileConfig {
        input_path: in_path,
        output_pdf_path: &out_pdf,
        options: &config.options,
        strict: config.strict,
        overwrite: allow_pdf_overwrite,
    };

    let input_ms = started.map(|time| time.elapsed().as_secs_f64() * 1000.0);
    let outcome = if config.verbose {
        TaskExecutor::execute_effective_bytes_to_file_with_preflight_timing(
            effective_bytes,
            &task_cfg,
        )
    } else {
        TaskExecutor::execute_effective_bytes_to_file(effective_bytes, &task_cfg)
            .map(|result| (result, 0.0))
    };

    match outcome {
        Ok((res, core_preflight_ms)) => {
            let fp = crate::cli::resume::compute_conversion_fingerprint(
                effective_bytes,
                input_ext.as_deref(),
                &config.options,
                config.strict,
            );
            let _ = crate::cli::resume::write_resume_fingerprint(&out_pdf, &fp, &res.output.pdf);
            if let Some((started, input_ms)) = started.zip(input_ms) {
                let backend_ms = res.conversion_ms - core_preflight_ms;
                let output_ms =
                    started.elapsed().as_secs_f64() * 1000.0 - input_ms - res.conversion_ms;
                eprintln!("[verbose] Batch document timings {in_path:?} input_ms={input_ms:.3} core_preflight_ms={core_preflight_ms:.3} backend_ms={backend_ms:.3} output_ms={output_ms:.3}");
            }
            BatchTaskResult::Succeeded {
                item: BatchItemReport {
                    input_path: in_path.to_string_lossy().to_string(),
                    output_path: out_pdf.to_string_lossy().to_string(),
                    status: "succeeded".to_string(),
                    page_count: res.output.page_count,
                    elapsed_ms: res.total_ms,
                    error: None,
                },
                total_ms: res.total_ms,
                pages: res.output.page_count,
                out_pdf,
            }
        }
        Err(err) => {
            eprintln!("Error converting {:?}: {}", in_path, err);
            let status = match err {
                TaskError::StrictRejected(_) => "failed_strict".to_string(),
                _ => "failed".to_string(),
            };
            BatchTaskResult::Failed {
                item: BatchItemReport {
                    input_path: in_path.to_string_lossy().to_string(),
                    output_path: out_pdf.to_string_lossy().to_string(),
                    status,
                    page_count: 0,
                    elapsed_ms: 0.0,
                    error: Some(err.to_string()),
                },
            }
        }
    }
}
