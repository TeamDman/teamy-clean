use super::delete_action_v2::DeleteActionV2;
use super::expected_dir_node::ExpectedDirNode;
use facet::Facet;

/// One file or verified-directory entry in a `teamy-mover` v2 delete plan.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct DeleteEntryV2 {
    pub id: u64,
    pub root_id: u64,
    pub relative_path: String,
    pub action: DeleteActionV2,
    pub size_bytes: u64,
    #[facet(default)]
    pub file_count: u64,
    #[facet(default)]
    pub dir_count: u64,
    #[facet(default)]
    pub created_unix_nanos: Option<i128>,
    #[facet(default)]
    pub modified_unix_nanos: Option<i128>,
    #[facet(default)]
    pub expected_tree: Option<ExpectedDirNode>,
}
