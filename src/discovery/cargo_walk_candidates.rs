use std::path::PathBuf;

/// Candidate `CACHEDIR.TAG` and `Cargo.toml` paths discovered during a direct filesystem walk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CargoWalkCandidates {
    pub cachedir_tags: Vec<PathBuf>,
    pub cargo_manifests: Vec<PathBuf>,
}
