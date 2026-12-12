use super::cargo_walk_candidates::CargoWalkCandidates;
use eyre::Context;
use eyre::Result;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use teamy_cancellation::CancellationScope;

/// Discover `CACHEDIR.TAG` and `Cargo.toml` files under explicit directory roots without following
/// symlinks or NTFS junctions, pruning descent into already-discovered cache/target directories.
///
/// # Errors
/// Returns an error if a requested root cannot be accessed or cancellation is requested.
pub fn discover_cargo_candidates_via_walk(
    roots: &[PathBuf],
    cancellation: &CancellationScope,
    mut on_candidate: impl FnMut(&Path),
) -> Result<CargoWalkCandidates> {
    let mut discovered = CargoWalkCandidates::default();

    for root in roots {
        cancellation.bail_if_cancelled()?;
        let meta = fs::symlink_metadata(root)
            .with_context(|| format!("failed to inspect search root '{}'", root.display()))?;
        if !meta.is_dir() {
            eyre::bail!(
                "search root '{}' does not exist or is not a directory",
                root.display()
            );
        }

        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            cancellation.bail_if_cancelled()?;
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };

            let mut dir_tag: Option<PathBuf> = None;
            let mut dir_manifest: Option<PathBuf> = None;
            let mut subdirs: Vec<(String, PathBuf)> = Vec::new();

            for item in entries.flatten() {
                cancellation.bail_if_cancelled()?;
                let child_path = item.path();
                let name_lossy = item.file_name().to_string_lossy().into_owned();

                let Ok(child_meta) = fs::symlink_metadata(&child_path) else {
                    continue;
                };
                if child_meta.file_type().is_symlink() || is_reparse_point(&child_meta) {
                    continue;
                }
                if child_meta.is_dir() {
                    if !should_skip_walk_dir(&name_lossy) {
                        subdirs.push((name_lossy, child_path));
                    }
                } else if name_lossy.eq_ignore_ascii_case("CACHEDIR.TAG") {
                    dir_tag = Some(child_path);
                } else if name_lossy.eq_ignore_ascii_case("Cargo.toml") {
                    dir_manifest = Some(child_path);
                }
            }

            if let Some(tag_path) = dir_tag {
                on_candidate(&tag_path);
                discovered.cachedir_tags.push(tag_path);
                // Prune descending into a tagged cache/target directory (nested cross-compile tags
                // inside `target/<triple>/` are classified directly by `cargo_target_classifier`).
                continue;
            }

            let has_manifest = dir_manifest.is_some();
            if let Some(manifest_path) = dir_manifest {
                discovered.cargo_manifests.push(manifest_path);
            }

            for (name, child_path) in subdirs {
                if has_manifest && name.eq_ignore_ascii_case("target") {
                    // Check direct `target/CACHEDIR.TAG` without walking tens of thousands of build
                    // artifacts inside `target/`; tagless `target/` dirs are handled via the
                    // sibling `Cargo.toml` candidate already recorded above.
                    let direct_tag = child_path.join("CACHEDIR.TAG");
                    if fs::symlink_metadata(&direct_tag).is_ok() {
                        on_candidate(&direct_tag);
                        discovered.cachedir_tags.push(direct_tag);
                    }
                    continue;
                }
                stack.push(child_path);
            }
        }
    }

    Ok(discovered)
}

fn should_skip_walk_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
        || name.eq_ignore_ascii_case("$Recycle.Bin")
        || name.eq_ignore_ascii_case("System Volume Information")
}

#[cfg(windows)]
pub(crate) fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

/// Normalize a path string for case-insensitive Windows comparisons without following symlinks.
#[must_use]
pub fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    #[cfg(windows)]
    {
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.trim_end_matches('/').to_string()
    }
}
