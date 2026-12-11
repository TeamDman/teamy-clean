use facet::Facet;

/// Failure record matching `teamy-mover`'s `ReconcileFailure`.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct DeletePlanFailure {
    pub entry_id: u64,
    pub relative_path: String,
    pub error: String,
}
