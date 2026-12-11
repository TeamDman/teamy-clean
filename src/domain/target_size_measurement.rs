use facet::Facet;

/// Disk-usage metrics measured live for a target directory or cleanable artifact.
///
/// Follows Teamy Docs measurement rules (`repository-hygiene.md`): logical bytes,
/// hardlink-deduplicated logical bytes, and allocated bytes are kept distinct, and unsupported
/// measurements remain `None` rather than `0`.
#[derive(Facet, Clone, Debug, Default, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct TargetSizeMeasurement {
    /// Sum of logical file sizes across all visited regular files.
    pub logical_bytes: u64,
    /// Logical bytes counted once per unique on-disk file identity (deduplicating Cargo's
    /// hardlinked binaries and PDBs).
    pub dedup_logical_bytes: u64,
    /// Allocated bytes on disk (deduplicated by file identity) when reported by the OS.
    #[facet(default)]
    pub allocated_bytes: Option<u64>,
    pub file_count: u64,
    pub dir_count: u64,
    pub hardlink_dedup_count: u64,
    pub skipped_reparse_points: u64,
    pub incomplete_errors: u64,
}

impl TargetSizeMeasurement {
    pub fn accumulate(&mut self, other: &Self) {
        self.logical_bytes = self.logical_bytes.saturating_add(other.logical_bytes);
        self.dedup_logical_bytes = self
            .dedup_logical_bytes
            .saturating_add(other.dedup_logical_bytes);
        self.allocated_bytes = match (self.allocated_bytes, other.allocated_bytes) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        self.file_count = self.file_count.saturating_add(other.file_count);
        self.dir_count = self.dir_count.saturating_add(other.dir_count);
        self.hardlink_dedup_count = self
            .hardlink_dedup_count
            .saturating_add(other.hardlink_dedup_count);
        self.skipped_reparse_points = self
            .skipped_reparse_points
            .saturating_add(other.skipped_reparse_points);
        self.incomplete_errors = self
            .incomplete_errors
            .saturating_add(other.incomplete_errors);
    }
}
