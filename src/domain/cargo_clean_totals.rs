use facet::Facet;

/// Aggregate totals across all discovered candidates in a `teamy-clean cargo` run.
#[derive(Facet, Clone, Debug, Default, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct CargoCleanTotals {
    pub discovered_tags: u64,
    pub cleanable_targets: u64,
    pub skipped_targets: u64,
    pub preserved_entries_count: u64,
    pub preserved_logical_bytes: u64,
    pub total_files: u64,
    pub total_dirs: u64,
    pub logical_bytes: u64,
    pub dedup_logical_bytes: u64,
    #[facet(default)]
    pub allocated_bytes: Option<u64>,
    pub hardlink_dedup_count: u64,
    pub skipped_reparse_points: u64,
    pub incomplete_errors: u64,
}
