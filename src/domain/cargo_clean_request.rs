use super::cargo_clean_scope::CargoCleanScope;
use super::delete_mode::DeleteMode;
use super::drive_letter::DriveLetter;
use super::plan_destination::PlanDestination;
use std::path::PathBuf;

/// Validated domain request for `teamy-clean cargo`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "domain request holds independent boolean operation options directly without parameter-bag wrappers"
)]
pub struct CargoCleanRequest {
    pub drives: Vec<DriveLetter>,
    pub paths: Vec<PathBuf>,
    pub scope: CargoCleanScope,
    pub profile: Option<String>,
    pub include_standalone: bool,
    pub include_active_locks: bool,
    pub include_ecosystem: bool,
    pub exclude_substrings: Vec<String>,
    pub min_size_bytes: u64,
    pub plan_destination: PlanDestination,
    pub mode: DeleteMode,
    pub force_overwrite_plan: bool,
    pub use_mft_daemon: bool,
    pub mft_profile: Option<String>,
    pub mft_binary_override: Option<PathBuf>,
    pub no_ui: bool,
}
