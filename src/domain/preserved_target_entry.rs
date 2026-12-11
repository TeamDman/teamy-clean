use facet::Facet;

/// Unrecognized file or directory inside a Cargo `target/` directory that `teamy-clean` preserves.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct PreservedTargetEntry {
    pub relative_path: String,
    pub is_dir: bool,
    pub logical_bytes: u64,
    pub reason: String,
}
