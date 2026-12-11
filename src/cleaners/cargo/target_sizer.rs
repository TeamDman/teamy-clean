use crate::discovery::is_reparse_point;
use crate::domain::TargetSizeMeasurement;
use crate::mover_plan::ExpectedDirNode;
use crate::mover_plan::ExpectedSubdir;
use eyre::Result;
use std::collections::HashSet;
use std::fs;
use std::hash::BuildHasher;
use std::path::Path;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;
use teamy_cancellation::CancellationScope;

/// Unique on-disk file identity used to deduplicate hardlinked Cargo artifacts
/// (`rust-lang/cargo` `63f1979e`, `src/ops/cargo_clean.rs:645-704`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume_id: u64,
    file_index: u64,
}

/// Measured directory contents together with the exact recursive [`ExpectedDirNode`] tree needed
/// by `teamy-mover` `DeletePlanV2`.
#[derive(Clone, Debug)]
pub struct SizedDirectory {
    pub measurement: TargetSizeMeasurement,
    pub expected_tree: ExpectedDirNode,
    /// `true` if a symlink or NTFS reparse point was encountered inside this directory.
    pub encountered_reparse_point: bool,
    pub reparse_paths: Vec<String>,
}

/// Measured single regular file metadata.
#[derive(Clone, Debug)]
pub struct SizedFile {
    pub measurement: TargetSizeMeasurement,
    pub created_unix_nanos: Option<i128>,
    pub modified_unix_nanos: Option<i128>,
}

/// Measure a single regular file (without following symlinks) and deduplicate its size against
/// `seen_file_ids`.
#[must_use]
pub fn measure_single_file<S: BuildHasher>(
    path: &Path,
    seen_file_ids: &mut HashSet<FileIdentity, S>,
) -> SizedFile {
    let mut measurement = TargetSizeMeasurement::default();
    let Ok(meta) = fs::symlink_metadata(path) else {
        measurement.incomplete_errors = 1;
        return SizedFile {
            measurement,
            created_unix_nanos: None,
            modified_unix_nanos: None,
        };
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        measurement.skipped_reparse_points = 1;
        return SizedFile {
            measurement,
            created_unix_nanos: None,
            modified_unix_nanos: None,
        };
    }

    let logical = meta.len();
    measurement.file_count = 1;
    measurement.logical_bytes = logical;
    record_file_identity_bytes(path, &meta, logical, seen_file_ids, &mut measurement);

    SizedFile {
        measurement,
        created_unix_nanos: system_time_to_nanos(meta.created().ok()),
        modified_unix_nanos: system_time_to_nanos(meta.modified().ok()),
    }
}

/// Walk `dir` once (never following symlinks or NTFS junctions) to both compute hardlink-deduped
/// logical/allocated sizes and construct the compact recursive [`ExpectedDirNode`] manifest.
///
/// # Errors
/// Returns an error if cooperative cancellation is requested.
pub fn measure_directory_and_build_expected_tree<S: BuildHasher>(
    dir: &Path,
    seen_file_ids: &mut HashSet<FileIdentity, S>,
    cancellation: &CancellationScope,
) -> Result<SizedDirectory> {
    let mut measurement = TargetSizeMeasurement::default();
    let mut reparse_paths = Vec::new();
    let (files, dirs) = walk_subdir(
        dir,
        seen_file_ids,
        &mut measurement,
        &mut reparse_paths,
        cancellation,
    )?;

    Ok(SizedDirectory {
        measurement,
        expected_tree: ExpectedDirNode { files, dirs },
        encountered_reparse_point: !reparse_paths.is_empty(),
        reparse_paths,
    })
}

/// Lightweight logical byte walk for preserved (unrecognized) directories inside `target/`.
///
/// # Errors
/// Returns an error if cooperative cancellation is requested.
pub fn measure_preserved_entry_logical_bytes(
    path: &Path,
    cancellation: &CancellationScope,
) -> Result<u64> {
    cancellation.bail_if_cancelled()?;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(0);
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        return Ok(0);
    }
    if !meta.is_dir() {
        return Ok(meta.len());
    }

    let mut total: u64 = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        cancellation.bail_if_cancelled()?;
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for item in entries.flatten() {
            cancellation.bail_if_cancelled()?;
            let child = item.path();
            let Ok(child_meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if child_meta.file_type().is_symlink() || is_reparse_point(&child_meta) {
                continue;
            }
            if child_meta.is_dir() {
                stack.push(child);
            } else {
                total = total.saturating_add(child_meta.len());
            }
        }
    }
    Ok(total)
}

fn walk_subdir<S: BuildHasher>(
    dir: &Path,
    seen_file_ids: &mut HashSet<FileIdentity, S>,
    measurement: &mut TargetSizeMeasurement,
    reparse_paths: &mut Vec<String>,
    cancellation: &CancellationScope,
) -> Result<(Vec<String>, Vec<ExpectedSubdir>)> {
    cancellation.bail_if_cancelled()?;
    let mut files = Vec::new();
    let mut dirs = Vec::new();

    let Ok(read_dir) = fs::read_dir(dir) else {
        measurement.incomplete_errors = measurement.incomplete_errors.saturating_add(1);
        return Ok((files, dirs));
    };

    for item in read_dir {
        cancellation.bail_if_cancelled()?;
        let Ok(item) = item else {
            measurement.incomplete_errors = measurement.incomplete_errors.saturating_add(1);
            continue;
        };
        let child_path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            measurement.incomplete_errors = measurement.incomplete_errors.saturating_add(1);
            continue;
        };

        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            measurement.skipped_reparse_points =
                measurement.skipped_reparse_points.saturating_add(1);
            reparse_paths.push(child_path.display().to_string());
            continue;
        }

        if meta.is_dir() {
            measurement.dir_count = measurement.dir_count.saturating_add(1);
            let (sub_files, sub_dirs) = walk_subdir(
                &child_path,
                seen_file_ids,
                measurement,
                reparse_paths,
                cancellation,
            )?;
            dirs.push(ExpectedSubdir {
                name,
                files: sub_files,
                dirs: sub_dirs,
            });
        } else {
            let logical = meta.len();
            measurement.file_count = measurement.file_count.saturating_add(1);
            measurement.logical_bytes = measurement.logical_bytes.saturating_add(logical);
            record_file_identity_bytes(&child_path, &meta, logical, seen_file_ids, measurement);
            files.push(name);
        }
    }

    files.sort();
    dirs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((files, dirs))
}

fn record_file_identity_bytes<S: BuildHasher>(
    path: &Path,
    meta: &fs::Metadata,
    logical_bytes: u64,
    seen_file_ids: &mut HashSet<FileIdentity, S>,
    measurement: &mut TargetSizeMeasurement,
) {
    match query_file_identity_and_allocation(path, meta) {
        Some(details) => {
            let first_seen = if details.link_count > 1 {
                seen_file_ids.insert(details.identity)
            } else {
                !seen_file_ids.contains(&details.identity)
            };
            if first_seen {
                measurement.dedup_logical_bytes = measurement
                    .dedup_logical_bytes
                    .saturating_add(logical_bytes);
                if let Some(alloc) = details.allocated_bytes {
                    measurement.allocated_bytes = Some(
                        measurement
                            .allocated_bytes
                            .unwrap_or(0)
                            .saturating_add(alloc),
                    );
                }
            } else {
                measurement.hardlink_dedup_count =
                    measurement.hardlink_dedup_count.saturating_add(1);
            }
        }
        None => {
            measurement.dedup_logical_bytes = measurement
                .dedup_logical_bytes
                .saturating_add(logical_bytes);
        }
    }
}

struct FileIdentityDetails {
    identity: FileIdentity,
    link_count: u64,
    allocated_bytes: Option<u64>,
}

#[cfg(windows)]
fn query_file_identity_and_allocation(
    path: &Path,
    _meta: &fs::Metadata,
) -> Option<FileIdentityDetails> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
    use windows::Win32::Storage::FileSystem::CreateFileW;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE;
    use windows::Win32::Storage::FileSystem::FILE_STANDARD_INFO;
    use windows::Win32::Storage::FileSystem::FileStandardInfo;
    use windows::Win32::Storage::FileSystem::GetFileInformationByHandle;
    use windows::Win32::Storage::FileSystem::GetFileInformationByHandleEx;
    use windows::Win32::Storage::FileSystem::OPEN_EXISTING;
    use windows::core::Owned;
    use windows::core::PCWSTR;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` is null-terminated UTF-16 for `CreateFileW`.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .ok()?;
    // SAFETY: `CreateFileW` succeeded and transferred handle ownership to us.
    let handle: Owned<HANDLE> = unsafe { Owned::new(raw) };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `*handle` is valid and `info` is writable for `GetFileInformationByHandle`.
    unsafe { GetFileInformationByHandle(*handle, &raw mut info) }.ok()?;

    let mut std_info = FILE_STANDARD_INFO::default();
    #[expect(
        clippy::cast_possible_truncation,
        reason = "size_of::<FILE_STANDARD_INFO>() is 24 bytes and always fits in u32"
    )]
    let std_info_size = size_of::<FILE_STANDARD_INFO>() as u32;
    // SAFETY: `*handle` is valid and `std_info` matches `FileStandardInfo` layout and size.
    let allocated_bytes = unsafe {
        GetFileInformationByHandleEx(
            *handle,
            FileStandardInfo,
            (&raw mut std_info).cast(),
            std_info_size,
        )
    }
    .ok()
    .and_then(|()| u64::try_from(std_info.AllocationSize).ok());

    let file_index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some(FileIdentityDetails {
        identity: FileIdentity {
            volume_id: u64::from(info.dwVolumeSerialNumber),
            file_index,
        },
        link_count: u64::from(info.nNumberOfLinks),
        allocated_bytes,
    })
}

#[cfg(unix)]
fn query_file_identity_and_allocation(
    _path: &Path,
    meta: &fs::Metadata,
) -> Option<FileIdentityDetails> {
    use std::os::unix::fs::MetadataExt;
    Some(FileIdentityDetails {
        identity: FileIdentity {
            volume_id: meta.dev(),
            file_index: meta.ino(),
        },
        link_count: meta.nlink(),
        allocated_bytes: Some(meta.blocks().saturating_mul(512)),
    })
}

fn system_time_to_nanos(time: Option<SystemTime>) -> Option<i128> {
    let time = time?;
    match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => i128::try_from(dur.as_nanos()).ok(),
        Err(err) => i128::try_from(err.duration().as_nanos())
            .ok()
            .map(|nanos| -nanos),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teamy_cancellation::CancellationToken;
    use tempfile::TempDir;

    #[test]
    fn deduplicates_hardlinked_binaries_and_builds_expected_tree() {
        let temp = TempDir::new().unwrap();
        let debug_dir = temp.path().join("target").join("debug");
        let build_out = debug_dir.join("build").join("demo").join("out");
        fs::create_dir_all(&build_out).unwrap();

        let original = build_out.join("demo.exe");
        let payload = vec![0xAB_u8; 8192];
        fs::write(&original, &payload).unwrap();
        let uplifted = debug_dir.join("demo.exe");
        fs::hard_link(&original, &uplifted).unwrap();

        let token = CancellationToken::new();
        token
            .with_scope(|scope| -> Result<()> {
                let mut seen = HashSet::new();
                let sized =
                    measure_directory_and_build_expected_tree(&debug_dir, &mut seen, &scope)?;
                assert_eq!(sized.measurement.file_count, 2);
                assert_eq!(sized.measurement.logical_bytes, 16_384);
                assert_eq!(sized.measurement.dedup_logical_bytes, 8_192);
                assert_eq!(sized.measurement.hardlink_dedup_count, 1);
                assert!(!sized.encountered_reparse_point);
                assert_eq!(sized.expected_tree.files, vec!["demo.exe".to_string()]);
                assert_eq!(sized.expected_tree.dirs.len(), 1);
                assert_eq!(sized.expected_tree.dirs[0].name, "build");
                Ok(())
            })
            .unwrap();
    }
}
