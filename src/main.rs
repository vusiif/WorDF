//! WorDF P1 CLI interface
//! License: GPL-3.0-or-later

mod cli;

use std::env;
use std::process;
use std::time::Instant;

use cli::{
    analyze_route::run_analyze_route, inspect_font_chain, parse_cli_args, run_batch_conversion,
    run_single_conversion, BatchConfig, SingleConfig,
};
use wordf::transaction::{validate_and_isolate_targets, TargetPaths};
use wordf::ConversionOptions;

struct CliOptions(ConversionOptions);

impl Drop for CliOptions {
    fn drop(&mut self) {
        if let Some(password) = &mut self.0.password {
            cli::password::clear_password(password);
        }
    }
}

fn main() {
    process::exit(run());
}

fn run() -> i32 {
    let t_start = Instant::now();

    let mut args = match parse_cli_args() {
        Ok(a) => a,
        Err(code) => return code,
    };

    let input_path = args.input_path.take().unwrap();
    let batch_mode = input_path.is_dir();
    if args.memory_budget.is_some() && (!batch_mode || args.analyze) {
        eprintln!("Error: --max-memory is only supported for batch directory conversion.");
        return 2;
    }
    if batch_mode && !args.analyze {
        if let Err(error) = cli::interrupt::install() {
            if !args.quiet {
                eprintln!("Warning: Could not install the batch cancellation handler: {error}");
            }
        }
    }

    // Font discovery & multi-tiered fallback chain
    let mut discovered_fonts = match inspect_font_chain(&args.font_paths) {
        Ok(df) => df,
        Err(code) => return code,
    };
    cli::discovery::record_configured_font_sources(discovered_fonts.sources_digest);
    // Only override DOCXIDE_FONTS when explicit --font-path flags were provided.
    // When DOCXIDE_FONTS is already set (including pointing to a single font file),
    // preserve it verbatim since docxide-pdf supports both files and directories.
    if !args.font_paths.is_empty() {
        if let Ok(joined) = env::join_paths(&args.font_paths) {
            env::set_var("DOCXIDE_FONTS", joined);
        }
    }

    let (fallback_name, fallback_bytes, font_policy) =
        if let Some(ref fb) = discovered_fonts.primary_cjk_fallback {
            let policy = if !args.font_paths.is_empty() {
                "explicit-font-path"
            } else {
                "env-docxide-fonts"
            };
            (
                Some(fb.clone()),
                discovered_fonts.primary_cjk_font_bytes.take(),
                policy,
            )
        } else if wordf::font::has_embedded_cjk_font() {
            (
                Some(wordf::EMBEDDED_CJK_FONT_NAME.to_string()),
                None,
                "system-offline",
            )
        } else {
            (None, None, "system-offline-no-embedded")
        };

    let mut available_names = discovered_fonts.family_names.clone();
    for name in wordf::embedded_cjk_font_names() {
        if !available_names.contains(&name) {
            available_names.push(name);
        }
    }

    let fallback_chain = std::mem::take(&mut discovered_fonts.fallback_chain);

    let options = CliOptions(ConversionOptions {
        format: args.format,
        fallback_font_name: fallback_name,
        fallback_font_bytes: fallback_bytes,
        available_font_names: available_names,
        fallback_chain: (!fallback_chain.is_empty()).then_some(fallback_chain),
        pages: args.pages.clone(),
        password: args
            .password
            .take()
            .map(cli::password::Password::into_string),
        metadata: (!args.metadata.is_empty()).then_some(args.metadata.clone()),
    });

    // Route: Document Analysis Pre-flight Mode
    if args.analyze {
        return run_analyze_route(&args, &input_path, &options.0);
    }

    let output_path = match args.output_pdf {
        Some(p) => p,
        None => {
            eprintln!("Error: Output path is required (e.g. -o output.pdf)");
            return 2;
        }
    };

    // Route: Directory Batch Conversion
    if batch_mode {
        if output_path.as_os_str() == "-" {
            eprintln!("Error: Cannot output to stdout '-' in batch directory mode.");
            return 2;
        }
        let batch_config = BatchConfig {
            input_dir: input_path,
            output_dir: output_path,
            report_json: args.report_json,
            options: &options.0,
            overwrite: args.overwrite,
            recursive: args.recursive,
            strict: args.strict,
            resume: args.resume,
            jobs: args.jobs,
            memory_budget: args.memory_budget,
            quiet: args.quiet,
            verbose: args.verbose,
        };
        return run_batch_conversion(&batch_config, &cli::interrupt::REQUESTED)
            .map_or_else(|code| code, |_| 0);
    }

    let is_streaming = input_path.as_os_str() == "-" || output_path.as_os_str() == "-";
    let pdf_overwrite = args.overwrite
        || (args.resume
            && !is_streaming
            && output_path.exists()
            && crate::cli::resume::is_wor_df_managed_pdf(&output_path));
    let report_overwrite = args.overwrite
        || (args.resume
            && args
                .report_json
                .as_deref()
                .is_some_and(crate::cli::resume::is_wor_df_managed_report));

    // Route: Single File Conversion
    let target_paths = TargetPaths {
        input_path,
        output_pdf_path: output_path,
        report_json_path: args.report_json,
        overwrite: pdf_overwrite,
        report_overwrite,
    };

    let validated = match validate_and_isolate_targets(target_paths) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let single_config = SingleConfig {
        validated: &validated,
        options: &options.0,
        discovered_fonts: &discovered_fonts,
        font_policy,
        strict: args.strict,
        resume: args.resume,
        quiet: args.quiet,
        verbose: args.verbose,
        t_start,
    };

    run_single_conversion(&single_config)
}
