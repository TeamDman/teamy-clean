mod mft_discovery;
mod path_walk_discovery;

pub use mft_discovery::discover_cachedir_tags_via_mft;
pub use path_walk_discovery::discover_cachedir_tags_via_walk;
pub(crate) use path_walk_discovery::is_reparse_point;
pub use path_walk_discovery::normalize_path_key;
