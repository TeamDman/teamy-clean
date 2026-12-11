use super::skipped_candidate_reason::SkippedCandidateReason;
use facet::Facet;

/// One discovered candidate path that was intentionally skipped during planning.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct SkippedCandidate {
    pub path: String,
    pub reason: SkippedCandidateReason,
    #[facet(default)]
    pub detail: Option<String>,
}
