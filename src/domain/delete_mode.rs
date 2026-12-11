use arbitrary::Arbitrary;
use facet::Facet;

/// Deletion mode written into the generated `teamy-mover` delete plan.
#[derive(Facet, Arbitrary, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[facet(rename_all = "kebab-case")]
#[repr(u8)]
pub enum DeleteMode {
    /// Permanently delete verified artifacts when `teamy-mover delete apply` runs (default for
    /// reproducible Cargo build caches).
    #[default]
    Permanent,
    /// Move verified artifacts to the Windows Recycle Bin via `SHFileOperationW`.
    RecycleBin,
}
