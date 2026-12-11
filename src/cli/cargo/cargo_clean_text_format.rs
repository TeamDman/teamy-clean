use crate::domain::CargoCleanReport;
use crate::ui::format_bytes;
use crate::ui::format_count;
use eyre::Context;
use eyre::Result;
use std::io::Write;

/// Render a human-readable summary of [`CargoCleanReport`] to `stdout` for `--output-format text`.
///
/// # Errors
/// Returns an error if writing to `writer` fails.
pub fn write_cargo_clean_report_text(
    report: &CargoCleanReport,
    _output_is_terminal: bool,
    writer: &mut dyn Write,
) -> Result<()> {
    writeln!(
        writer,
        "Cargo cleanup summary ({} targets, {} files, {} reclaimable [logical: {}]{})",
        report.totals.cleanable_targets,
        format_count(report.totals.total_files),
        format_bytes(report.totals.dedup_logical_bytes),
        format_bytes(report.totals.logical_bytes),
        report
            .totals
            .allocated_bytes
            .map_or_else(String::new, |alloc| format!(
                ", allocated: {}",
                format_bytes(alloc)
            )),
    )
    .wrap_err("failed to write summary header")?;

    if report.totals.hardlink_dedup_count > 0 {
        writeln!(
            writer,
            "  Hardlinks deduplicated: {}",
            report.totals.hardlink_dedup_count
        )
        .wrap_err("failed to write hardlink summary")?;
    }

    if report.targets.is_empty() {
        writeln!(writer, "  No cleanable Cargo targets found.")
            .wrap_err("failed to write empty target notice")?;
    } else {
        writeln!(writer).wrap_err("failed to write blank line")?;
        for target in &report.targets {
            let root_note = if target.will_remove_target_root {
                "remove target/"
            } else {
                "keep target/"
            };
            let preserved_note = if target.preserved_entries.is_empty() {
                String::new()
            } else {
                format!(" [{} preserved]", target.preserved_entries.len())
            };
            writeln!(
                writer,
                "  {:>10}  {:>7} files  {:<15} {}{}",
                format_bytes(target.measurement.dedup_logical_bytes),
                format_count(target.measurement.file_count),
                root_note,
                target.target_dir,
                preserved_note,
            )
            .wrap_err("failed to write target row")?;

            for preserved in &target.preserved_entries {
                writeln!(
                    writer,
                    "              preserved: {} ({}, {})",
                    preserved.relative_path,
                    format_bytes(preserved.logical_bytes),
                    preserved.reason
                )
                .wrap_err("failed to write preserved entry row")?;
            }
        }
    }

    if report.totals.skipped_targets > 0 {
        writeln!(
            writer,
            "\nSkipped {} candidate(s) (non-Cargo tags, excluded paths, active locks, or below threshold).",
            report.totals.skipped_targets
        )
        .wrap_err("failed to write skipped summary")?;
    }

    if let Some(plan_file) = &report.plan_file {
        writeln!(writer, "\nPlan written: {plan_file}")
            .wrap_err("failed to write plan file path")?;
    }
    if let Some(hint) = &report.apply_command_hint {
        writeln!(writer, "Apply with:   {hint}").wrap_err("failed to write apply hint")?;
    }

    Ok(())
}
