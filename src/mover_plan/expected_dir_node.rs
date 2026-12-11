use super::expected_subdir::ExpectedSubdir;
use facet::Facet;

/// Compact recursive expected-children tree emitted on directory delete entries in `DeletePlanV2`.
#[derive(Facet, Clone, Debug, Default, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct ExpectedDirNode {
    #[facet(default)]
    pub files: Vec<String>,
    #[facet(default)]
    pub dirs: Vec<ExpectedSubdir>,
}
