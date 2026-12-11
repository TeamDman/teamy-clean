use facet::Facet;

/// Expected subdirectory node inside [`super::ExpectedDirNode`] for `teamy-mover` v2 plans.
#[derive(Facet, Clone, Debug, Default, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct ExpectedSubdir {
    pub name: String,
    #[facet(default)]
    pub files: Vec<String>,
    #[facet(default)]
    pub dirs: Vec<ExpectedSubdir>,
}
