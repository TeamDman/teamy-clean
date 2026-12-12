use super::cachedir_tag::CargoCachedirTagValidation;
use super::cachedir_tag::validate_cargo_cachedir_tag;
use super::cargo_lock_probe::ActiveBuildLockStatus;
use super::cargo_lock_probe::probe_active_cargo_locks;
use super::cargo_manifest_info::CargoManifestInfo;
use super::cargo_target_classifier::MeasuredCargoTarget;
use super::cargo_target_classifier::classify_and_measure_cargo_target;
use super::cargo_target_classifier::has_verified_tagless_cargo_target_markers;
use super::cargo_target_classifier::strip_verbatim_prefix;
use super::clean_progress_event::CleanPhase;
use super::clean_progress_event::CleanProgressEvent;
use crate::command_timing::CommandTimer;
use crate::discovery::discover_cachedir_tags_via_mft;
use crate::discovery::discover_cargo_candidates_via_walk;
use crate::discovery::discover_cargo_manifests_via_mft;
use crate::discovery::is_reparse_point;
use crate::discovery::normalize_path_key;
use crate::domain::CARGO_CLEAN_REPORT_V1;
use crate::domain::CargoCleanReport;
use crate::domain::CargoCleanRequest;
use crate::domain::CargoCleanTotals;
use crate::domain::CargoTargetItemReport;
use crate::domain::CargoTargetReport;
use crate::domain::DeleteMode;
use crate::domain::SkippedCandidate;
use crate::domain::SkippedCandidateReason;
use crate::mover_plan::DELETE_PLAN_V2;
use crate::mover_plan::DeleteActionV2;
use crate::mover_plan::DeleteEntryV2;
use crate::mover_plan::DeletePlanSummary;
use crate::mover_plan::DeletePlanV2;
use crate::mover_plan::DeleteRootSpec;
use eyre::Result;
use eyre::bail;
use jiff::Timestamp;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use teamy_cancellation::CancellationScope;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tracing::debug;
use tracing::info;
use tracing::warn;

const EXPECTED_RUNTIME_BUDGET: Duration = Duration::from_secs(20);

/// Run discovery, Cargo `CACHEDIR.TAG` validation, active-lock probing, parallel live sizing,
/// and optional `teamy-mover` `DeletePlanV2` emission.
///
/// # Errors
/// Returns an error if discovery fails, plan writing fails, or cooperative cancellation is requested.
#[expect(
    clippy::too_many_lines,
    reason = "top-level procedural orchestration keeps discovery, filtering, parallel sizing, and plan emission in one readable flow"
)]
pub async fn run_cargo_clean_plan(
    request: &CargoCleanRequest,
    progress_tx: Option<mpsc::Sender<CleanProgressEvent>>,
    cancellation: &CancellationScope,
) -> Result<CargoCleanReport> {
    if request.drives.is_empty() && request.paths.is_empty() {
        bail!("specify at least one `--drive <letter>` or `--path <dir>`");
    }

    let mut timer = CommandTimer::new("teamy-clean cargo", EXPECTED_RUNTIME_BUDGET);
    emit_progress(
        progress_tx.as_ref(),
        CleanProgressEvent::PhaseChanged(CleanPhase::Discovering),
    );

    let mut discovered_tags: Vec<PathBuf> = Vec::new();
    let mut discovered_manifests: Vec<PathBuf> = Vec::new();
    let mut providers: Vec<String> = Vec::new();

    if !request.drives.is_empty() {
        let drive_list: String = request
            .drives
            .iter()
            .map(|d| d.as_char().to_string())
            .collect::<Vec<_>>()
            .join(",");
        providers.push(format!("teamy-mft(drives={drive_list})"));
        let mut discovered_count: u64 = 0;
        let mft_hits = discover_cachedir_tags_via_mft(
            &request.drives,
            request.use_mft_daemon,
            request.mft_profile.as_deref(),
            request.mft_binary_override.as_deref(),
            cancellation,
            |_path| {
                discovered_count = discovered_count.saturating_add(1);
                if discovered_count.is_multiple_of(8) || discovered_count == 1 {
                    emit_progress(
                        progress_tx.as_ref(),
                        CleanProgressEvent::TagsDiscovered {
                            total_tags: discovered_count,
                        },
                    );
                }
            },
        )
        .await?;
        discovered_tags.extend(mft_hits);

        let manifest_hits = discover_cargo_manifests_via_mft(
            &request.drives,
            request.use_mft_daemon,
            request.mft_profile.as_deref(),
            request.mft_binary_override.as_deref(),
            cancellation,
            |_path| {},
        )
        .await?;
        discovered_manifests.extend(manifest_hits);
    }

    if !request.paths.is_empty() {
        providers.push(format!("filesystem-walk(paths={})", request.paths.len()));
        let paths = request.paths.clone();
        let walk_scope = cancellation.clone();
        let walk_tx = progress_tx.clone();
        let base_count = discovered_tags.len() as u64;
        let walk_hits = tokio::task::spawn_blocking(move || {
            let mut local_count = base_count;
            discover_cargo_candidates_via_walk(&paths, &walk_scope, |_path| {
                local_count = local_count.saturating_add(1);
                if local_count.is_multiple_of(8) || local_count == 1 {
                    emit_progress(
                        walk_tx.as_ref(),
                        CleanProgressEvent::TagsDiscovered {
                            total_tags: local_count,
                        },
                    );
                }
            })
        })
        .await
        .map_err(|err| eyre::eyre!("filesystem walk worker panicked: {err}"))??;
        discovered_tags.extend(walk_hits.cachedir_tags);
        discovered_manifests.extend(walk_hits.cargo_manifests);
    }

    let discovered_tags_total = discovered_tags.len() as u64;
    emit_progress(
        progress_tx.as_ref(),
        CleanProgressEvent::TagsDiscovered {
            total_tags: discovered_tags_total,
        },
    );
    timer.checkpoint("discovery complete");
    info!(
        discovered_tags = discovered_tags_total,
        discovered_manifests = discovered_manifests.len(),
        provider = %providers.join("+"),
        "Candidate discovery complete"
    );

    emit_progress(
        progress_tx.as_ref(),
        CleanProgressEvent::PhaseChanged(CleanPhase::ValidatingTags),
    );

    let cargo_home_key = resolve_cargo_home_key();
    let explicit_path_keys: Vec<String> = request
        .paths
        .iter()
        .map(|p| normalize_path_key(p))
        .collect();
    let exclude_lower: Vec<String> = request
        .exclude_substrings
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut seen_tag_keys: HashSet<String> = HashSet::new();
    let mut seen_target_keys: HashSet<String> = HashSet::new();
    let mut skipped: Vec<SkippedCandidate> = Vec::new();
    let mut valid_target_dirs: Vec<PathBuf> = Vec::new();

    for tag_path in discovered_tags {
        cancellation.bail_if_cancelled()?;
        let tag_key = normalize_path_key(&tag_path);
        if !seen_tag_keys.insert(tag_key.clone()) {
            continue;
        }

        let display_path = strip_verbatim_prefix(&tag_path.display().to_string());
        if is_recycle_bin_or_system_path(&tag_key) {
            skipped.push(SkippedCandidate {
                path: display_path,
                reason: SkippedCandidateReason::RecycleBin,
                detail: None,
            });
            continue;
        }

        if let Some(cargo_home) = &cargo_home_key {
            let inside_cargo_home = path_is_inside(&tag_key, cargo_home);
            let explicitly_requested = explicit_path_keys
                .iter()
                .any(|explicit| path_is_inside(explicit, cargo_home));
            if inside_cargo_home && !explicitly_requested {
                skipped.push(SkippedCandidate {
                    path: display_path,
                    reason: SkippedCandidateReason::CargoHome,
                    detail: Some(
                        "Cargo download/source cache is excluded from target cleanup".to_string(),
                    ),
                });
                continue;
            }
        }

        if let Some(matched) = exclude_lower
            .iter()
            .find(|needle| !needle.is_empty() && tag_key.contains(needle.as_str()))
        {
            skipped.push(SkippedCandidate {
                path: display_path,
                reason: SkippedCandidateReason::ExcludedByRule,
                detail: Some(format!("matched --exclude '{matched}'")),
            });
            continue;
        }

        match validate_cargo_cachedir_tag(&tag_path) {
            CargoCachedirTagValidation::ValidCargoTag => {
                if let Some(parent_dir) = tag_path.parent() {
                    seen_target_keys.insert(normalize_path_key(parent_dir));
                    valid_target_dirs.push(parent_dir.to_path_buf());
                }
            }
            CargoCachedirTagValidation::NonCargoTag { first_comment } => {
                if let Some(parent_dir) = tag_path.parent() {
                    seen_target_keys.insert(normalize_path_key(parent_dir));
                }
                debug!(path = %display_path, ?first_comment, "Skipping non-Cargo CACHEDIR.TAG");
                skipped.push(SkippedCandidate {
                    path: display_path,
                    reason: SkippedCandidateReason::NonCargoCache,
                    detail: first_comment,
                });
            }
            CargoCachedirTagValidation::InvalidOrUnreadable(detail) => {
                // If `CACHEDIR.TAG` itself is missing (`os error 2`) while its enclosing `target/`
                // directory still exists beside a `Cargo.toml` with strong Cargo build markers,
                // recover it directly instead of reporting a stale missing-tag skip.
                let recovered_tagless = fs::symlink_metadata(&tag_path).is_err()
                    && tag_path.parent().is_some_and(|parent_dir| {
                        parent_dir.parent().is_some_and(|repo_root| {
                            let manifest_path = repo_root.join("Cargo.toml");
                            if !manifest_path.is_file() {
                                return false;
                            }
                            let manifest_info = CargoManifestInfo::load_best_effort(&manifest_path);
                            has_verified_tagless_cargo_target_markers(
                                parent_dir,
                                manifest_info.as_ref(),
                                request.include_ecosystem,
                            )
                        })
                    });
                if recovered_tagless && let Some(parent_dir) = tag_path.parent() {
                    debug!(
                        target = %parent_dir.display(),
                        "Recovered tagless Cargo target directory via sibling Cargo.toml and build markers"
                    );
                    seen_target_keys.insert(normalize_path_key(parent_dir));
                    valid_target_dirs.push(parent_dir.to_path_buf());
                } else {
                    skipped.push(SkippedCandidate {
                        path: display_path,
                        reason: SkippedCandidateReason::MissingOrUnreadable,
                        detail: Some(detail),
                    });
                }
            }
        }
    }

    // Inspect sibling `<repo>/target` directories from discovered `Cargo.toml` manifests to catch
    // Cargo target dirs whose `CACHEDIR.TAG` was never created (Cargo skips creating it when
    // `target/` already existed) or was created after the static MFT snapshot.
    for manifest_path in discovered_manifests {
        cancellation.bail_if_cancelled()?;
        let manifest_key = normalize_path_key(&manifest_path);
        if is_recycle_bin_or_system_path(&manifest_key) {
            continue;
        }
        if let Some(cargo_home) = &cargo_home_key {
            let inside_cargo_home = path_is_inside(&manifest_key, cargo_home);
            let explicitly_requested = explicit_path_keys
                .iter()
                .any(|explicit| path_is_inside(explicit, cargo_home));
            if inside_cargo_home && !explicitly_requested {
                continue;
            }
        }
        if exclude_lower
            .iter()
            .any(|needle| !needle.is_empty() && manifest_key.contains(needle.as_str()))
        {
            continue;
        }

        let Some(repo_root) = manifest_path.parent() else {
            continue;
        };
        let target_dir = repo_root.join("target");
        let target_key = normalize_path_key(&target_dir);
        if !seen_target_keys.insert(target_key) {
            continue;
        }

        let Ok(meta) = fs::symlink_metadata(&target_dir) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse_point(&meta) {
            continue;
        }

        let tag_path = target_dir.join("CACHEDIR.TAG");
        if fs::symlink_metadata(&tag_path).is_ok() {
            if validate_cargo_cachedir_tag(&tag_path) == CargoCachedirTagValidation::ValidCargoTag {
                debug!(
                    target = %target_dir.display(),
                    "Discovered live Cargo target via sibling Cargo.toml"
                );
                valid_target_dirs.push(target_dir);
            }
        } else {
            let manifest_info = CargoManifestInfo::load_best_effort(&manifest_path);
            if has_verified_tagless_cargo_target_markers(
                &target_dir,
                manifest_info.as_ref(),
                request.include_ecosystem,
            ) {
                debug!(
                    target = %target_dir.display(),
                    "Discovered tagless Cargo target via sibling Cargo.toml and build markers"
                );
                valid_target_dirs.push(target_dir);
            }
        }
    }

    // Deduplicate nested cross-compile `<target-dir>/<triple>/CACHEDIR.TAG` directories so each
    // top-level Cargo target directory is measured and planned once.
    let top_level_targets = deduplicate_nested_target_dirs(valid_target_dirs);
    timer.checkpoint("tag validation complete");
    info!(
        valid_targets = top_level_targets.len(),
        skipped = skipped.len(),
        "Validated Cargo target candidates"
    );

    emit_progress(
        progress_tx.as_ref(),
        CleanProgressEvent::PhaseChanged(CleanPhase::MeasuringTargets),
    );
    emit_progress(
        progress_tx.as_ref(),
        CleanProgressEvent::TargetsQueued {
            total_targets: top_level_targets.len() as u64,
        },
    );

    let concurrency = std::thread::available_parallelism()
        .map_or(8, std::num::NonZeroUsize::get)
        .clamp(4, 16);

    let mut join_set: JoinSet<Result<TargetWorkerOutcome>> = JoinSet::new();
    let mut measured_targets: Vec<MeasuredCargoTarget> = Vec::new();

    for target_dir in top_level_targets {
        cancellation.bail_if_cancelled()?;
        while join_set.len() >= concurrency {
            if let Some(joined) = join_set.join_next().await {
                collect_worker_outcome(
                    joined,
                    request.min_size_bytes,
                    progress_tx.as_ref(),
                    &mut measured_targets,
                    &mut skipped,
                )?;
            }
        }

        let scope = request.scope;
        let requested_profile = request.profile.clone();
        let include_standalone = request.include_standalone;
        let include_active_locks = request.include_active_locks;
        let include_ecosystem = request.include_ecosystem;
        let worker_scope = cancellation.clone();
        let worker_tx = progress_tx.clone();

        join_set.spawn(async move {
            tokio::task::spawn_blocking(move || {
                worker_scope.bail_if_cancelled()?;
                let display_dir = strip_verbatim_prefix(&target_dir.display().to_string());
                let quick_label = target_dir
                    .parent()
                    .and_then(|p| p.file_name())
                    .map_or_else(
                        || display_dir.clone(),
                        |name| name.to_string_lossy().into_owned(),
                    );
                emit_progress(
                    worker_tx.as_ref(),
                    CleanProgressEvent::TargetStarted {
                        label: quick_label,
                        target_dir: display_dir.clone(),
                    },
                );

                let has_sibling_manifest = target_dir
                    .parent()
                    .is_some_and(|parent| parent.join("Cargo.toml").is_file());
                if !has_sibling_manifest && !include_standalone {
                    return Ok(TargetWorkerOutcome::Skipped(SkippedCandidate {
                        path: display_dir,
                        reason: SkippedCandidateReason::StandaloneExcluded,
                        detail: Some(
                            "no sibling Cargo.toml (pass `--include-standalone` to include standalone Cargo target dirs)".to_string(),
                        ),
                    }));
                }

                if !include_active_locks
                    && let ActiveBuildLockStatus::Locked { lock_file } =
                        probe_active_cargo_locks(&target_dir)
                {
                    warn!(
                        target_dir = %display_dir,
                        lock_file = %lock_file.display(),
                        "Skipping target directory with active Cargo build lock"
                    );
                    return Ok(TargetWorkerOutcome::Skipped(SkippedCandidate {
                        path: display_dir,
                        reason: SkippedCandidateReason::ActiveBuildLock,
                        detail: Some(format!(
                            "active lock held on '{}'",
                            strip_verbatim_prefix(&lock_file.display().to_string())
                        )),
                    }));
                }

                let measured = classify_and_measure_cargo_target(
                    &target_dir,
                    scope,
                    requested_profile.as_deref(),
                    include_ecosystem,
                    &worker_scope,
                )?;
                Ok(TargetWorkerOutcome::Measured(measured))
            })
            .await
            .map_err(|err| eyre::eyre!("target sizing worker panicked: {err}"))?
        });
    }

    while let Some(joined) = join_set.join_next().await {
        collect_worker_outcome(
            joined,
            request.min_size_bytes,
            progress_tx.as_ref(),
            &mut measured_targets,
            &mut skipped,
        )?;
    }

    cancellation.bail_if_cancelled()?;
    timer.checkpoint("measurement complete");

    // Sort largest reclaimable targets first for immediate human clarity.
    measured_targets.sort_by(|a, b| {
        b.measurement
            .dedup_logical_bytes
            .cmp(&a.measurement.dedup_logical_bytes)
            .then_with(|| a.target_dir.cmp(&b.target_dir))
    });
    skipped.sort_by(|a, b| a.path.cmp(&b.path));

    let mut totals = CargoCleanTotals {
        discovered_tags: discovered_tags_total,
        cleanable_targets: measured_targets.len() as u64,
        skipped_targets: skipped.len() as u64,
        ..CargoCleanTotals::default()
    };

    for target in &measured_targets {
        totals.total_files = totals
            .total_files
            .saturating_add(target.measurement.file_count);
        totals.total_dirs = totals
            .total_dirs
            .saturating_add(target.measurement.dir_count);
        totals.logical_bytes = totals
            .logical_bytes
            .saturating_add(target.measurement.logical_bytes);
        totals.dedup_logical_bytes = totals
            .dedup_logical_bytes
            .saturating_add(target.measurement.dedup_logical_bytes);
        if let Some(alloc) = target.measurement.allocated_bytes {
            totals.allocated_bytes =
                Some(totals.allocated_bytes.unwrap_or(0).saturating_add(alloc));
        }
        totals.hardlink_dedup_count = totals
            .hardlink_dedup_count
            .saturating_add(target.measurement.hardlink_dedup_count);
        totals.skipped_reparse_points = totals
            .skipped_reparse_points
            .saturating_add(target.measurement.skipped_reparse_points);
        totals.incomplete_errors = totals
            .incomplete_errors
            .saturating_add(target.measurement.incomplete_errors);
        totals.preserved_entries_count = totals
            .preserved_entries_count
            .saturating_add(target.preserved_entries.len() as u64);
        for preserved in &target.preserved_entries {
            totals.preserved_logical_bytes = totals
                .preserved_logical_bytes
                .saturating_add(preserved.logical_bytes);
        }
    }

    let captured_at = Timestamp::now().to_string();

    let (plan_file_str, apply_command_hint) = if let Some(plan_path) = request
        .plan_destination
        .path_to_write(!measured_targets.is_empty())
    {
        emit_progress(
            progress_tx.as_ref(),
            CleanProgressEvent::PhaseChanged(CleanPhase::WritingPlan),
        );
        let plan = build_delete_plan_v2(&measured_targets, request.mode, &captured_at);
        plan.write_atomic(plan_path, request.force_overwrite_plan)?;
        let plan_display = strip_verbatim_prefix(&plan_path.display().to_string());
        info!(
            plan_file = %plan_display,
            roots = plan.roots.len(),
            entries = plan.entries.len(),
            bytes = plan.summary.total_bytes_to_delete,
            "Wrote teamy-mover DeletePlanV2"
        );
        let hint = format!("teamy-mover delete apply --plan-file \"{plan_display}\"");
        (Some(plan_display), Some(hint))
    } else {
        (None, None)
    };

    emit_progress(
        progress_tx.as_ref(),
        CleanProgressEvent::PhaseChanged(CleanPhase::Completed),
    );

    let target_reports: Vec<CargoTargetReport> = measured_targets
        .into_iter()
        .map(|target| CargoTargetReport {
            label: target.label,
            target_dir: target.target_dir,
            project_root: target.project_root,
            standalone: target.standalone,
            will_remove_target_root: target.will_remove_target_root,
            measurement: target.measurement,
            cleanable_items: target
                .items
                .into_iter()
                .map(|item| CargoTargetItemReport {
                    relative_path: item.relative_path,
                    kind: item.kind,
                    is_dir: item.is_dir,
                    measurement: item.measurement,
                })
                .collect(),
            preserved_entries: target.preserved_entries,
        })
        .collect();

    Ok(CargoCleanReport {
        version: CARGO_CLEAN_REPORT_V1,
        captured_at,
        discovery_provider: providers.join(" + "),
        mode: request.mode,
        plan_file: plan_file_str,
        apply_command_hint,
        totals,
        targets: target_reports,
        skipped,
    })
}

enum TargetWorkerOutcome {
    Measured(MeasuredCargoTarget),
    Skipped(SkippedCandidate),
}

fn collect_worker_outcome(
    joined: std::result::Result<Result<TargetWorkerOutcome>, tokio::task::JoinError>,
    min_size_bytes: u64,
    progress_tx: Option<&mpsc::Sender<CleanProgressEvent>>,
    measured_targets: &mut Vec<MeasuredCargoTarget>,
    skipped: &mut Vec<SkippedCandidate>,
) -> Result<()> {
    let outcome = joined.map_err(|err| eyre::eyre!("target sizing task failed: {err}"))??;
    match outcome {
        TargetWorkerOutcome::Skipped(candidate) => {
            emit_progress(
                progress_tx,
                CleanProgressEvent::TargetFinished {
                    label: String::new(),
                    target_dir: candidate.path.clone(),
                    dedup_logical_bytes: 0,
                    file_count: 0,
                    preserved_count: 0,
                    skipped: true,
                },
            );
            skipped.push(candidate);
        }
        TargetWorkerOutcome::Measured(target) => {
            if target.items.is_empty() {
                emit_progress(
                    progress_tx,
                    CleanProgressEvent::TargetFinished {
                        label: target.label,
                        target_dir: target.target_dir.clone(),
                        dedup_logical_bytes: 0,
                        file_count: 0,
                        preserved_count: target.preserved_entries.len() as u64,
                        skipped: true,
                    },
                );
                skipped.push(SkippedCandidate {
                    path: target.target_dir,
                    reason: SkippedCandidateReason::NothingToClean,
                    detail: if target.preserved_entries.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "{} unrecognized entries preserved",
                            target.preserved_entries.len()
                        ))
                    },
                });
                return Ok(());
            }
            if target.measurement.dedup_logical_bytes < min_size_bytes {
                emit_progress(
                    progress_tx,
                    CleanProgressEvent::TargetFinished {
                        label: target.label,
                        target_dir: target.target_dir.clone(),
                        dedup_logical_bytes: target.measurement.dedup_logical_bytes,
                        file_count: target.measurement.file_count,
                        preserved_count: target.preserved_entries.len() as u64,
                        skipped: true,
                    },
                );
                skipped.push(SkippedCandidate {
                    path: target.target_dir,
                    reason: SkippedCandidateReason::BelowMinSize,
                    detail: Some(format!(
                        "{} bytes < --min-size {} bytes",
                        target.measurement.dedup_logical_bytes, min_size_bytes
                    )),
                });
                return Ok(());
            }

            if !target.preserved_entries.is_empty() {
                info!(
                    target = %target.target_dir,
                    preserved = target.preserved_entries.len(),
                    "Preserving unrecognized non-Cargo entries inside target directory"
                );
            }

            emit_progress(
                progress_tx,
                CleanProgressEvent::TargetFinished {
                    label: target.label.clone(),
                    target_dir: target.target_dir.clone(),
                    dedup_logical_bytes: target.measurement.dedup_logical_bytes,
                    file_count: target.measurement.file_count,
                    preserved_count: target.preserved_entries.len() as u64,
                    skipped: false,
                },
            );
            measured_targets.push(target);
        }
    }
    Ok(())
}

fn build_delete_plan_v2(
    targets: &[MeasuredCargoTarget],
    mode: DeleteMode,
    created_at: &str,
) -> DeletePlanV2 {
    let mut roots: Vec<DeleteRootSpec> = Vec::with_capacity(targets.len());
    let mut entries: Vec<DeleteEntryV2> = Vec::new();
    let mut skipped_symlinks: Vec<String> = Vec::new();
    let mut summary = DeletePlanSummary::default();
    let mut next_entry_id: u64 = 1;

    for (idx, target) in targets.iter().enumerate() {
        let root_id = (idx as u64) + 1;
        roots.push(DeleteRootSpec {
            root_id,
            root: target.target_dir.clone(),
            label: Some(target.label.clone()),
            remove_root_if_empty: target.will_remove_target_root,
            exclude_prefixes: Vec::new(),
        });

        for link in &target.skipped_symlinks {
            skipped_symlinks.push(format!("{}/{link}", target.label));
        }
        summary.skipped_symlink_count = summary
            .skipped_symlink_count
            .saturating_add(target.measurement.skipped_reparse_points);

        for item in &target.items {
            let action = match (mode, item.is_dir) {
                (DeleteMode::Permanent, true) => DeleteActionV2::PermanentDeleteDirectory,
                (DeleteMode::Permanent, false) => DeleteActionV2::PermanentDeleteFile,
                (DeleteMode::RecycleBin, true) => DeleteActionV2::RecycleDirectory,
                (DeleteMode::RecycleBin, false) => DeleteActionV2::RecycleFile,
            };
            let entry_id = next_entry_id;
            next_entry_id = next_entry_id.saturating_add(1);

            summary.total_files = summary
                .total_files
                .saturating_add(item.measurement.file_count);
            summary.delete_count = summary.delete_count.saturating_add(1);
            summary.total_bytes_to_delete = summary
                .total_bytes_to_delete
                .saturating_add(item.measurement.dedup_logical_bytes);

            entries.push(DeleteEntryV2 {
                id: entry_id,
                root_id,
                relative_path: item.relative_path.clone(),
                action,
                size_bytes: item.measurement.dedup_logical_bytes,
                file_count: item.measurement.file_count,
                dir_count: item.measurement.dir_count,
                created_unix_nanos: item.created_unix_nanos,
                modified_unix_nanos: item.modified_unix_nanos,
                expected_tree: item.expected_tree.clone(),
            });
        }
    }

    DeletePlanV2 {
        version: DELETE_PLAN_V2,
        created_at: created_at.to_string(),
        producer: Some(format!("teamy-clean {}", env!("CARGO_PKG_VERSION"))),
        mode,
        roots,
        skipped_symlinks,
        plan_errors: Vec::new(),
        summary,
        entries,
    }
}

/// Remove nested target dirs (for example `target/x86_64-pc-windows-msvc` when `target` is also
/// discovered) so each enclosing Cargo target root is processed once.
fn deduplicate_nested_target_dirs(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut keyed: Vec<(String, PathBuf)> = dirs
        .into_iter()
        .map(|path| (normalize_path_key(&path), path))
        .collect();
    keyed.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut kept_keys: Vec<String> = Vec::new();
    let mut kept_paths: Vec<PathBuf> = Vec::new();
    for (key, path) in keyed {
        if kept_keys
            .iter()
            .any(|ancestor| path_is_inside(&key, ancestor))
        {
            continue;
        }
        kept_keys.push(key);
        kept_paths.push(path);
    }
    kept_paths
}

fn path_is_inside(candidate_key: &str, ancestor_key: &str) -> bool {
    if candidate_key == ancestor_key {
        return true;
    }
    #[cfg(windows)]
    let sep = '\\';
    #[cfg(not(windows))]
    let sep = '/';
    candidate_key
        .strip_prefix(ancestor_key)
        .is_some_and(|rest| rest.starts_with(sep))
}

fn is_recycle_bin_or_system_path(normalized_key: &str) -> bool {
    normalized_key.contains(r"\$recycle.bin\")
        || normalized_key.ends_with(r"\$recycle.bin")
        || normalized_key.contains(r"\system volume information\")
}

fn resolve_cargo_home_key() -> Option<String> {
    if let Ok(explicit) = env::var("CARGO_HOME")
        && !explicit.trim().is_empty()
    {
        return Some(normalize_path_key(Path::new(&explicit)));
    }
    env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .ok()
        .filter(|val| !val.trim().is_empty())
        .map(|home| normalize_path_key(&PathBuf::from(home).join(".cargo")))
}

fn emit_progress(tx: Option<&mpsc::Sender<CleanProgressEvent>>, event: CleanProgressEvent) {
    if let Some(tx) = tx {
        let _ = tx.try_send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_nested_cross_compile_target_dirs() {
        let dirs = vec![
            PathBuf::from(r"G:\Repos\app\target\wasm32-unknown-unknown"),
            PathBuf::from(r"G:\Repos\app\target"),
            PathBuf::from(r"G:\Repos\app\target\x86_64-pc-windows-msvc"),
            PathBuf::from(r"G:\Repos\app-other\target"),
        ];
        let deduped = deduplicate_nested_target_dirs(dirs);
        assert_eq!(deduped.len(), 2);
        assert!(deduped.contains(&PathBuf::from(r"G:\Repos\app\target")));
        assert!(deduped.contains(&PathBuf::from(r"G:\Repos\app-other\target")));
    }
}
