//! WorDF batch directory conversion engine with scoped std concurrency.
//! Processes DOC/DOCX files in parallel using std::thread::scope with zero external dependencies.
//! License: GPL-3.0-or-later

mod image_memory;
pub mod paths;
mod report;
mod schedule;
pub mod worker;

pub use paths::{create_and_validate_batch_plan, discover_word_documents_ext, MAX_BATCH_WORKERS};

#[cfg(test)]
pub use paths::compute_output_pdf_path;
use report::commit_batch_report;
use schedule::Schedule;
use worker::{execute_batch_item, BatchTaskResult};

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use wordf::report::BatchItemReport;
use wordf::transaction::validate_output_target;
use wordf::{ConversionOptions, PreparedConversion};

pub struct BatchConfig<'a> {
    pub input_dir: PathBuf,
    pub output_dir: PathBuf,
    pub report_json: Option<PathBuf>,
    pub options: &'a ConversionOptions,
    pub overwrite: bool,
    pub recursive: bool,
    pub strict: bool,
    pub resume: bool,
    pub jobs: Option<usize>,
    pub memory_budget: Option<u64>,
    pub quiet: bool,
    pub verbose: bool,
}

#[allow(dead_code)]
#[derive(Default, Debug, Clone, PartialEq)]
pub struct BatchSummary {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub skipped: usize,
    pub elapsed_ms: f64,
}

/// Executes parallel batch conversion of all documents in the input directory.
pub fn run_batch_conversion(
    config: &BatchConfig,
    interrupted: &AtomicBool,
) -> Result<BatchSummary, i32> {
    let t_start = Instant::now();

    if !config.output_dir.exists() {
        if let Err(e) = fs::create_dir_all(&config.output_dir) {
            eprintln!(
                "Error: Failed to create output directory {:?}: {}",
                config.output_dir, e
            );
            return Err(2);
        }
    } else if !config.output_dir.is_dir() {
        eprintln!(
            "Error: Target output path {:?} exists but is not a directory.",
            config.output_dir
        );
        return Err(2);
    }

    // Fail fast on an invalid JSON report target before any conversion work.
    let mut allow_rep_overwrite = config.overwrite;
    if let Some(rep_path) = &config.report_json {
        if rep_path.as_os_str() == "-" {
            eprintln!("Error: stdout report '-' is not supported by WorDF contract.");
            return Err(2);
        }
        allow_rep_overwrite = config.overwrite
            || (config.resume && crate::cli::resume::is_wor_df_managed_report(rep_path));
        if let Err(msg) = validate_output_target(rep_path, allow_rep_overwrite, "JSON report") {
            eprintln!("Error: {}", msg);
            return Err(4);
        }
    }

    let mut files = match discover_word_documents_ext(&config.input_dir, config.recursive) {
        Ok(f) => f,
        Err(e) => {
            eprintln!(
                "Error reading input directory {:?}: {}",
                config.input_dir, e
            );
            return Err(4);
        }
    };

    files.sort_by(|a, b| {
        let size_a = a.metadata().map(|m| m.len()).unwrap_or(0);
        let size_b = b.metadata().map(|m| m.len()).unwrap_or(0);
        size_b.cmp(&size_a).then_with(|| a.cmp(b))
    });

    let total = files.len();
    if total == 0 {
        if !config.quiet {
            eprintln!(
                "WorDF: No '.doc' or '.docx' files found in directory {:?}",
                config.input_dir
            );
        }
        let summary = BatchSummary {
            total: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            elapsed_ms: t_start.elapsed().as_secs_f64() * 1000.0,
        };
        if let Some(ref rep_path) = config.report_json {
            commit_batch_report(rep_path, allow_rep_overwrite, &summary, Vec::new())?;
        }
        if interrupted.load(Ordering::Relaxed) {
            return Err(7);
        }
        return Ok(summary);
    }

    let plan = create_and_validate_batch_plan(
        &config.input_dir,
        &config.output_dir,
        config.report_json.as_deref(),
        &files,
    )?;

    let worker_count = config.jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    });
    let worker_count = worker_count.max(1).min(total).min(MAX_BATCH_WORKERS);

    if config.verbose {
        eprintln!(
            "[verbose] Discovered {} documents in {:?}. Launching {} parallel worker(s).",
            total, config.input_dir, worker_count
        );
    }

    if let Some(budget) = config.memory_budget.filter(|_| config.verbose) {
        eprintln!(
            "[verbose] Batch scheduling memory budget: {} MiB.",
            budget / (1024 * 1024)
        );
    }
    let estimation_start = Instant::now();
    let plan_ms = estimation_start.duration_since(t_start).as_secs_f64() * 1000.0;
    let schedule = Schedule::new(&plan.items, config.memory_budget, interrupted);
    let workers_start = Instant::now();
    let budget_probe_ms = workers_start.duration_since(estimation_start).as_secs_f64() * 1000.0;
    let succeeded_count = AtomicUsize::new(0);
    let failed_count = AtomicUsize::new(0);
    let skipped_count = AtomicUsize::new(0);
    let items: Mutex<Vec<BatchItemReport>> = Mutex::new(Vec::with_capacity(total));
    let plan_items = &plan.items;
    let conversion = PreparedConversion::new(config.options);

    std::thread::scope(|s| {
        let schedule = &schedule;
        let succeeded_count = &succeeded_count;
        let failed_count = &failed_count;
        let skipped_count = &skipped_count;
        let items = &items;
        let conversion = &conversion;
        for worker in 0..worker_count {
            s.spawn(move || {
                let mut budget_wait = Duration::ZERO;
                while let Some(slot) = schedule.next(config.verbose.then_some(&mut budget_wait)) {
                    let idx = slot.index;
                    let item_plan = &plan_items[idx];
                    let in_path = &item_plan.input_path;
                    let out_pdf = item_plan.output_pdf_path.clone();

                    let started = config.verbose.then(|| workers_start.elapsed());
                    let outcome = execute_batch_item(in_path, out_pdf, config, conversion);
                    if let Some(started) = started {
                        let start_ms = started.as_secs_f64() * 1000.0;
                        let end_ms = workers_start.elapsed().as_secs_f64() * 1000.0;
                        eprintln!("[verbose] Batch task interval index={} start_ms={start_ms:.3} end_ms={end_ms:.3}", idx + 1);
                    }

                    match outcome {
                        BatchTaskResult::Succeeded {
                            item,
                            total_ms,
                            pages,
                            out_pdf,
                        } => {
                            succeeded_count.fetch_add(1, Ordering::Relaxed);
                            items.lock().unwrap().push(item);
                            if config.verbose {
                                eprintln!(
                                    "[verbose] [{}/{}] Converted {:?} -> {:?} ({} pages, {:.2}ms)",
                                    idx + 1,
                                    total,
                                    in_path.file_name().unwrap_or_default(),
                                    out_pdf.file_name().unwrap_or_default(),
                                    pages,
                                    total_ms
                                );
                            }
                        }
                        BatchTaskResult::Skipped { item } => {
                            skipped_count.fetch_add(1, Ordering::Relaxed);
                            if config.verbose {
                                let reason = if config.resume {
                                    "target PDF is up-to-date"
                                } else {
                                    "output already exists"
                                };
                                eprintln!(
                                    "[verbose] [{}/{}] Skipped {:?} ({})",
                                    idx + 1,
                                    total,
                                    in_path.file_name().unwrap_or_default(),
                                    reason
                                );
                            }
                            items.lock().unwrap().push(item);
                        }
                        BatchTaskResult::Failed { item } => {
                            failed_count.fetch_add(1, Ordering::Relaxed);
                            items.lock().unwrap().push(item);
                        }
                    }
                }
                if config.verbose {
                    let elapsed_ms = budget_wait.as_secs_f64() * 1000.0;
                    eprintln!(
                        "[verbose] Batch budget wait worker={} wait_ms={elapsed_ms:.3}",
                        worker + 1
                    );
                }
            });
        }
    });

    if config.verbose {
        let worker_wall_ms = workers_start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[verbose] Batch phase timing plan_ms={plan_ms:.3} budget_probe_ms={budget_probe_ms:.3} worker_wall_ms={worker_wall_ms:.3}");
    }

    let succeeded = succeeded_count.load(Ordering::Relaxed);
    let failed = failed_count.load(Ordering::Relaxed);
    let skipped = skipped_count.load(Ordering::Relaxed);
    let completed = succeeded + failed + skipped;
    let cancelled = total - completed;
    let elapsed_ms = t_start.elapsed().as_secs_f64() * 1000.0;

    if !config.quiet {
        if cancelled > 0 {
            eprintln!("WorDF: Batch cancelled. Total: {total}, Succeeded: {succeeded}, Failed: {failed}, Skipped: {skipped}, Cancelled: {cancelled} (Elapsed: {elapsed_ms:.2}ms)");
        } else {
            eprintln!("WorDF: Batch conversion complete. Total: {total}, Succeeded: {succeeded}, Failed: {failed}, Skipped: {skipped} (Elapsed: {elapsed_ms:.2}ms)");
        }
    }

    let summary = BatchSummary {
        total,
        succeeded,
        failed,
        skipped,
        elapsed_ms,
    };

    if let Some(ref rep_path) = config.report_json {
        let mut collected_items = items.into_inner().unwrap();
        collected_items.extend(schedule.into_unclaimed().map(|index| {
            let item = &plan_items[index];
            BatchItemReport {
                input_path: item.input_path.to_string_lossy().into_owned(),
                output_path: item.output_pdf_path.to_string_lossy().into_owned(),
                status: "cancelled".to_owned(),
                page_count: 0,
                elapsed_ms: 0.0,
                error: None,
            }
        }));
        commit_batch_report(rep_path, allow_rep_overwrite, &summary, collected_items)?;
    }

    if cancelled > 0 || interrupted.load(Ordering::Relaxed) {
        Err(7)
    } else if failed > 0 {
        Err(1)
    } else {
        Ok(summary)
    }
}

#[cfg(test)]
mod tests;
