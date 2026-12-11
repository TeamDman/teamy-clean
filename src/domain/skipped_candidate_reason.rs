use facet::Facet;

/// Why a discovered `CACHEDIR.TAG` candidate was excluded from cleanup planning.
#[derive(Facet, Clone, Copy, Debug, PartialEq, Eq)]
#[facet(rename_all = "kebab-case")]
#[repr(u8)]
pub enum SkippedCandidateReason {
    NonCargoCache,
    RecycleBin,
    CargoHome,
    ExcludedByRule,
    ActiveBuildLock,
    StandaloneExcluded,
    MissingOrUnreadable,
    BelowMinSize,
    NothingToClean,
}
