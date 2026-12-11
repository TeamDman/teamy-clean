use facet::Facet;

/// One validated root specification in a `teamy-mover` v2 delete plan.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct DeleteRootSpec {
    pub root_id: u64,
    pub root: String,
    #[facet(default)]
    pub label: Option<String>,
    #[facet(default)]
    pub remove_root_if_empty: bool,
    #[facet(default)]
    pub exclude_prefixes: Vec<String>,
}
