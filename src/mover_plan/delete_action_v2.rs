use facet::Facet;

/// Action emitted into a `teamy-mover` v2 delete plan entry.
#[derive(Facet, Clone, Copy, Debug, PartialEq, Eq)]
#[facet(rename_all = "kebab-case")]
#[repr(u8)]
pub enum DeleteActionV2 {
    RecycleFile,
    PermanentDeleteFile,
    RecycleDirectory,
    PermanentDeleteDirectory,
    SkipExcluded,
    SkipPlanError,
}
