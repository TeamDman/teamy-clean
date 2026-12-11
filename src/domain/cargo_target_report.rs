use super::cargo_target_item_report::CargoTargetItemReport;
use super::preserved_target_entry::PreservedTargetEntry;
use super::target_size_measurement::TargetSizeMeasurement;
use facet::Facet;

/// Per-target summary emitted in [`super::CargoCleanReport`].
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct CargoTargetReport {
    pub label: String,
    pub target_dir: String,
    #[facet(default)]
    pub project_root: Option<String>,
    pub standalone: bool,
    pub will_remove_target_root: bool,
    pub measurement: TargetSizeMeasurement,
    pub cleanable_items: Vec<CargoTargetItemReport>,
    pub preserved_entries: Vec<PreservedTargetEntry>,
}
