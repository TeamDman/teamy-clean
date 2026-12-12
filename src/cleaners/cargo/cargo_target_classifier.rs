use super::cachedir_tag::CargoCachedirTagValidation;
use super::cachedir_tag::validate_cargo_cachedir_tag;
use super::cargo_manifest_info::CargoManifestInfo;
use super::target_sizer::FileIdentity;
use super::target_sizer::measure_directory_and_build_expected_tree;
use super::target_sizer::measure_preserved_entry_logical_bytes;
use super::target_sizer::measure_single_file;
use crate::discovery::is_reparse_point;
use crate::domain::CargoArtifactKind;
use crate::domain::CargoCleanScope;
use crate::domain::PreservedTargetEntry;
use crate::domain::TargetSizeMeasurement;
use crate::mover_plan::ExpectedDirNode;
use eyre::Result;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use teamy_cancellation::CancellationScope;

/// One recognized, measured Cargo artifact ready for reporting and `DeletePlanV2` emission.
#[derive(Clone, Debug)]
pub struct PlannedCargoArtifact {
    /// Forward-slash relative path inside the enclosing `target/` root.
    pub relative_path: String,
    pub kind: CargoArtifactKind,
    pub is_dir: bool,
    pub measurement: TargetSizeMeasurement,
    pub created_unix_nanos: Option<i128>,
    pub modified_unix_nanos: Option<i128>,
    pub expected_tree: Option<ExpectedDirNode>,
    pub reparse_paths: Vec<String>,
}

/// Result of classifying and measuring a single validated Cargo `target/` directory.
#[derive(Clone, Debug)]
pub struct MeasuredCargoTarget {
    pub label: String,
    pub target_dir: String,
    pub project_root: Option<String>,
    pub standalone: bool,
    pub will_remove_target_root: bool,
    pub measurement: TargetSizeMeasurement,
    pub items: Vec<PlannedCargoArtifact>,
    pub preserved_entries: Vec<PreservedTargetEntry>,
    pub skipped_symlinks: Vec<String>,
}

/// Inspect a validated Cargo `target/` directory, classify every child into recognized Cargo
/// artifacts vs. preserved non-Cargo scratch, and measure exact hardlink-deduplicated sizes and
/// recursive `ExpectedDirNode` trees in a single pass.
///
/// # Errors
/// Returns an error if cooperative cancellation is requested.
#[expect(
    clippy::too_many_lines,
    reason = "single-pass classification of Cargo root metadata, profiles, cross-targets, ecosystem dirs, and preserved scratch"
)]
pub fn classify_and_measure_cargo_target(
    target_dir: &Path,
    scope: CargoCleanScope,
    requested_profile: Option<&str>,
    include_ecosystem: bool,
    cancellation: &CancellationScope,
) -> Result<MeasuredCargoTarget> {
    cancellation.bail_if_cancelled()?;

    let parent_dir = target_dir.parent();
    let sibling_manifest = parent_dir
        .map(|parent| parent.join("Cargo.toml"))
        .filter(|path| path.is_file());
    let manifest_info = sibling_manifest
        .as_deref()
        .and_then(CargoManifestInfo::load_best_effort);
    let standalone = sibling_manifest.is_none();
    let project_root = sibling_manifest
        .as_ref()
        .and_then(|manifest| manifest.parent())
        .map(|parent| strip_verbatim_prefix(&parent.display().to_string()));
    let label = manifest_info
        .as_ref()
        .and_then(|info| info.package_name.clone())
        .or_else(|| {
            parent_dir
                .and_then(|p| p.file_name())
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| strip_verbatim_prefix(&target_dir.display().to_string()));

    let custom_profiles: Vec<String> = manifest_info
        .as_ref()
        .map_or_default(|info| info.custom_profile_dir_names.clone());
    let requested_profile_dir = requested_profile.map(map_profile_name_to_dir);

    let mut seen_file_ids: HashSet<FileIdentity> = HashSet::new();
    let mut items: Vec<PlannedCargoArtifact> = Vec::new();
    let mut preserved_entries: Vec<PreservedTargetEntry> = Vec::new();
    let mut skipped_symlinks: Vec<String> = Vec::new();
    let mut total_measurement = TargetSizeMeasurement::default();
    let mut cachedir_tag_entry: Option<(String, std::path::PathBuf)> = None;
    let mut has_any_uncleaned_sibling = false;

    let Ok(read_dir) = fs::read_dir(target_dir) else {
        total_measurement.incomplete_errors = 1;
        return Ok(MeasuredCargoTarget {
            label,
            target_dir: strip_verbatim_prefix(&target_dir.display().to_string()),
            project_root,
            standalone,
            will_remove_target_root: false,
            measurement: total_measurement,
            items,
            preserved_entries,
            skipped_symlinks,
        });
    };

    let mut children: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in read_dir {
        cancellation.bail_if_cancelled()?;
        if let Ok(item) = entry {
            let name = item.file_name().to_string_lossy().into_owned();
            children.push((name, item.path()));
        } else {
            total_measurement.incomplete_errors =
                total_measurement.incomplete_errors.saturating_add(1);
            has_any_uncleaned_sibling = true;
        }
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));

    let has_shared_storage_layout = count_shared_storage_dirs(&children) >= 2;

    for (name, child_path) in children {
        cancellation.bail_if_cancelled()?;
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            total_measurement.incomplete_errors =
                total_measurement.incomplete_errors.saturating_add(1);
            has_any_uncleaned_sibling = true;
            continue;
        };

        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            skipped_symlinks.push(name.clone());
            total_measurement.skipped_reparse_points =
                total_measurement.skipped_reparse_points.saturating_add(1);
            preserved_entries.push(PreservedTargetEntry {
                relative_path: name,
                is_dir: meta.is_dir(),
                logical_bytes: 0,
                reason: "symlink or NTFS reparse point inside target directory".to_string(),
            });
            has_any_uncleaned_sibling = true;
            continue;
        }

        if name.eq_ignore_ascii_case("CACHEDIR.TAG") && meta.is_file() {
            cachedir_tag_entry = Some((name, child_path));
            continue;
        }

        if meta.is_file() {
            if is_cargo_root_metadata_file(&name) {
                if scope == CargoCleanScope::All {
                    let sized = measure_single_file(&child_path, &mut seen_file_ids);
                    total_measurement.accumulate(&sized.measurement);
                    items.push(PlannedCargoArtifact {
                        relative_path: name,
                        kind: CargoArtifactKind::RootMetadataFile,
                        is_dir: false,
                        measurement: sized.measurement,
                        created_unix_nanos: sized.created_unix_nanos,
                        modified_unix_nanos: sized.modified_unix_nanos,
                        expected_tree: None,
                        reparse_paths: Vec::new(),
                    });
                } else {
                    has_any_uncleaned_sibling = true;
                }
            } else {
                preserved_entries.push(PreservedTargetEntry {
                    relative_path: name,
                    is_dir: false,
                    logical_bytes: meta.len(),
                    reason: "unrecognized file inside target directory".to_string(),
                });
                has_any_uncleaned_sibling = true;
            }
            continue;
        }

        if !meta.is_dir() {
            has_any_uncleaned_sibling = true;
            continue;
        }

        // Directory classification inside `<target-dir>/`.
        if let Some(kind) = classify_cargo_dir(
            &name,
            &child_path,
            &custom_profiles,
            has_shared_storage_layout,
            include_ecosystem,
        ) {
            if kind == CargoArtifactKind::CrossTargetDir {
                classify_cross_target_subdir(
                    &name,
                    &child_path,
                    scope,
                    requested_profile_dir.as_deref(),
                    &custom_profiles,
                    include_ecosystem,
                    &mut seen_file_ids,
                    &mut items,
                    &mut preserved_entries,
                    &mut skipped_symlinks,
                    &mut total_measurement,
                    &mut has_any_uncleaned_sibling,
                    cancellation,
                )?;
                continue;
            }

            if !artifact_matches_scope(kind, &name, scope, requested_profile_dir.as_deref()) {
                has_any_uncleaned_sibling = true;
                continue;
            }

            add_measured_directory_artifact(
                name,
                &child_path,
                kind,
                &mut seen_file_ids,
                &mut items,
                &mut preserved_entries,
                &mut skipped_symlinks,
                &mut total_measurement,
                &mut has_any_uncleaned_sibling,
                cancellation,
            )?;
        } else {
            let preserved_bytes = measure_preserved_entry_logical_bytes(&child_path, cancellation)?;
            preserved_entries.push(PreservedTargetEntry {
                relative_path: name,
                is_dir: true,
                logical_bytes: preserved_bytes,
                reason: "unrecognized directory inside target directory (preserved)".to_string(),
            });
            has_any_uncleaned_sibling = true;
        }
    }

    // Only delete `CACHEDIR.TAG` and request `remove_root_if_empty` when we are doing a full clean
    // and ZERO preserved/uncleaned siblings remain in `target/`.
    let will_remove_target_root = scope == CargoCleanScope::All
        && !has_any_uncleaned_sibling
        && preserved_entries.is_empty()
        && total_measurement.incomplete_errors == 0;

    if will_remove_target_root && let Some((tag_name, tag_path)) = cachedir_tag_entry {
        let sized = measure_single_file(&tag_path, &mut seen_file_ids);
        total_measurement.accumulate(&sized.measurement);
        items.push(PlannedCargoArtifact {
            relative_path: tag_name,
            kind: CargoArtifactKind::RootMetadataFile,
            is_dir: false,
            measurement: sized.measurement,
            created_unix_nanos: sized.created_unix_nanos,
            modified_unix_nanos: sized.modified_unix_nanos,
            expected_tree: None,
            reparse_paths: Vec::new(),
        });
    }

    Ok(MeasuredCargoTarget {
        label,
        target_dir: strip_verbatim_prefix(&target_dir.display().to_string()),
        project_root,
        standalone,
        will_remove_target_root,
        measurement: total_measurement,
        items,
        preserved_entries,
        skipped_symlinks,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal classifier helper updating target measurement and plan item accumulators"
)]
fn add_measured_directory_artifact(
    relative_path: String,
    dir_path: &Path,
    kind: CargoArtifactKind,
    seen_file_ids: &mut HashSet<FileIdentity>,
    items: &mut Vec<PlannedCargoArtifact>,
    preserved_entries: &mut Vec<PreservedTargetEntry>,
    skipped_symlinks: &mut Vec<String>,
    total_measurement: &mut TargetSizeMeasurement,
    has_any_uncleaned_sibling: &mut bool,
    cancellation: &CancellationScope,
) -> Result<()> {
    let sized = measure_directory_and_build_expected_tree(dir_path, seen_file_ids, cancellation)?;
    if sized.encountered_reparse_point {
        for reparse in &sized.reparse_paths {
            skipped_symlinks.push(reparse.clone());
        }
        total_measurement.skipped_reparse_points = total_measurement
            .skipped_reparse_points
            .saturating_add(sized.measurement.skipped_reparse_points);
        preserved_entries.push(PreservedTargetEntry {
            relative_path,
            is_dir: true,
            logical_bytes: sized.measurement.logical_bytes,
            reason: "contains symlink or NTFS reparse point; skipped for safety".to_string(),
        });
        *has_any_uncleaned_sibling = true;
        return Ok(());
    }

    total_measurement.accumulate(&sized.measurement);
    items.push(PlannedCargoArtifact {
        relative_path,
        kind,
        is_dir: true,
        measurement: sized.measurement,
        created_unix_nanos: None,
        modified_unix_nanos: None,
        expected_tree: Some(sized.expected_tree),
        reparse_paths: Vec::new(),
    });
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "recursive cross-compile target-triple directory classifier sharing parent accumulators"
)]
#[expect(
    clippy::too_many_lines,
    reason = "procedural classification of cross-compile target triple entries keeping artifact rules readable inline"
)]
fn classify_cross_target_subdir(
    triple_name: &str,
    triple_path: &Path,
    scope: CargoCleanScope,
    requested_profile_dir: Option<&str>,
    custom_profiles: &[String],
    include_ecosystem: bool,
    seen_file_ids: &mut HashSet<FileIdentity>,
    items: &mut Vec<PlannedCargoArtifact>,
    preserved_entries: &mut Vec<PreservedTargetEntry>,
    skipped_symlinks: &mut Vec<String>,
    total_measurement: &mut TargetSizeMeasurement,
    has_any_uncleaned_sibling: &mut bool,
    cancellation: &CancellationScope,
) -> Result<()> {
    let Ok(entries) = fs::read_dir(triple_path) else {
        total_measurement.incomplete_errors = total_measurement.incomplete_errors.saturating_add(1);
        *has_any_uncleaned_sibling = true;
        return Ok(());
    };

    let mut sub_children: Vec<(String, std::path::PathBuf)> = Vec::new();
    for item in entries.flatten() {
        sub_children.push((item.file_name().to_string_lossy().into_owned(), item.path()));
    }
    sub_children.sort_by(|a, b| a.0.cmp(&b.0));

    // Check whether EVERY child inside `<triple>/` is a recognized Cargo artifact and whether
    // scope is `All` — if so, we can emit `<triple>` as one clean verified directory entry; if any
    // child is unrecognized scratch (or scope is narrower), we emit only the recognized Cargo
    // children inside `<triple>/` so unrecognized scratch inside `<triple>/` is preserved too!
    let mut all_children_cleanable_in_full_scope = scope == CargoCleanScope::All;
    let mut recognized_children: Vec<(String, std::path::PathBuf, CargoArtifactKind, bool)> =
        Vec::new();

    for (child_name, child_path) in sub_children {
        cancellation.bail_if_cancelled()?;
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            all_children_cleanable_in_full_scope = false;
            total_measurement.incomplete_errors =
                total_measurement.incomplete_errors.saturating_add(1);
            continue;
        };
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            all_children_cleanable_in_full_scope = false;
            skipped_symlinks.push(format!("{triple_name}/{child_name}"));
            total_measurement.skipped_reparse_points =
                total_measurement.skipped_reparse_points.saturating_add(1);
            preserved_entries.push(PreservedTargetEntry {
                relative_path: format!("{triple_name}/{child_name}"),
                is_dir: meta.is_dir(),
                logical_bytes: 0,
                reason: "symlink or NTFS reparse point inside cross-target directory".to_string(),
            });
            *has_any_uncleaned_sibling = true;
            continue;
        }
        if meta.is_file() {
            if child_name.eq_ignore_ascii_case("CACHEDIR.TAG")
                || is_cargo_root_metadata_file(&child_name)
            {
                if scope == CargoCleanScope::All {
                    recognized_children.push((
                        child_name,
                        child_path,
                        CargoArtifactKind::RootMetadataFile,
                        false,
                    ));
                } else {
                    all_children_cleanable_in_full_scope = false;
                }
            } else {
                all_children_cleanable_in_full_scope = false;
                preserved_entries.push(PreservedTargetEntry {
                    relative_path: format!("{triple_name}/{child_name}"),
                    is_dir: false,
                    logical_bytes: meta.len(),
                    reason: "unrecognized file inside cross-target directory".to_string(),
                });
                *has_any_uncleaned_sibling = true;
            }
            continue;
        }
        if meta.is_dir() {
            if let Some(kind) = classify_cargo_dir(
                &child_name,
                &child_path,
                custom_profiles,
                false,
                include_ecosystem,
            ) && kind != CargoArtifactKind::CrossTargetDir
            {
                if artifact_matches_scope(kind, &child_name, scope, requested_profile_dir) {
                    recognized_children.push((child_name, child_path, kind, true));
                } else {
                    all_children_cleanable_in_full_scope = false;
                }
            } else {
                all_children_cleanable_in_full_scope = false;
                let preserved_bytes =
                    measure_preserved_entry_logical_bytes(&child_path, cancellation)?;
                preserved_entries.push(PreservedTargetEntry {
                    relative_path: format!("{triple_name}/{child_name}"),
                    is_dir: true,
                    logical_bytes: preserved_bytes,
                    reason: "unrecognized directory inside cross-target directory (preserved)"
                        .to_string(),
                });
                *has_any_uncleaned_sibling = true;
            }
        }
    }

    if all_children_cleanable_in_full_scope {
        add_measured_directory_artifact(
            triple_name.to_string(),
            triple_path,
            CargoArtifactKind::CrossTargetDir,
            seen_file_ids,
            items,
            preserved_entries,
            skipped_symlinks,
            total_measurement,
            has_any_uncleaned_sibling,
            cancellation,
        )?;
    } else {
        *has_any_uncleaned_sibling = true;
        for (child_name, child_path, kind, is_dir) in recognized_children {
            let rel = format!("{triple_name}/{child_name}");
            if is_dir {
                add_measured_directory_artifact(
                    rel,
                    &child_path,
                    kind,
                    seen_file_ids,
                    items,
                    preserved_entries,
                    skipped_symlinks,
                    total_measurement,
                    has_any_uncleaned_sibling,
                    cancellation,
                )?;
            } else {
                let sized = measure_single_file(&child_path, seen_file_ids);
                total_measurement.accumulate(&sized.measurement);
                items.push(PlannedCargoArtifact {
                    relative_path: rel,
                    kind,
                    is_dir: false,
                    measurement: sized.measurement,
                    created_unix_nanos: sized.created_unix_nanos,
                    modified_unix_nanos: sized.modified_unix_nanos,
                    expected_tree: None,
                    reparse_paths: Vec::new(),
                });
            }
        }
    }

    Ok(())
}

/// Return `true` when `target_dir` (which lacks a `CACHEDIR.TAG` file) contains unambiguous
/// Cargo-toolchain build markers: root `.rustc_info.json`/`.rustc-info.json`/`.cargo-lock`, a
/// verified Cargo profile directory (`debug/`, `release/`, or custom `[profile.<name>]` dir
/// containing Cargo internals such as `build/`, `deps/`, `incremental/`, `.fingerprint/`, or
/// `.cargo-*lock`), a cross-target Cargo directory, or (when `include_ecosystem` is enabled) a
/// verified `rust-analyzer` / `flycheck*` directory.
///
/// Used only when a sibling `Cargo.toml` exists and `CACHEDIR.TAG` is absent (for example when
/// Cargo skipped creating `CACHEDIR.TAG` because `target/` already existed on disk, per
/// `rust-lang/cargo` `crates/cargo-util/src/paths.rs:721-725`).
#[must_use]
pub fn has_verified_tagless_cargo_target_markers(
    target_dir: &Path,
    manifest_info: Option<&CargoManifestInfo>,
    include_ecosystem: bool,
) -> bool {
    let Ok(dir_meta) = fs::symlink_metadata(target_dir) else {
        return false;
    };
    if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() || is_reparse_point(&dir_meta) {
        return false;
    }
    if fs::symlink_metadata(target_dir.join("CACHEDIR.TAG")).is_ok() {
        return false;
    }

    let custom_profiles: Vec<String> =
        manifest_info.map_or_default(|info| info.custom_profile_dir_names.clone());

    let Ok(entries) = fs::read_dir(target_dir) else {
        return false;
    };

    for entry in entries.flatten() {
        let child_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            continue;
        };
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_file() && is_cargo_root_metadata_file(&name) {
            return true;
        }
        if !meta.is_dir() {
            continue;
        }

        let lower = name.to_ascii_lowercase();
        let is_profile_name = lower == "debug"
            || lower == "release"
            || custom_profiles
                .iter()
                .any(|declared| declared.eq_ignore_ascii_case(&name));
        if (is_profile_name && has_cargo_profile_markers(&child_path))
            || has_cargo_profile_lock_marker(&child_path)
        {
            return true;
        }

        let nested_tag = child_path.join("CACHEDIR.TAG");
        if nested_tag.is_file()
            && validate_cargo_cachedir_tag(&nested_tag) == CargoCachedirTagValidation::ValidCargoTag
        {
            return true;
        }
        if name.contains('-') && looks_like_cargo_cross_target(&child_path) {
            return true;
        }

        if include_ecosystem
            && (is_rust_analyzer_flycheck_dir(&lower, &child_path)
                || ((lower == "rust-analyzer" || lower == "rls")
                    && looks_like_cargo_dir(&child_path)))
        {
            return true;
        }
    }

    false
}

fn classify_cargo_dir(
    name: &str,
    path: &Path,
    custom_profiles: &[String],
    has_shared_storage_layout: bool,
    include_ecosystem: bool,
) -> Option<CargoArtifactKind> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "debug" | "release" => return Some(CargoArtifactKind::ProfileDir),
        "doc" => return Some(CargoArtifactKind::DocDir),
        "package" => return Some(CargoArtifactKind::PackageDir),
        "tmp" => return Some(CargoArtifactKind::TmpDir),
        "cargo-timings" => return Some(CargoArtifactKind::TimingsDir),
        ".metabuild" => return Some(CargoArtifactKind::MetabuildDir),
        "objects" | "build-index" | ".staging" if has_shared_storage_layout => {
            return Some(CargoArtifactKind::SharedStorageDir);
        }
        _ => {}
    }

    if include_ecosystem
        && (is_rust_analyzer_flycheck_dir(&lower, path)
            || ((lower == "rust-analyzer" || lower == "rls") && looks_like_cargo_dir(path)))
    {
        return Some(CargoArtifactKind::EcosystemRustAnalyzerDir);
    }

    // Cross-compile target triple directory (`rust-lang/cargo` `layout.rs:150-165` creates a
    // Cargo `CACHEDIR.TAG` inside `<target-dir>/<triple>/`).
    let nested_tag = path.join("CACHEDIR.TAG");
    if nested_tag.is_file()
        && validate_cargo_cachedir_tag(&nested_tag) == CargoCachedirTagValidation::ValidCargoTag
    {
        return Some(CargoArtifactKind::CrossTargetDir);
    }

    // Custom profile directory declared in `[profile.<name>]` in sibling `Cargo.toml`, OR a
    // directory containing unambiguous Cargo profile lock/artifact markers.
    let declared_custom = custom_profiles
        .iter()
        .any(|declared| declared.eq_ignore_ascii_case(name));
    if (declared_custom && has_cargo_profile_markers(path)) || has_cargo_profile_lock_marker(path) {
        return Some(CargoArtifactKind::ProfileDir);
    }

    // Cross-target dir without nested `CACHEDIR.TAG` (older Cargo): contains `-` and at least one
    // Cargo profile or `doc/` subdirectory.
    if name.contains('-')
        && (path.join("debug").is_dir()
            || path.join("release").is_dir()
            || path.join("doc").is_dir())
        && looks_like_cargo_cross_target(path)
    {
        return Some(CargoArtifactKind::CrossTargetDir);
    }

    None
}

fn is_cargo_root_metadata_file(name: &str) -> bool {
    name.eq_ignore_ascii_case(".rustc_info.json")
        || name.eq_ignore_ascii_case(".rustc-info.json")
        || name.eq_ignore_ascii_case(".cargo-lock")
}

fn count_shared_storage_dirs(children: &[(String, std::path::PathBuf)]) -> usize {
    children
        .iter()
        .filter(|(name, path)| {
            path.is_dir()
                && matches!(
                    name.to_ascii_lowercase().as_str(),
                    "objects" | "build-index" | ".staging"
                )
        })
        .count()
}

fn has_cargo_profile_lock_marker(dir: &Path) -> bool {
    dir.join(".cargo-lock").is_file()
        || dir.join(".cargo-build-lock").is_file()
        || dir.join(".cargo-artifact-lock").is_file()
}

fn has_cargo_profile_markers(dir: &Path) -> bool {
    has_cargo_profile_lock_marker(dir)
        || dir.join("deps").is_dir()
        || dir.join(".fingerprint").is_dir()
        || dir.join("incremental").is_dir()
        || dir.join("build").is_dir()
}

fn looks_like_cargo_dir(dir: &Path) -> bool {
    dir.join("CACHEDIR.TAG").is_file()
        || dir.join(".rustc_info.json").is_file()
        || dir.join(".rustc-info.json").is_file()
        || dir.join("debug").is_dir()
        || dir.join("release").is_dir()
        || has_cargo_profile_markers(dir)
}

fn looks_like_cargo_cross_target(dir: &Path) -> bool {
    has_cargo_profile_markers(&dir.join("debug"))
        || has_cargo_profile_markers(&dir.join("release"))
        || dir.join("doc").join("search-index.js").is_file()
        || dir.join("doc").join("crates.js").is_file()
}

/// Rust-analyzer creates `target/flycheck0`, `target/flycheck1`, etc. containing `stdout` and
/// `stderr` files. Verify every child is a recognized flycheck output file before claiming it!
fn is_rust_analyzer_flycheck_dir(lower_name: &str, dir: &Path) -> bool {
    let Some(suffix) = lower_name.strip_prefix("flycheck") else {
        return false;
    };
    if suffix.is_empty() || !suffix.chars().all(|ch| ch.is_ascii_digit()) {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for item in entries {
        let Ok(item) = item else {
            return false;
        };
        let Ok(meta) = fs::symlink_metadata(item.path()) else {
            return false;
        };
        if !meta.is_file() || meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return false;
        }
        let child_name = item.file_name().to_string_lossy().to_ascii_lowercase();
        if !matches!(
            child_name.as_str(),
            "stdout" | "stderr" | ".cargo-lock" | "output"
        ) {
            return false;
        }
    }
    true
}

fn map_profile_name_to_dir(profile: &str) -> String {
    match profile {
        "dev" | "test" => "debug".to_string(),
        "release" | "bench" => "release".to_string(),
        other => other.to_string(),
    }
}

fn artifact_matches_scope(
    kind: CargoArtifactKind,
    name: &str,
    scope: CargoCleanScope,
    requested_profile_dir: Option<&str>,
) -> bool {
    match scope {
        CargoCleanScope::All => true,
        CargoCleanScope::Doc => kind == CargoArtifactKind::DocDir,
        CargoCleanScope::Profile => {
            kind == CargoArtifactKind::ProfileDir
                && requested_profile_dir.is_some_and(|want| name.eq_ignore_ascii_case(want))
        }
    }
}

pub(crate) fn strip_verbatim_prefix(path: &str) -> String {
    path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use teamy_cancellation::CancellationToken;
    use tempfile::TempDir;

    fn write_cargo_tag(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
        )
        .unwrap();
    }

    #[test]
    fn preserves_unrecognized_agent_scratch_and_cleans_cargo_and_flycheck_artifacts() {
        let temp = TempDir::new().unwrap();
        let repo = temp.path().join("demo-repo");
        let target = repo.join("target");
        fs::create_dir_all(&repo).unwrap();
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo-repo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        write_cargo_tag(&target);
        fs::create_dir_all(target.join("debug").join("build")).unwrap();
        fs::write(target.join("debug").join(".cargo-lock"), b"").unwrap();
        fs::write(target.join("debug").join("build").join("a.o"), b"12345").unwrap();
        fs::create_dir_all(target.join("flycheck0")).unwrap();
        fs::write(target.join("flycheck0").join("stderr"), b"ok").unwrap();
        fs::write(target.join(".rustc_info.json"), b"{}").unwrap();
        // Agent scratch folder inside target/:
        fs::create_dir_all(target.join("relax-tool")).unwrap();
        fs::write(target.join("relax-tool").join("notes.md"), b"important").unwrap();

        let token = CancellationToken::new();
        token
            .with_scope(|scope| -> Result<()> {
                let measured = classify_and_measure_cargo_target(
                    &target,
                    CargoCleanScope::All,
                    None,
                    true,
                    &scope,
                )?;
                assert_eq!(measured.label, "demo-repo");
                assert!(!measured.standalone);
                // Because `relax-tool` is preserved, `target/` root must NOT be removed and
                // `CACHEDIR.TAG` must NOT be scheduled for deletion.
                assert!(!measured.will_remove_target_root);
                assert_eq!(measured.preserved_entries.len(), 1);
                assert_eq!(measured.preserved_entries[0].relative_path, "relax-tool");
                assert_eq!(measured.preserved_entries[0].logical_bytes, 9);

                let rels: Vec<&str> = measured
                    .items
                    .iter()
                    .map(|item| item.relative_path.as_str())
                    .collect();
                assert!(rels.contains(&"debug"));
                assert!(rels.contains(&"flycheck0"));
                assert!(rels.contains(&".rustc_info.json"));
                assert!(!rels.contains(&"CACHEDIR.TAG"));
                assert!(!rels.contains(&"relax-tool"));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn schedules_cachedir_tag_and_root_removal_when_target_has_no_preserved_scratch() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("clean-repo").join("target");
        write_cargo_tag(&target);
        fs::create_dir_all(target.join("release")).unwrap();
        fs::write(target.join("release").join("app.exe"), b"binary-bytes").unwrap();

        let token = CancellationToken::new();
        token
            .with_scope(|scope| -> Result<()> {
                let measured = classify_and_measure_cargo_target(
                    &target,
                    CargoCleanScope::All,
                    None,
                    true,
                    &scope,
                )?;
                assert!(measured.will_remove_target_root);
                assert_eq!(measured.preserved_entries, Vec::new());
                let rels: Vec<&str> = measured
                    .items
                    .iter()
                    .map(|item| item.relative_path.as_str())
                    .collect();
                assert!(rels.contains(&"release"));
                assert!(rels.contains(&"CACHEDIR.TAG"));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn tagless_cargo_target_marker_check_accepts_cargo_profiles_and_rejects_non_cargo_dirs() {
        let temp = TempDir::new().unwrap();

        // 1. Tagless Cargo target (like Cloud-Terrastodon when Cargo skipped CACHEDIR.TAG).
        let cargo_target = temp.path().join("cargo-repo").join("target");
        fs::create_dir_all(cargo_target.join("debug").join("build")).unwrap();
        fs::create_dir_all(cargo_target.join("debug").join("incremental")).unwrap();
        fs::create_dir_all(cargo_target.join("tmp")).unwrap();
        assert!(has_verified_tagless_cargo_target_markers(
            &cargo_target,
            None,
            true
        ));

        // 2. Non-Cargo directory named `target` containing custom outputs (`app_icons`, `capture`).
        let non_cargo_target = temp.path().join("other-repo").join("target");
        fs::create_dir_all(non_cargo_target.join("app_icons")).unwrap();
        fs::create_dir_all(non_cargo_target.join("capture")).unwrap();
        assert!(!has_verified_tagless_cargo_target_markers(
            &non_cargo_target,
            None,
            true
        ));

        // 3. Only `tmp/` + agent scratch (no strong Cargo markers) must NOT trigger.
        let scratch_only = temp.path().join("scratch-only").join("target");
        fs::create_dir_all(scratch_only.join("relax-tool")).unwrap();
        fs::create_dir_all(scratch_only.join("tmp")).unwrap();
        assert!(!has_verified_tagless_cargo_target_markers(
            &scratch_only,
            None,
            true
        ));
    }
}
