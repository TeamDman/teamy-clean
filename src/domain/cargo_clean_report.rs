use super::cargo_clean_totals::CargoCleanTotals;
use super::cargo_target_report::CargoTargetReport;
use super::delete_mode::DeleteMode;
use super::skipped_candidate::SkippedCandidate;
use facet::Facet;

pub const CARGO_CLEAN_REPORT_V1: u32 = 1;

/// Versioned typed result emitted on `stdout` by `teamy-clean cargo`.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct CargoCleanReport {
    pub version: u32,
    pub captured_at: String,
    pub discovery_provider: String,
    pub mode: DeleteMode,
    #[facet(default)]
    pub plan_file: Option<String>,
    #[facet(default)]
    pub apply_command_hint: Option<String>,
    pub totals: CargoCleanTotals,
    pub targets: Vec<CargoTargetReport>,
    pub skipped: Vec<SkippedCandidate>,
}
